//! Java code and types, lowered to the kinds in `docs/ir.md`. A name
//! written alone is a local, a member of the class it is written in, or a
//! name asking what it names; a member always asks.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lang::jvm::lower::{asking, assignment, named_type, tested};
use crate::treesitter::syntax::{children, line_of, text_around};

use super::{Lowerer, TYPES};

/// An array of `element`s.
pub(super) fn array_of(element: ir::Type, line: u32) -> ir::Type {
    let mut ty = ir::Type::new("[]", line)
        .formed(ir::Form::Array)
        .shared(ir::Sharing::Object);
    ty.args = vec![element];
    ty
}

impl Lowerer<'_> {
    /// Each named child of `node`, lowered.
    pub fn all(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node).map(|child| self.expr(child)).collect()
    }

    /// A block of statements, in a scope of its own.
    fn block(&mut self, node: Node<'_>) -> ir::Node {
        self.code.enter();
        let mut parts = Vec::new();
        for statement in children(node) {
            self.statement(statement, &mut parts);
        }
        self.code.leave();
        ir::Node::block(line_of(node), parts)
    }

    /// One statement as one node, in a scope of its own.
    fn single(&mut self, node: Node<'_>) -> ir::Node {
        if node.kind() == "block" {
            return self.block(node);
        }
        self.code.enter();
        let mut parts = Vec::new();
        self.statement(node, &mut parts);
        self.code.leave();
        ir::Node::joined(line_of(node), parts)
    }

    /// The local that `name` names, which something else gives its value.
    fn named(&mut self, name: Node<'_>, at: u32, ty: Option<ir::Type>) -> ir::Node {
        let name = self.text(name);
        self.code.local(name, at, ty, None)
    }

    /// The type a declaration writes, or none for `var`.
    fn declared(&mut self, node: Node<'_>) -> Option<ir::Type> {
        let ty = node.child_by_field_name("type")?;
        (self.text(ty) != "var").then(|| self.ty(ty))
    }

    /// `int a = 1, b;`: a `let` for each name.
    fn declaration(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let ty = self.declared(node);
        let mut cursor = node.walk();
        let declarators: Vec<Node<'_>> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        for declarator in declarators {
            let Some(name) = declarator.child_by_field_name("name") else {
                continue;
            };
            let value = self.expr_at(declarator, "value");
            let name = self.text(name);
            out.push(
                self.code
                    .local(name, line_of(declarator), ty.clone(), value),
            );
        }
    }

    /// A statement, added to `out`.
    pub fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let at = line_of(node);
        let kind = node.kind();
        let lowered = match kind {
            "local_variable_declaration" | "field_declaration" => {
                self.declaration(node, out);
                return;
            }
            "expression_statement" => {
                out.extend(self.all(node));
                return;
            }
            "block" => self.block(node),
            "if_statement" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "condition"));
                for field in ["consequence", "alternative"] {
                    parts.extend(node.child_by_field_name(field).map(|arm| self.single(arm)));
                }
                ir::Node::new(Kind::Branch, at).with(parts)
            }
            "while_statement" | "do_statement" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "condition"));
                parts.extend(
                    node.child_by_field_name("body")
                        .map(|body| self.single(body)),
                );
                ir::Node::new(Kind::Loop, at).with(parts)
            }
            "for_statement" => {
                self.code.enter();
                let mut parts = Vec::new();
                let mut cursor = node.walk();
                let init: Vec<Node<'_>> =
                    node.children_by_field_name("init", &mut cursor).collect();
                for part in init {
                    self.statement(part, &mut parts);
                }
                parts.extend(self.expr_at(node, "condition"));
                let mut cursor = node.walk();
                let update: Vec<Node<'_>> =
                    node.children_by_field_name("update", &mut cursor).collect();
                for part in update {
                    parts.push(self.expr(part));
                }
                parts.extend(
                    node.child_by_field_name("body")
                        .map(|body| self.single(body)),
                );
                self.code.leave();
                ir::Node::new(Kind::Loop, at).with(parts)
            }
            "enhanced_for_statement" => {
                self.code.enter();
                let mut parts = Vec::new();
                let over = self.expr_at(node, "value");
                parts.extend(over);
                if let Some(name) = node.child_by_field_name("name") {
                    let ty = self.declared(node);
                    parts.push(self.named(name, at, ty));
                }
                parts.extend(
                    node.child_by_field_name("body")
                        .map(|body| self.single(body)),
                );
                self.code.leave();
                ir::Node::new(Kind::Loop, at).with(parts)
            }
            "return_statement" => ir::Node::new(Kind::Return, at).with(self.all(node)),
            "throw_statement" | "yield_statement" | "assert_statement" => {
                let name = kind.trim_end_matches("_statement");
                ir::Node::tree(Kind::Op, at, name, self.all(node))
            }
            "synchronized_statement" => {
                let mut parts = Vec::new();
                for part in children(node) {
                    parts.push(match part.kind() {
                        "block" => self.block(part),
                        _ => self.expr(part),
                    });
                }
                ir::Node::tree(Kind::Op, at, "synchronized", parts)
            }
            "break_statement" | "continue_statement" => ir::Node::tree(
                Kind::Other,
                at,
                kind.trim_end_matches("_statement"),
                Vec::new(),
            ),
            "labeled_statement" => {
                let parts = children(node)
                    .filter(|part| part.kind() != "identifier")
                    .map(|part| self.single(part))
                    .collect();
                ir::Node::tree(Kind::Other, at, "label", parts)
            }
            "try_statement" | "try_with_resources_statement" => self.attempt(node),
            "explicit_constructor_invocation" => {
                let mut parts = Vec::new();
                if let Some(constructor) = node.child_by_field_name("constructor") {
                    let name = self.text(constructor);
                    let callee = match node.child_by_field_name("object") {
                        Some(object) => {
                            ir::Node::tree(Kind::Field, at, name, vec![self.expr(object)])
                        }
                        None => ir::Node::named(Kind::Local, at, name),
                    };
                    parts.push(callee);
                }
                parts.extend(
                    node.child_by_field_name("arguments")
                        .map(|arguments| self.all(arguments))
                        .unwrap_or_default(),
                );
                if parts.is_empty() {
                    ir::Node::tree(Kind::Other, at, "constructor", parts)
                } else {
                    ir::Node::new(Kind::Call, at).with(parts)
                }
            }
            kind if TYPES.contains(&kind) => {
                let class = node
                    .child_by_field_name("body")
                    .map(|body| self.anonymous(body));
                match node.child_by_field_name("name") {
                    Some(name) => {
                        let name = self.text(name);
                        self.code.declare(name);
                        ir::Node::tree(Kind::Let, at, name, class.into_iter().collect())
                    }
                    None => return,
                }
            }
            _ => self.expr(node),
        };
        out.push(lowered);
    }

    /// `try (resources) { } catch (E e) { } finally { }`: an `op` named
    /// `try` of its resources and block, a `catch` for each handler, and
    /// `finally`.
    fn attempt(&mut self, node: Node<'_>) -> ir::Node {
        self.code.enter();
        let mut parts = Vec::new();
        if let Some(resources) = node.child_by_field_name("resources") {
            for resource in children(resources) {
                match resource.child_by_field_name("name") {
                    Some(name) => {
                        let ty = self.declared(resource);
                        let value = self.expr_at(resource, "value");
                        let name = self.text(name);
                        parts.push(self.code.local(name, line_of(resource), ty, value));
                    }
                    None => parts.extend(self.all(resource)),
                }
            }
        }
        parts.extend(
            node.child_by_field_name("body")
                .map(|body| self.block(body)),
        );
        self.code.leave();
        for clause in children(node) {
            let at = line_of(clause);
            match clause.kind() {
                "catch_clause" => {
                    self.code.enter();
                    let mut inner = Vec::new();
                    for part in children(clause) {
                        match part.kind() {
                            "catch_formal_parameter" => {
                                let Some(name) = part.child_by_field_name("name") else {
                                    continue;
                                };
                                let types: Vec<ir::Type> = children(part)
                                    .filter(|child| child.kind() == "catch_type")
                                    .flat_map(children)
                                    .map(|ty| self.ty(ty))
                                    .collect();
                                let ty = match <[ir::Type; 1]>::try_from(types) {
                                    Ok([only]) => Some(only),
                                    Err(types) if types.is_empty() => None,
                                    Err(types) => {
                                        let mut union =
                                            ir::Type::new("|", at).formed(ir::Form::Union);
                                        union.args = types;
                                        Some(union)
                                    }
                                };
                                inner.push(self.named(name, at, ty));
                            }
                            "block" => inner.push(self.block(part)),
                            _ => {}
                        }
                    }
                    self.code.leave();
                    parts.push(ir::Node::tree(Kind::Other, at, "catch", inner));
                }
                "finally_clause" => {
                    let inner = children(clause).map(|block| self.block(block)).collect();
                    parts.push(ir::Node::tree(Kind::Other, at, "finally", inner));
                }
                _ => {}
            }
        }
        ir::Node::tree(Kind::Op, line_of(node), "try", parts)
    }

    /// `switch (x) { case A -> ...; default: ... }`: a branch on what is
    /// switched on, an `other` named `case` or `default` for each arm.
    fn switch(&mut self, node: Node<'_>) -> ir::Node {
        let mut parts = Vec::new();
        parts.extend(self.expr_at(node, "condition"));
        for arm in node
            .child_by_field_name("body")
            .into_iter()
            .flat_map(children)
        {
            self.code.enter();
            let mut inner = Vec::new();
            let mut default = false;
            for part in children(arm) {
                if part.kind() != "switch_label" {
                    self.statement(part, &mut inner);
                    continue;
                }
                default |=
                    children(part).next().is_none() || self.text(part).starts_with("default");
                for label in children(part) {
                    match label.kind() {
                        "pattern" | "type_pattern" | "record_pattern" => {
                            self.pattern(label, &mut inner);
                        }
                        "guard" => inner.extend(self.all(label)),
                        _ => inner.push(self.expr(label)),
                    }
                }
            }
            self.code.leave();
            let name = if default { "default" } else { "case" };
            parts.push(ir::Node::tree(Kind::Other, line_of(arm), name, inner));
        }
        ir::Node::new(Kind::Branch, line_of(node)).with(parts)
    }

    /// The names a pattern binds, each a `let` of the type it tests for.
    fn pattern(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let at = line_of(node);
        match node.kind() {
            "pattern" | "record_pattern_body" => {
                for part in children(node) {
                    self.pattern(part, out);
                }
            }
            "type_pattern" | "record_pattern_component" => {
                let parts: Vec<Node<'_>> = children(node).collect();
                let ty = parts
                    .iter()
                    .find(|part| !matches!(part.kind(), "identifier" | "underscore_pattern"))
                    .map(|ty| self.ty(*ty));
                match parts.iter().find(|part| part.kind() == "identifier") {
                    Some(name) => out.push(self.named(*name, at, ty)),
                    None => out.push(tested(at, ty)),
                }
            }
            "record_pattern" => {
                let mut inner = Vec::new();
                let mut ty = None;
                for part in children(node) {
                    match part.kind() {
                        "record_pattern_body" => self.pattern(part, &mut inner),
                        "identifier" => ty = Some(named_type(self.text(part), at, Vec::new())),
                        _ => ty = Some(self.ty(part)),
                    }
                }
                let mut tested = ir::Node::tree(Kind::Other, at, "is", inner);
                tested.ty = ty;
                out.push(tested);
            }
            _ => out.push(self.expr(node)),
        }
    }

    /// What `node` has as its `field`, as code.
    pub(super) fn expr_at(&mut self, node: Node<'_>, field: &str) -> Option<ir::Node> {
        let value = node.child_by_field_name(field)?;
        Some(self.expr(value))
    }

    /// An expression.
    pub fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let at = line_of(node);
        let kind = node.kind();
        match kind {
            "identifier" => self.code.identifier(self.text(node), at, false),
            "this" | "super" => ir::Node::named(Kind::Local, at, kind),
            "block" => self.block(node),
            "parenthesized_expression" => {
                let parts = self.all(node);
                ir::Node::ungroup(at, parts)
            }
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "octal_integer_literal"
            | "binary_integer_literal"
            | "decimal_floating_point_literal"
            | "hex_floating_point_literal"
            | "true"
            | "false"
            | "character_literal"
            | "null_literal"
            | "text_block" => ir::Node::named(Kind::Lit, at, self.text(node)),
            "string_literal" => {
                let holes: Vec<Node<'_>> = children(node)
                    .filter(|child| child.kind() == "string_interpolation")
                    .collect();
                let text = text_around(self.source, node, &holes);
                let fields = holes.into_iter().flat_map(children);
                let fields = fields.map(|field| self.expr(field)).collect();
                ir::Node::tree(Kind::Lit, at, &text, fields)
            }
            "field_access" => {
                let name = node
                    .child_by_field_name("field")
                    .map_or("", |field| self.text(field));
                if name == "this" {
                    // `Outer.this` is the instance of a class around.
                    return ir::Node::named(Kind::Local, at, "this");
                }
                match node.child_by_field_name("object") {
                    Some(object) => asking(Kind::Field, at, name, vec![self.expr(object)]),
                    None => asking(Kind::Name, at, name, Vec::new()),
                }
            }
            "method_invocation" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |name| self.text(name));
                let callee = match node.child_by_field_name("object") {
                    Some(object) => {
                        let object = self.expr(object);
                        asking(Kind::Field, at, name, vec![object])
                    }
                    None => self.code.identifier(name, at, true),
                };
                let mut parts = vec![callee];
                parts.extend(
                    node.child_by_field_name("arguments")
                        .map(|arguments| self.all(arguments))
                        .unwrap_or_default(),
                );
                ir::Node::new(Kind::Call, at).with(parts)
            }
            "object_creation_expression" => {
                let mut made = Vec::new();
                if let Some(ty) = node.child_by_field_name("type") {
                    made.push(self.type_node(ty));
                }
                // `outer.new Inner()`: made in what is before it.
                for part in children(node) {
                    if !matches!(
                        part.kind(),
                        "argument_list"
                            | "class_body"
                            | "type_arguments"
                            | "annotation"
                            | "marker_annotation"
                    ) && Some(part) != node.child_by_field_name("type")
                    {
                        made.push(self.expr(part));
                    }
                }
                let mut parts = vec![ir::Node::tree(Kind::Other, at, "new", made)];
                parts.extend(
                    node.child_by_field_name("arguments")
                        .map(|arguments| self.all(arguments))
                        .unwrap_or_default(),
                );
                for part in children(node) {
                    if part.kind() == "class_body" {
                        parts.push(self.anonymous(part));
                    }
                }
                ir::Node::new(Kind::Call, at).with(parts)
            }
            "array_creation_expression" => {
                let mut parts = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "dimensions_expr" => parts.extend(self.all(part)),
                        "array_initializer" => parts.push(self.expr(part)),
                        _ => {}
                    }
                }
                let mut made = ir::Node::tree(Kind::Other, at, "new[]", parts);
                made.ty = node
                    .child_by_field_name("type")
                    .map(|ty| array_of(self.ty(ty), at));
                made
            }
            "array_initializer" => {
                let parts = self.all(node);
                ir::Node::tree(Kind::Other, at, "{}", parts)
            }
            "array_access" => {
                let mut parts = Vec::new();
                for field in ["array", "index"] {
                    parts.extend(node.child_by_field_name(field).map(|part| self.expr(part)));
                }
                ir::Node::new(Kind::Index, at).with(parts)
            }
            "assignment_expression" => {
                let target = self.expr_at(node, "left");
                let value = self.expr_at(node, "right");
                let operator = node.child_by_field_name("operator");
                let operator = operator.map_or("=", |operator| self.text(operator));
                assignment(at, target, operator, value)
            }
            "update_expression" => {
                let operator = if self.text(node).contains("++") {
                    "++"
                } else {
                    "--"
                };
                let mut parts = self.all(node);
                parts.push(ir::Node::named(Kind::Op, at, operator));
                ir::Node::new(Kind::Assign, at).with(parts)
            }
            "binary_expression" => self.binary(node),
            "unary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |operator| self.text(operator));
                let parts = self.expr_at(node, "operand").into_iter().collect();
                ir::Node::tree(Kind::Op, at, operator, parts)
            }
            "ternary_expression" => {
                let mut parts = Vec::new();
                for field in ["condition", "consequence", "alternative"] {
                    parts.extend(node.child_by_field_name(field).map(|part| self.expr(part)));
                }
                ir::Node::new(Kind::Branch, at).with(parts)
            }
            "switch_expression" => self.switch(node),
            "cast_expression" => {
                let parts = self.expr_at(node, "value").into_iter().collect();
                let mut view = ir::Node::tree(Kind::View, at, "as", parts);
                view.ty = self.ty_at(node, "type");
                view
            }
            "instanceof_expression" => {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "left"));
                let ty = self.ty_at(node, "right");
                match node.child_by_field_name("name") {
                    Some(name) => parts.push(self.named(name, at, ty)),
                    None => parts.push(tested(at, ty)),
                }
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.pattern(pattern, &mut parts);
                }
                ir::Node::tree(Kind::Op, at, "instanceof", parts)
            }
            "lambda_expression" => {
                self.code.enter();
                let mut parts = Vec::new();
                if let Some(parameters) = node.child_by_field_name("parameters") {
                    match parameters.kind() {
                        "identifier" | "inferred_parameters" => {
                            let names = match parameters.kind() {
                                "identifier" => vec![parameters],
                                _ => children(parameters).collect(),
                            };
                            for name in names {
                                let name = self.text(name);
                                self.code.declare(name);
                                parts.push(ir::Node::named(Kind::Let, at, name));
                            }
                        }
                        _ => {
                            for param in self.parameters(parameters) {
                                parts.push(self.code.local(&param.name, at, param.ty, None));
                            }
                        }
                    }
                }
                parts.extend(self.expr_at(node, "body"));
                self.code.leave();
                let parts = ir::Node::or_nothing(at, parts);
                ir::Node::new(Kind::Closure, at).with(parts)
            }
            "method_reference" => {
                let parts: Vec<Node<'_>> = children(node).collect();
                let base = parts.first().map(|base| match base.kind() {
                    "identifier" | "scoped_identifier" | "field_access" => self.expr(*base),
                    "type_identifier"
                    | "scoped_type_identifier"
                    | "generic_type"
                    | "array_type" => self.type_node(*base),
                    _ => self.expr(*base),
                });
                match parts
                    .iter()
                    .skip(1)
                    .find(|part| part.kind() == "identifier")
                {
                    Some(name) if base.is_some() => asking(
                        Kind::Field,
                        at,
                        self.text(*name),
                        base.into_iter().collect(),
                    ),
                    _ => ir::Node::tree(Kind::Other, at, "::new", base.into_iter().collect()),
                }
            }
            "class_literal" => {
                let mut literal = ir::Node::named(Kind::Other, at, ".class");
                literal.ty = children(node).next().map(|ty| self.ty(ty));
                literal
            }
            "template_expression" => {
                let parts = self.all(node);
                ir::Node::tree(Kind::Other, at, "template", parts)
            }
            "scoped_identifier" => {
                // A path written where a value is: a chain of fields.
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |name| self.text(name));
                let scope = self.expr_at(node, "scope");
                asking(Kind::Field, at, name, scope.into_iter().collect())
            }
            kind if TYPES.contains(&kind) => {
                let mut parts = Vec::new();
                self.statement(node, &mut parts);
                ir::Node::ungroup(at, parts)
            }
            _ => {
                let parts = self.all(node);
                ir::Node::tree(Kind::Other, at, kind, parts)
            }
        }
    }

    /// Unwind left-nested binary expressions iteratively so deeply chained
    /// `+` / `&&` / `||` expressions stay O(1) in lowering stack depth.
    fn binary(&mut self, mut node: Node<'_>) -> ir::Node {
        let mut chain = Vec::new();
        while node.kind() == "binary_expression" {
            let at = line_of(node);
            let operator = node
                .child_by_field_name("operator")
                .map_or("", |operator| self.text(operator));
            let Some(left) = node.child_by_field_name("left") else {
                let mut parts = Vec::new();
                parts.extend(self.expr_at(node, "right"));
                let mut acc = ir::Node::tree(Kind::Op, at, operator, parts);
                for (at, operator, right) in chain.into_iter().rev() {
                    let mut parts = vec![acc];
                    if let Some(right) = right {
                        parts.push(self.expr(right));
                    }
                    acc = ir::Node::tree(Kind::Op, at, operator, parts);
                }
                return acc;
            };
            chain.push((at, operator, node.child_by_field_name("right")));
            node = left;
        }
        let mut acc = self.expr(node);
        for (at, operator, right) in chain.into_iter().rev() {
            let mut parts = vec![acc];
            if let Some(right) = right {
                parts.push(self.expr(right));
            }
            acc = ir::Node::tree(Kind::Op, at, operator, parts);
        }
        acc
    }

    /// A type written where a value is, as what `new` makes or a method
    /// reference starts from: a name asking for its class.
    fn type_node(&mut self, ty: Node<'_>) -> ir::Node {
        let at = line_of(ty);
        let lowered = self.ty(ty);
        let mut name = asking(Kind::Name, at, &lowered.name, Vec::new());
        if !lowered.args.is_empty() {
            name.ty = Some(lowered);
        }
        name
    }

    /// The type `node` has as its `field`.
    pub(super) fn ty_at(&mut self, node: Node<'_>, field: &str) -> Option<ir::Type> {
        let ty = node.child_by_field_name(field)?;
        Some(self.ty(ty))
    }

    /// A type.
    pub fn ty(&mut self, node: Node<'_>) -> ir::Type {
        let at = line_of(node);
        match node.kind() {
            "type_identifier" => named_type(&self.code.type_name(self.text(node)), at, Vec::new()),
            "scoped_type_identifier" => {
                let name: String = children(node)
                    .filter(|part| !matches!(part.kind(), "annotation" | "marker_annotation"))
                    .map(|part| self.ty(part).name)
                    .collect::<Vec<_>>()
                    .join(".");
                named_type(&name, at, Vec::new())
            }
            "generic_type" => {
                let mut base = None;
                let mut args = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "type_arguments" => {
                            args.extend(children(part).map(|arg| self.ty(arg)));
                        }
                        _ => base = Some(self.ty(part)),
                    }
                }
                let name = base.map_or_else(String::new, |base| base.name);
                named_type(&name, at, args)
            }
            "integral_type" | "floating_point_type" | "boolean_type" | "void_type" => {
                named_type(self.text(node), at, Vec::new())
            }
            "array_type" => {
                let element = node
                    .child_by_field_name("element")
                    .map_or_else(|| ir::Type::new("", at), |element| self.ty(element));
                let depth = node
                    .child_by_field_name("dimensions")
                    .map_or(1, |dimensions| {
                        self.text(dimensions).matches('[').count().max(1)
                    });
                (0..depth).fold(element, |ty, _| array_of(ty, at))
            }
            "wildcard" => {
                let mut wildcard = ir::Type::new("?", at);
                wildcard.args = children(node)
                    .filter(|part| {
                        !matches!(part.kind(), "annotation" | "marker_annotation" | "super")
                    })
                    .map(|bound| self.ty(bound))
                    .collect();
                wildcard
            }
            "annotated_type" => children(node)
                .find(|part| !matches!(part.kind(), "annotation" | "marker_annotation"))
                .map_or_else(|| ir::Type::new("", at), |inner| self.ty(inner)),
            "intersection_type" => {
                let mut both = ir::Type::new("&", at).formed(ir::Form::Intersection);
                both.args = children(node).map(|part| self.ty(part)).collect();
                both
            }
            _ => ir::Type::new(self.text(node), at),
        }
    }
}
