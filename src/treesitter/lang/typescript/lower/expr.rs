//! TypeScript code, lowered to the kinds in `docs/ir.md`. A name asks
//! for a symbol when called, passed to a call, returned or constructed.
//! For a member's base only a namespace import asks, since an ordinary
//! name there is a value. The member itself always asks.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lowered::ask;
use crate::treesitter::syntax::{children, line_of, text_around};

use super::scope::bound_by;
use super::{Lowerer, types};

/// Where an identifier is written.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Called, passed to a call, returned or made: it asks what it names.
    Asked,
    /// What a member is read from: it asks when it names an imported module.
    Base,
    /// Anywhere else: it asks nothing.
    Plain,
}

/// The name that a part of a pattern binds, if it binds its whole value.
fn only_name(bound: &mut ir::Node) -> Option<&mut ir::Node> {
    let bound = match bound.name() {
        ":" => bound.children.last_mut()?,
        _ => bound,
    };
    (bound.kind == Kind::Let).then_some(bound)
}

impl Lowerer<'_, '_> {
    /// A block of statements.
    pub(super) fn block(&mut self, block: Node<'_>) -> ir::Node {
        ir::Node::block(line_of(block), self.statements(block))
    }

    /// The statements written in `node`.
    pub(super) fn statements(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let mut parts = Vec::new();
        for statement in children(node) {
            self.statement(statement, &mut parts);
        }
        parts
    }

    /// One statement, as one node: a block when it is more than one.
    fn single(&mut self, node: Node<'_>) -> ir::Node {
        if node.kind() == "statement_block" {
            return self.block(node);
        }
        let mut parts = Vec::new();
        self.statement(node, &mut parts);
        ir::Node::joined(line_of(node), parts)
    }

