//! TypeScript code, lowered to the kinds in `docs/ir.md`. A name asks
//! for a symbol when called, passed to a call, returned or constructed.
//! For a member's base only a namespace import asks, since an ordinary
//! name there is a value. The member itself always asks.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children, types};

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

fn node_at(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    ir::Node::named(kind, line, name).with(children)
}

impl Lowerer<'_, '_> {
    /// A block of statements.
    pub(super) fn block(&mut self, block: Node<'_>) -> ir::Node {
        let mut parts = Vec::new();
        for statement in children(block) {
            self.statement(statement, &mut parts);
        }
        ir::Node::new(Kind::Block, self.line(block)).with(parts)
    }

    /// One statement, as one node: a block when it is more than one.
    fn single(&mut self, node: Node<'_>) -> ir::Node {
        if node.kind() == "statement_block" {
            return self.block(node);
        }
        let mut parts = Vec::new();
        self.statement(node, &mut parts);
        match <[ir::Node; 1]>::try_from(parts) {
            Ok([only]) => only,
            Err(parts) => ir::Node::new(Kind::Block, self.line(node)).with(parts),
        }
    }

    /// A statement, added to `out`; nothing for a declaration that is a def.
    pub(super) fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        if self.defs.contains_key(&node.id()) {
            return;
        }
        let line = self.line(node);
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
                let decorators: Vec<ir::Node> = children(node)
                    .into_iter()
                    .filter(|child| child.kind() == "decorator")
                    .flat_map(children)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|decorator| self.expr(decorator, Role::Plain))
                    .collect();
                if !decorators.is_empty() {
                    out.push(node_at(Kind::Other, line, "@", decorators));
                }
                if let Some(declaration) = node.child_by_field_name("declaration") {
                    self.statement(declaration, out);
                } else if let Some(value) = node.child_by_field_name("value")
                    && !self.defs.contains_key(&value.id())
                {
                    let value = self.expr(value, Role::Plain);
                    out.push(node_at(Kind::Other, line, "export", vec![value]));
                }
                return;
            }
            "ambient_declaration" => {
                for part in children(node) {
                    if part.kind() == "statement_block" {
                        for statement in children(part) {
                            self.statement(statement, out);
                        }
                    } else {
                        self.statement(part, out);
                    }
                }
                return;
            }
            "import_statement" => node_at(Kind::Other, line, "import", Vec::new()),
            "empty_statement" => node_at(Kind::Other, line, ";", Vec::new()),
            "statement_block" => self.block(node),
            "function_declaration" | "generator_function_declaration" => {
                let closure = self.closure(node);
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |name| self.text(name));
                node_at(Kind::Let, line, name, vec![closure])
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
                node_at(Kind::Other, line, "enum", values)
            }
            "internal_module" | "module" => {
                let mut parts = Vec::new();
                if let Some(body) = node.child_by_field_name("body") {
                    for statement in children(body) {
                        self.statement(statement, &mut parts);
                    }
                }
                node_at(Kind::Other, line, "namespace", parts)
            }
            "return_statement" => {
                let parts = children(node)
                    .into_iter()
                    .map(|value| self.expr(value, Role::Asked))
                    .collect();
                ir::Node::new(Kind::Return, line).with(parts)
            }
            "if_statement" => {
                let mut parts = Vec::new();
                if let Some(condition) = node.child_by_field_name("condition") {
                    parts.push(self.expr(condition, Role::Plain));
                }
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
                if let Some(value) = node.child_by_field_name("value") {
                    parts.push(self.expr(value, Role::Plain));
                }
                if let Some(body) = node.child_by_field_name("body") {
                    for case in children(body) {
                        let mut inner = Vec::new();
                        if let Some(value) = case.child_by_field_name("value") {
                            inner.push(self.expr(value, Role::Plain));
                        }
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
                        inner = vec![node_at(Kind::Other, self.line(case), name, inner)];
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
                if let Some(right) = node.child_by_field_name("right") {
                    parts.push(self.expr(right, Role::Plain));
                }
                if let Some(left) = node.child_by_field_name("left") {
                    let left_line = self.line(left);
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
                if let Some(condition) = node.child_by_field_name("condition") {
                    parts.push(self.expr(condition, Role::Plain));
                }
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
                if let Some(condition) = node.child_by_field_name("condition") {
                    parts.push(self.expr(condition, Role::Plain));
                }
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
                                bound.ty = part.child_by_field_name("type").map(|ty| self.ty(ty));
                                inner.push(bound);
                            }
                            if let Some(body) = part.child_by_field_name("body") {
                                inner.push(self.block(body));
                            }
                            parts.push(node_at(Kind::Other, self.line(part), "catch", inner));
                        }
                        "finally_clause" => {
                            let inner = children(part)
                                .into_iter()
                                .map(|block| self.single(block))
                                .collect();
                            parts.push(node_at(Kind::Other, self.line(part), "finally", inner));
                        }
                        _ => {}
                    }
                }
                node_at(Kind::Op, line, "try", parts)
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
                node_at(kind, line, name, parts)
            }
            "break_statement" | "continue_statement" | "debugger_statement" => node_at(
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
            None => ir::Node::named(Kind::Other, self.line(node), "let"),
        };
        if let Some(ty) = node.child_by_field_name("type") {
            lowered.ty = Some(self.ty(ty));
        }
        lowered
    }

    /// The names a pattern binds, given `value`: a `let` of a name, or an
    /// `other` named `let` of the value and a `let` for each name, with a
    /// default's value under its name.
    fn pattern(&mut self, node: Node<'_>, value: Option<ir::Node>) -> ir::Node {
        let line = self.line(node);
        if node.kind() == "identifier" {
            return node_at(
                Kind::Let,
                line,
                self.text(node),
                value.into_iter().collect(),
            );
        }
        let mut pattern = Vec::new();
        self.bound(node, &mut pattern);
        ir::Node::binding(line, pattern, value.into_iter().collect())
    }

    /// A `let` for each name a pattern binds.
    fn bound(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let line = self.line(node);
        match node.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                out.push(ir::Node::named(Kind::Let, line, self.text(node)));
            }
            "pair_pattern" => {
                if let Some(value) = node.child_by_field_name("value") {
                    self.bound(value, out);
                }
            }
            "object_assignment_pattern" | "assignment_pattern" => {
                let default = node
                    .child_by_field_name("right")
                    .map(|right| self.expr(right, Role::Plain));
                if let Some(left) = node.child_by_field_name("left") {
                    let mut names = Vec::new();
                    self.bound(left, &mut names);
                    if let (Some(default), [only]) = (default, names.as_mut_slice()) {
                        only.children.push(default);
                    }
                    out.extend(names);
                }
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                for child in children(node) {
                    self.bound(child, out);
                }
            }
            _ => out.push(self.expr(node, Role::Plain)),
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
                    if let Some(ty) = parameter.child_by_field_name("type") {
                        found.push(self.ty(ty));
                    }
                }
            } else if types::is_type(child.kind()) {
                found.push(self.ty(child));
            } else {
                found.extend(self.inner_types(child));
            }
        }
        found
    }

    /// A class written in code: an `other` named `class` of its heritage,
    /// its fields as `assign`s, its methods as `let`s of closures, and the
    /// rest of its body.
    fn class(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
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
        let mut class = node_at(Kind::Other, line, "class", parts);
        if !bounds.is_empty() {
            class.ty = Some(types::applied("class", line, bounds));
        }
        class
    }

    /// A member of a class's body that is no def of its own.
    pub(super) fn member(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "decorator" => {
                let parts = children(node)
                    .into_iter()
                    .map(|decorator| self.expr(decorator, Role::Plain))
                    .collect();
                node_at(Kind::Other, line, "@", parts)
            }
            "public_field_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or_else(String::new, |name| self.property_name(name));
                let mut parts = vec![ir::Node::named(Kind::Name, line, name)];
                parts.extend(self.decorators(node));
                if let Some(value) = node.child_by_field_name("value") {
                    parts.push(self.expr(value, Role::Plain));
                }
                let mut assign = ir::Node::new(Kind::Assign, line).with(parts);
                assign.ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
                assign
            }
            "method_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or_else(String::new, |name| self.property_name(name));
                let closure = self.closure(node);
                node_at(Kind::Let, line, &name, vec![closure])
            }
            "class_static_block" => {
                let parts = children(node)
                    .into_iter()
                    .map(|block| self.single(block))
                    .collect();
                node_at(Kind::Other, line, "static", parts)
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
        let line = self.line(node);
        let mut parts = Vec::new();
        if let Some(parameter) = node.child_by_field_name("parameter") {
            parts.push(ir::Node::named(
                Kind::Let,
                self.line(parameter),
                self.text(parameter),
            ));
        }
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in children(parameters) {
                let Some(pattern) = parameter
                    .child_by_field_name("pattern")
                    .or_else(|| parameter.child_by_field_name("name"))
                else {
                    continue;
                };
                let default = parameter
                    .child_by_field_name("value")
                    .map(|value| self.expr(value, Role::Plain));
                let mut lowered = self.pattern(pattern, default);
                parts.extend(self.decorators(parameter));
                lowered.ty = parameter.child_by_field_name("type").map(|ty| self.ty(ty));
                parts.push(lowered);
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            parts.push(match body.kind() {
                "statement_block" => self.block(body),
                _ => self.expr(body, Role::Plain),
            });
        }
        let mut written = Vec::new();
        written.extend(
            node.child_by_field_name("return_type")
                .map(|ty| self.ty(ty)),
        );
        if let Some(generics) = node.child_by_field_name("type_parameters") {
            written.extend(self.generic_bounds(generics));
        }
        let mut closure = ir::Node::new(Kind::Closure, line).with(parts);
        if !written.is_empty() {
            closure.ty = Some(types::applied("=>", line, written));
        }
        closure
    }

    /// An identifier: a local, or a name that asks what it names when its
    /// `role` says so.
    fn identifier(&self, node: Node<'_>, role: Role) -> ir::Node {
        let line = self.line(node);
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

    /// An expression. An identifier asks as `role` says.
    pub(super) fn expr(&mut self, node: Node<'_>, role: Role) -> ir::Node {
        let line = self.line(node);
        let kind = node.kind();
        match kind {
            "identifier" => self.identifier(node, role),
            "parenthesized_expression" => {
                let parts = children(node)
                    .into_iter()
                    .map(|value| self.expr(value, Role::Plain))
                    .collect();
                ir::Node::ungroup(line, parts)
            }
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
                let fields: Vec<ir::Node> = children(node)
                    .into_iter()
                    .filter(|child| child.kind() == "template_substitution")
                    .flat_map(children)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|field| self.expr(field, Role::Plain))
                    .collect();
                if fields.is_empty() {
                    ir::Node::named(Kind::Lit, line, self.text(node))
                } else {
                    node_at(Kind::Template, line, "str", fields)
                }
            }
            "member_expression" => self.member_field(node, true),
            "subscript_expression" => {
                let mut parts = Vec::new();
                if let Some(object) = node.child_by_field_name("object") {
                    parts.push(self.expr(object, Role::Plain));
                }
                if let Some(index) = node.child_by_field_name("index") {
                    parts.push(self.expr(index, Role::Plain));
                }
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
                    parts.push(node_at(Kind::Other, line, "new", vec![made]));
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
                if let Some(right) = node.child_by_field_name("right") {
                    parts.push(self.expr(right, Role::Plain));
                }
                ir::Node::new(Kind::Assign, line).with(parts)
            }
            "augmented_assignment_expression" => {
                let mut parts = Vec::new();
                if let Some(left) = node.child_by_field_name("left") {
                    parts.push(self.expr(left, Role::Plain));
                }
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("=", |op| self.text(op));
                let value = node
                    .child_by_field_name("right")
                    .map(|right| self.expr(right, Role::Plain));
                parts.push(node_at(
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
                node_at(Kind::Op, line, operator, parts)
            }
            "unary_expression" | "update_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |op| self.text(op));
                let parts = node
                    .child_by_field_name("argument")
                    .map(|argument| self.expr(argument, Role::Plain))
                    .into_iter()
                    .collect();
                match operator {
                    "typeof" | "void" => node_at(Kind::Other, line, operator, parts),
                    "delete" => {
                        let removal = node_at(Kind::Remove, line, operator, parts);
                        // The expression gives back whether the removal succeeded.
                        node_at(Kind::Op, line, operator, vec![removal])
                    }
                    "++" | "--" => {
                        let operation = ir::Node::named(Kind::Op, line, operator);
                        ir::Node::new(Kind::Assign, line)
                            .with(parts.into_iter().chain([operation]).collect())
                    }
                    _ => node_at(Kind::Op, line, operator, parts),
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
                let parts = children(node)
                    .into_iter()
                    .map(|entry| self.entry(entry))
                    .collect();
                node_at(Kind::Other, line, "object", parts)
            }
            "pair" => self.entry(node),
            _ => self.wrapper(node),
        }
    }

    /// The places a destructuring assignment writes, with its keys and defaults.
    fn target(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "array_pattern" | "object_pattern" | "rest_pattern" => {
                let parts = children(node)
                    .into_iter()
                    .map(|part| self.target(part))
                    .collect();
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
        let line = self.line(node);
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
                "jsx_text" | "html_character_reference" => {}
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
        let mut lowered = node_at(kind, line, name, parts);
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
        let line = self.line(node);
        match node.kind() {
            "pair" => {
                let mut parts = Vec::new();
                if let Some(key) = node.child_by_field_name("key") {
                    parts.push(match key.kind() {
                        "computed_property_name" => {
                            let inner = children(key)
                                .into_iter()
                                .map(|inner| self.expr(inner, Role::Plain))
                                .collect();
                            node_at(Kind::Other, self.line(key), "[]", inner)
                        }
                        _ => ir::Node::named(Kind::Lit, self.line(key), self.property_name(key)),
                    });
                }
                if let Some(value) = node.child_by_field_name("value") {
                    parts.push(self.expr(value, Role::Plain));
                }
                node_at(Kind::Other, line, ":", parts)
            }
            "method_definition" => {
                let key = node
                    .child_by_field_name("name")
                    .map_or_else(String::new, |n| self.property_name(n));
                let closure = self.closure(node);
                node_at(
                    Kind::Other,
                    line,
                    ":",
                    vec![ir::Node::named(Kind::Lit, line, key), closure],
                )
            }
            _ => self.expr(node, Role::Plain),
        }
    }

    /// A call's arguments: an identifier among them asks what it names.
    fn arguments(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        if node.kind() != "arguments" {
            return vec![self.expr(node, Role::Plain)];
        }
        children(node)
            .into_iter()
            .map(|argument| self.expr(argument, Role::Asked))
            .collect()
    }

    /// What `new` makes: a `name` of its path when it is a dotted path, and
    /// otherwise the code written, its outermost member asking nothing.
    fn constructor(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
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
        let line = self.line(node);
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