    /// A statement, added to `out`; nothing for a declaration that is a def.
    pub(super) fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        if self.defs.contains_key(&node.id()) {
            return;
        }
        let line = line_of(node);
        let kind = node.kind();
        let lowered = match kind {
            "expression_statement" => {
                for part in children(node) {
                    if part.kind() == "internal_module" {
                        self.statement(part, out);
                    } else {
                        out.push(self.expr(part, Role::Plain));
                    }
                }
                return;
            }
            "lexical_declaration" | "variable_declaration" => {
                for declarator in children(node) {
                    if declarator.kind() == "variable_declarator" {
                        out.push(self.declarator(declarator));
                    }
                }
                return;
            }
            "export_statement" => {
                let decorators = self.decorators(node);
                if !decorators.is_empty() {
                    out.push(ir::Node::tree(Kind::Other, line, "@", decorators));
                }
                if let Some(declaration) = node.child_by_field_name("declaration") {
                    self.statement(declaration, out);
                } else if let Some(value) = node.child_by_field_name("value")
                    && !self.defs.contains_key(&value.id())
                {
                    let value = self.expr(value, Role::Plain);
                    out.push(ir::Node::tree(Kind::Other, line, "export", vec![value]));
                }
                return;
            }
            "ambient_declaration" => {
                for part in children(node) {
                    if part.kind() == "statement_block" {
                        out.extend(self.statements(part));
                    } else {
                        self.statement(part, out);
                    }
                }
                return;
            }
            "import_statement" => ir::Node::tree(Kind::Other, line, "import", Vec::new()),
            "empty_statement" => ir::Node::tree(Kind::Other, line, ";", Vec::new()),
            "statement_block" => self.block(node),
            "function_declaration" | "generator_function_declaration" => {
                let closure = self.closure(node);
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |name| self.text(name));
                ir::Node::tree(Kind::Let, line, name, vec![closure])
            }
            "class_declaration" | "abstract_class_declaration" => self.class(node),
            "interface_declaration" | "type_alias_declaration" | "function_signature" => {
                let name = match kind {
                    "interface_declaration" => "interface",
                    "type_alias_declaration" => "type",
                    _ => "function",
                };
                let mut other = ir::Node::named(Kind::Other, line, name);
                other.ty = Some(types::applied(name, line, self.declared_types(node)));
                other
            }
            "enum_declaration" => {
                let values = node
                    .child_by_field_name("body")
                    .map(|body| self.enum_values(body))
                    .unwrap_or_default();
                ir::Node::tree(Kind::Other, line, "enum", values)
            }
            "internal_module" | "module" => {
                let mut parts = Vec::new();
                if let Some(body) = node.child_by_field_name("body") {
                    for statement in children(body) {
                        self.statement(statement, &mut parts);
                    }
                }
                ir::Node::tree(Kind::Other, line, "namespace", parts)
            }
            "return_statement" => {
                let parts = children(node)
                    .map(|value| self.expr(value, Role::Asked))
                    .collect();
                ir::Node::new(Kind::Return, line).with(parts)
            }
            "if_statement" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "condition"));
                if let Some(consequence) = node.child_by_field_name("consequence") {
                    parts.push(self.single(consequence));
                }
                if let Some(alternative) = node.child_by_field_name("alternative") {
                    for part in children(alternative) {
                        parts.push(self.single(part));
                    }
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "switch_statement" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "value"));
                if let Some(body) = node.child_by_field_name("body") {
                    for case in children(body) {
                        let mut inner = Vec::new();
                        inner.extend(self.expr_at(case, "value"));
                        for statement in children(case) {
                            if case
                                .child_by_field_name("value")
                                .is_some_and(|value| value.id() == statement.id())
                            {
                                continue;
                            }
                            self.statement(statement, &mut inner);
                        }
                        let name = if case.kind() == "switch_default" {
                            "default"
                        } else {
                            "case"
                        };
                        inner = vec![ir::Node::tree(Kind::Other, line_of(case), name, inner)];
                        parts.extend(inner);
                    }
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "for_statement" => {
                let mut parts = Vec::new();
                for field in ["initializer", "condition", "increment"] {
                    let mut cursor = node.walk();
                    let found: Vec<Node<'_>> =
                        node.children_by_field_name(field, &mut cursor).collect();
                    for part in found {
                        parts.push(self.single(part));
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    parts.push(self.single(body));
                }
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "for_in_statement" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "right"));
                if let Some(left) = node.child_by_field_name("left") {
                    let left_line = line_of(left);
                    if node.child_by_field_name("kind").is_some() {
                        parts.push(self.pattern(left, None));
                    } else {
                        let target = self.target(left);
                        parts.push(ir::Node::new(Kind::Assign, left_line).with(vec![target]));
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    parts.push(self.single(body));
                }
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "while_statement" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "condition"));
                if let Some(body) = node.child_by_field_name("body") {
                    parts.push(self.single(body));
                }
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "do_statement" => {
                let mut parts = Vec::new();
                if let Some(body) = node.child_by_field_name("body") {
                    parts.push(self.single(body));
                }
                parts.extend(self.expr_at(node, "condition"));
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "try_statement" => {
                let mut parts = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "statement_block" => parts.push(self.block(part)),
                        "catch_clause" => {
                            let mut inner = Vec::new();
                            if let Some(parameter) = part.child_by_field_name("parameter") {
                                let mut bound = self.pattern(parameter, None);
                                bound.ty = self.ty_at(part, "type");
                                inner.push(bound);
                            }
                            if let Some(body) = part.child_by_field_name("body") {
                                inner.push(self.block(body));
                            }
                            parts.push(ir::Node::tree(Kind::Other, line_of(part), "catch", inner));
                        }
                        "finally_clause" => {
                            let inner = children(part).map(|block| self.single(block)).collect();
                            parts.push(ir::Node::tree(
                                Kind::Other,
                                line_of(part),
                                "finally",
                                inner,
                            ));
                        }
                        _ => {}
                    }
                }
                ir::Node::tree(Kind::Op, line, "try", parts)
            }
            "throw_statement" | "labeled_statement" | "with_statement" => {
                let name = match kind {
                    "throw_statement" => "throw",
                    "labeled_statement" => "label",
                    _ => "with",
                };
                let mut parts = Vec::new();
                for part in children(node) {
                    if part.kind() == "statement_identifier" {
                        continue;
                    }
                    if kind == "throw_statement" || part.kind() == "parenthesized_expression" {
                        parts.push(self.expr(part, Role::Plain));
                    } else {
                        parts.push(self.single(part));
                    }
                }
                let kind = if matches!(name, "throw" | "with") {
                    Kind::Op
                } else {
                    Kind::Other
                };
                ir::Node::tree(kind, line, name, parts)
            }
            "break_statement" | "continue_statement" | "debugger_statement" => ir::Node::tree(
                Kind::Other,
                line,
                kind.trim_end_matches("_statement"),
                Vec::new(),
            ),
            _ => self.expr(node, Role::Plain),
        };
        out.push(lowered);
    }

    /// One declarator of a `const`, `let` or `var`: a `let` of its name, or
    /// an `other` named `let` of its value and the names its pattern binds.
    /// One that names a function the module declares holds its type alone.
    fn declarator(&mut self, node: Node<'_>) -> ir::Node {
        let value = node.child_by_field_name("value");
        let declared_function = value.is_some_and(|value| self.defs.contains_key(&value.id()));
        let value = value
            .filter(|_| !declared_function)
            .map(|value| self.expr(value, Role::Plain));
        let mut lowered = match node.child_by_field_name("name") {
            Some(name) => self.pattern(name, value),
            None => ir::Node::named(Kind::Other, line_of(node), "let"),
        };
        if let Some(ty) = node.child_by_field_name("type") {
            lowered.ty = Some(self.ty(ty));
        }
        lowered
    }

    /// The names a pattern binds, given `value`: a `let` of a name, or a
    /// `bind` of the value and of what the pattern takes it apart into.
    fn pattern(&mut self, node: Node<'_>, value: Option<ir::Node>) -> ir::Node {
        let mut bound = self.bound(node);
        if bound.kind == Kind::Let {
            bound.children.extend(value);
            return bound;
        }
        ir::Node::binding(line_of(node), vec![bound], value.into_iter().collect())
    }

    /// What a pattern takes a value apart into, written as a literal of that
    /// value: a `let` for each name it binds, with a default's value under it.
    fn bound(&mut self, node: Node<'_>) -> ir::Node {
        let line = line_of(node);
        let text = self.text(node);
        match node.kind() {
            "identifier" => ir::Node::named(Kind::Let, line, text),
            "shorthand_property_identifier_pattern" => {
                let key = ir::Node::named(Kind::Lit, line, text);
                let name = ir::Node::named(Kind::Let, line, text);
                ir::Node::tree(Kind::Other, line, ":", vec![key, name])
            }
            "pair_pattern" => {
                let key = node.child_by_field_name("key").map(|key| self.key(key));
                let value = node.child_by_field_name("value");
                let value = value.map(|value| self.bound(value));
                let parts = key.into_iter().chain(value).collect();
                ir::Node::tree(Kind::Other, line, ":", parts)
            }
            "object_assignment_pattern" | "assignment_pattern" => {
                let bound = node.child_by_field_name("left");
                let mut bound: Vec<ir::Node> =
                    bound.map(|left| self.bound(left)).into_iter().collect();
                let default = self.expr_at(node, "right");
                if let Some(name) = bound.last_mut().and_then(only_name) {
                    name.children.extend(default);
                } else {
                    bound.extend(default);
                }
                match <[ir::Node; 1]>::try_from(bound) {
                    Ok([bound]) => bound,
                    Err(parts) => ir::Node::tree(Kind::Other, line, "=", parts),
                }
            }
            "object_pattern" => {
                let parts = children(node).map(|part| self.bound(part)).collect();
                ir::Node::tree(Kind::Other, line, "object", parts)
            }
            "array_pattern" => {
                let mut parts = Vec::new();
                let mut skips = true;
                let mut cursor = node.walk();
                for part in node.children(&mut cursor) {
                    if part.kind() == "," {
                        if skips {
                            parts.push(ir::Node::left_out(line));
                        }
                        skips = true;
                    } else if part.is_named() && !part.is_extra() {
                        parts.push(self.bound(part));
                        skips = false;
                    }
                }
                ir::Node::tree(Kind::Other, line, "array", parts)
            }
            "rest_pattern" => {
                let parts = children(node).map(|part| self.bound(part)).collect();
                ir::Node::tree(Kind::Other, line, "...", parts)
            }
            _ => self.expr(node, Role::Plain),
        }
    }

    /// The types a declaration in code writes, but its name and its generic
    /// parameters' names.
    fn declared_types(&self, node: Node<'_>) -> Vec<ir::Type> {
        let name = node.child_by_field_name("name").map(|name| name.id());
        let mut found = Vec::new();
        for child in children(node) {
            if Some(child.id()) == name {
                continue;
            }
            if child.kind() == "type_parameters" {
                found.extend(self.generic_bounds(child));
            } else if child.kind() == "formal_parameters" {
                for parameter in children(child) {
                    found.extend(self.ty_at(parameter, "type"));
                }
            } else {
                found.extend(self.types_from(child));
            }
        }
        found
    }

    /// A class written in code: an `other` named `class` of its heritage,
    /// its fields as `assign`s, its methods as `let`s of closures, and the
    /// rest of its body.
    fn class(&mut self, node: Node<'_>) -> ir::Node {
        let line = line_of(node);
        let mut parts = Vec::new();
        let mut bounds = Vec::new();
        parts.extend(self.decorators(node));
        for child in children(node) {
            if child.kind() == "class_heritage" {
                self.heritage(child, &mut bounds, &mut parts);
            }
        }
        if let Some(generics) = node.child_by_field_name("type_parameters") {
            bounds.extend(self.generic_bounds(generics));
        }
        if let Some(body) = node.child_by_field_name("body") {
            for member in children(body) {
                if !self.defs.contains_key(&member.id()) {
                    parts.push(self.member(member));
                }
            }
        }
        let mut class = ir::Node::tree(Kind::Other, line, "class", parts);
        if !bounds.is_empty() {
            class.ty = Some(types::applied("class", line, bounds));
        }
        class
    }

    /// A member of a class's body that is no def of its own.
    pub(super) fn member(&mut self, node: Node<'_>) -> ir::Node {
        let line = line_of(node);
        match node.kind() {
            "decorator" => ir::Node::tree(Kind::Other, line, "@", self.exprs(node)),
            "public_field_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or_else(String::new, |name| self.property_name(name));
                let mut parts = vec![ir::Node::named(Kind::Name, line, name)];
                parts.extend(self.decorators(node));
                parts.extend(self.expr_at(node, "value"));
                let mut assign = ir::Node::new(Kind::Assign, line).with(parts);
                assign.ty = self.ty_at(node, "type");
                assign
            }
            "method_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or_else(String::new, |name| self.property_name(name));
                let closure = self.closure(node);
                ir::Node::tree(Kind::Let, line, &name, vec![closure])
            }
            "class_static_block" => {
                let parts = children(node).map(|block| self.single(block)).collect();
                ir::Node::tree(Kind::Other, line, "static", parts)
            }
            _ => {
                let mut other = ir::Node::named(Kind::Other, line, node.kind());
                let found = self.declared_types(node);
                if !found.is_empty() {
                    other.ty = Some(types::applied(node.kind(), line, found));
                }
                other
            }
        }
    }

    /// A function written in place: a `let` for each parameter, then its
    /// body; what it returns and its generic bounds are its type.
    pub(super) fn closure(&mut self, node: Node<'_>) -> ir::Node {
        let line = line_of(node);
        let mut parts = Vec::new();
        if let Some(parameter) = node.child_by_field_name("parameter") {
            parts.push(ir::Node::named(
                Kind::Let,
                line_of(parameter),
                self.text(parameter),
            ));
        }
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in children(parameters) {
                let Some(pattern) = bound_by(parameter) else {
                    continue;
                };
                let default = self.expr_at(parameter, "value");
                let mut lowered = self.pattern(pattern, default);
                parts.extend(self.decorators(parameter));
                lowered.ty = self.ty_at(parameter, "type");
                parts.push(lowered);
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            parts.push(match body.kind() {
                "statement_block" => self.block(body),
                _ => self.expr(body, Role::Plain),
            });
        }
        let written = self.result_types(node);
        let mut closure = ir::Node::new(Kind::Closure, line).with(parts);
        if !written.is_empty() {
            closure.ty = Some(types::applied("=>", line, written));
        }
        closure
    }

    /// An identifier: a local, or a name that asks what it names when its
    /// `role` says so.
    fn identifier(&self, node: Node<'_>, role: Role) -> ir::Node {
        let line = line_of(node);
        let name = self.text(node);
        if self.scopes.is_local(node) {
            return ir::Node::named(Kind::Local, line, name);
        }
        let mut lowered = ir::Node::named(Kind::Name, line, name);
        let asks = match role {
            Role::Asked => true,
            Role::Base => self.namespaces.contains(name),
            Role::Plain => false,
        };
        if asks {
            lowered.symbol = ask();
            if matches!(role, Role::Base) {
                lowered.qualifier = Some(ir::Qualifier::Namespace);
            }
        }
        lowered
    }

    /// Each named child of `node`, as code.
    pub(super) fn exprs(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .map(|child| self.expr(child, Role::Plain))
            .collect()
    }

    /// What `node` has as its `field`, as code.
    pub(super) fn expr_at(&mut self, node: Node<'_>, field: &str) -> Option<ir::Node> {
        let value = node.child_by_field_name(field)?;
        Some(self.expr(value, Role::Plain))
    }

    /// An expression. An identifier asks as `role` says.
    pub(super) fn expr(&mut self, node: Node<'_>, role: Role) -> ir::Node {
        let line = line_of(node);
        let kind = node.kind();
        match kind {
            "identifier" => self.identifier(node, role),
            "parenthesized_expression" => ir::Node::ungroup(line, self.exprs(node)),
            "shorthand_property_identifier" => self.identifier(node, Role::Plain),
            "this" => ir::Node::named(Kind::Local, line, "this"),
            "super" | "import" => ir::Node::named(Kind::Other, line, kind),
            "property_identifier" | "private_property_identifier" => {
                ir::Node::named(Kind::Name, line, self.text(node))
            }
            "number" | "string" | "true" | "false" | "null" | "undefined" | "regex" => {
                ir::Node::named(Kind::Lit, line, self.text(node))
            }
            "template_string" => {
                let holes: Vec<Node<'_>> = children(node)
                    .filter(|child| child.kind() == "template_substitution")
                    .collect();
                let text = text_around(self.source, node, &holes);
                let fields = holes
                    .into_iter()
                    .flat_map(children)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|field| self.expr(field, Role::Plain))
                    .collect();
                ir::Node::tree(Kind::Lit, line, &text, fields)
            }
            "member_expression" => self.member_field(node, true),
            "subscript_expression" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "object"));
                parts.extend(self.expr_at(node, "index"));
                ir::Node::new(Kind::Index, line).with(parts)
            }
            "call_expression" => {
                let mut parts = Vec::new();
                if let Some(function) = node.child_by_field_name("function") {
                    let callee = if function.kind() == "identifier"
                        && matches!(self.text(function), "require" | "import")
                    {
                        Role::Plain
                    } else {
                        Role::Asked
                    };
                    parts.push(self.expr(function, callee));
                }
                if let Some(arguments) = node.child_by_field_name("arguments") {
                    parts.extend(self.arguments(arguments));
                }
                let mut call = ir::Node::new(Kind::Call, line).with(parts);
                call.ty = self.type_arguments(node);
                call
            }
            "new_expression" => {
                let mut parts = Vec::new();
                if let Some(constructor) = node.child_by_field_name("constructor") {
                    let made = self.constructor(constructor);
                    parts.push(ir::Node::tree(Kind::Other, line, "new", vec![made]));
                }
                if let Some(arguments) = node.child_by_field_name("arguments") {
                    parts.extend(self.arguments(arguments));
                }
                let mut call = ir::Node::new(Kind::Call, line).with(parts);
                call.ty = self.type_arguments(node);
                call
            }
            "assignment_expression" => {
                let mut parts = Vec::new();
                if let Some(left) = node.child_by_field_name("left") {
                    parts.push(self.target(left));
                }
                parts.extend(self.expr_at(node, "right"));
                ir::Node::new(Kind::Assign, line).with(parts)
            }
            "augmented_assignment_expression" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "left"));
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("=", |op| self.text(op));
                let value = self.expr_at(node, "right");
                parts.push(ir::Node::tree(
                    Kind::Op,
                    line,
                    operator,
                    value.into_iter().collect(),
                ));
                ir::Node::new(Kind::Assign, line).with(parts)
            }
            "binary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |op| self.text(op));
                let parts = ["left", "right"]
                    .into_iter()
                    .filter_map(|field| node.child_by_field_name(field))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|part| self.expr(part, Role::Plain))
                    .collect();
                ir::Node::tree(Kind::Op, line, operator, parts)
            }
            "unary_expression" | "update_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |op| self.text(op));
                let parts = self.expr_at(node, "argument").into_iter().collect();
                match operator {
                    "typeof" | "void" => ir::Node::tree(Kind::Other, line, operator, parts),
                    "delete" => {
                        let removal = ir::Node::tree(Kind::Assign, line, operator, parts);
                        // The expression gives back whether the removal succeeded.
                        ir::Node::tree(Kind::Op, line, operator, vec![removal])
                    }
                    "++" | "--" => {
                        let operation = ir::Node::named(Kind::Op, line, operator);
                        ir::Node::new(Kind::Assign, line)
                            .with(parts.into_iter().chain([operation]).collect())
                    }
                    _ => ir::Node::tree(Kind::Op, line, operator, parts),
                }
            }
            "ternary_expression" => {
                let parts = ["condition", "consequence", "alternative"]
                    .into_iter()
                    .filter_map(|field| node.child_by_field_name(field))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|part| self.expr(part, Role::Plain))
                    .collect();
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "arrow_function" | "function_expression" | "generator_function" | "function" => {
                self.closure(node)
            }
            "class" => self.class(node),
            "object" => {
                let parts = children(node).map(|entry| self.entry(entry)).collect();
                ir::Node::tree(Kind::Other, line, "object", parts)
            }
            "pair" => self.entry(node),
            _ => self.wrapper(node),
        }
    }

    /// The places a destructuring assignment writes, with its keys and defaults.
    fn target(&mut self, node: Node<'_>) -> ir::Node {
        let line = line_of(node);
        match node.kind() {
            "array_pattern" | "object_pattern" | "rest_pattern" => {
                let parts = children(node).map(|part| self.target(part)).collect();
                ir::Node::new(Kind::Group, line).with(parts)
            }
            "pair_pattern" | "assignment_pattern" | "object_assignment_pattern" => {
                let mut parts = Vec::new();
                for child in children(node) {
                    if ["key", "right"]
                        .iter()
                        .any(|field| node.child_by_field_name(field) == Some(child))
                    {
                        let value = self.expr(child, Role::Plain);
                        parts.push(ir::Node::new(Kind::Other, value.line).with(vec![value]));
                    } else {
                        parts.push(self.target(child));
                    }
                }
                ir::Node::new(Kind::Group, line).with(parts)
            }
            "shorthand_property_identifier_pattern" => self.identifier(node, Role::Plain),
            _ => self.expr(node, Role::Plain),
        }
    }

    /// An expression that holds others under a name of its syntax.
    fn wrapper(&mut self, node: Node<'_>) -> ir::Node {
        let line = line_of(node);
        let kind = node.kind();
        let name = match kind {
            "sequence_expression" => ",",
            "array" => "array",
            "spread_element" => "...",
            "await_expression" => "await",
            "yield_expression" => "yield",
            "non_null_expression" => "!",
            "as_expression" => "as",
            "satisfies_expression" => "satisfies",
            "type_assertion" => "<T>",
            "instantiation_expression" => "<>",
            _ => kind,
        };
        let mut parts = Vec::new();
        let mut written = Vec::new();
        for child in children(node) {
            match child.kind() {
                "type_arguments" => written.extend(self.types(child)),
                inner if types::is_type(inner) => written.push(self.ty(child)),
                // The closing tag only says the opening one's name again.
                "jsx_closing_element" => {}
                "jsx_text" | "html_character_reference" => {
                    let text = self.text(child).trim();
                    if !text.is_empty() {
                        parts.push(ir::Node::named(Kind::Lit, line_of(child), text));
                    }
                }
                // A tag in lower case is an element of the page.
                "identifier"
                    if matches!(kind, "jsx_opening_element" | "jsx_self_closing_element")
                        && self
                            .text(child)
                            .starts_with(|first: char| first.is_lowercase()) =>
                {
                    parts.push(ir::Node::named(
                        Kind::Name,
                        line_of(child),
                        self.text(child),
                    ));
                }
                "statement_block" => parts.push(self.block(child)),
                _ if kind == "sequence_expression" => match self.expr(child, Role::Plain) {
                    flat if flat.kind == Kind::Other && flat.name() == "," => {
                        parts.extend(flat.children);
                    }
                    other => parts.push(other),
                },
                _ => parts.push(self.expr(child, Role::Plain)),
            }
        }
        let kind = match kind {
            "await_expression" => Kind::Await,
            "spread_element" => Kind::Spread,
            "yield_expression" => Kind::Op,
            "non_null_expression" | "as_expression" | "satisfies_expression" | "type_assertion" => {
                Kind::View
            }
            _ => Kind::Other,
        };
        let mut lowered = ir::Node::tree(kind, line, name, parts);
        if !written.is_empty() {
            lowered.ty = Some(match <[ir::Type; 1]>::try_from(written) {
                Ok([only]) if name != "<>" && name != "<T>" => only,
                Ok([only]) => types::applied("<>", line, vec![only]),
                Err(written) => types::applied("<>", line, written),
            });
        }
        lowered
    }

    /// An entry of an object: an `other` named `:` of its key and value.
    fn entry(&mut self, node: Node<'_>) -> ir::Node {
        let line = line_of(node);
        match node.kind() {
            "pair" => {
                let mut parts = Vec::new();
                if let Some(key) = node.child_by_field_name("key") {
                    parts.push(self.key(key));
                }
                parts.extend(self.expr_at(node, "value"));
                ir::Node::tree(Kind::Other, line, ":", parts)
            }
            "method_definition" => {
                let key = node
                    .child_by_field_name("name")
                    .map_or_else(String::new, |n| self.property_name(n));
                let closure = self.closure(node);
                ir::Node::tree(
                    Kind::Other,
                    line,
                    ":",
                    vec![ir::Node::named(Kind::Lit, line, key), closure],
                )
            }
            _ => self.expr(node, Role::Plain),
        }
    }

    /// What names a member of an object.
    fn key(&mut self, key: Node<'_>) -> ir::Node {
        let line = line_of(key);
        if key.kind() != "computed_property_name" {
            return ir::Node::named(Kind::Lit, line, self.property_name(key));
        }
        let inner = children(key).map(|inner| self.expr(inner, Role::Plain));
        let inner = inner.collect();
        ir::Node::tree(Kind::Other, line, "[]", inner)
    }

    /// A call's arguments: an identifier among them asks what it names.
    fn arguments(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        if node.kind() != "arguments" {
            return vec![self.expr(node, Role::Plain)];
        }
        children(node)
            .map(|argument| self.expr(argument, Role::Asked))
            .collect()
    }

    /// What `new` makes: a `name` of its path when it is a dotted path, and
    /// otherwise the code written, its outermost member asking nothing.
    fn constructor(&mut self, node: Node<'_>) -> ir::Node {
        let line = line_of(node);
        let text = self.text(node);
        let dotted = !text.is_empty()
            && text
                .split('.')
                .all(|part| !part.trim().is_empty() && part.trim().chars().all(is_name_char));
        if node.kind() == "identifier" {
            return self.identifier(node, Role::Asked);
        }
        if dotted && matches!(node.kind(), "member_expression" | "nested_identifier") {
            let path: Vec<&str> = text.split('.').map(str::trim).collect();
            let mut name = ir::Node::named(Kind::Name, line, path.join("."));
            name.symbol = ask();
            return name;
        }
        if node.kind() == "member_expression" {
            return self.member_field(node, false);
        }
        self.expr(node, Role::Plain)
    }

    /// A member: a `field` of its name, holding what it is read from.
    fn member_field(&mut self, node: Node<'_>, asks: bool) -> ir::Node {
        let line = line_of(node);
        let name = node
            .child_by_field_name("property")
            .map_or_else(String::new, |property| self.property_name(property));
        let mut field = ir::Node::named(Kind::Field, line, name);
        if asks {
            field.symbol = ask();
        }
        if let Some(object) = node.child_by_field_name("object") {
            field.children.push(self.expr(object, Role::Base));
        }
        field
    }
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}
