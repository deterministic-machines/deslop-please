//! Code, as nodes. Python's syntax lowers as `docs/ir.md` says, and as this:
//!
//! - `self`, a parameter and a local are `local`s; another identifier is a
//!   `name`. A name being bound outside a function asks for no symbol, and
//!   neither does one an attribute is read from, unless an import binds it.
//! - `a = b` is an `assign`, holding the annotation as its type when there is
//!   one; `a: T` alone is an `other` named `annotated`, holding it too;
//!   `a += b` an `assign` of `a` and an `op` named `+=` holding `b`;
//!   `(a := b)` an `other` named `:=`.
//! - `if` and `match` are `branch`es, each `elif` an `other` named `elif`,
//!   each `case` one named `case`; `x if c else y` is a `branch` of `c`, `x`
//!   and `y`. `for`, `while` and a comprehension are `loop`s; what a `for`
//!   assigns each turn is an `other` named `=` of its targets, and a
//!   comprehension's condition an `other` named `if`.
//! - `with`, `try`, `raise`, `yield`, `await`, `del`, `assert`, `global` and
//!   the like are `other`s named so; `except` and `finally` are `other`s too,
//!   each holding its block; `x as y` is an `other` named `as`.
//! - A `def` written in code binds its name to a `closure`, through an
//!   `other` named `@` of its decorators when it has some; a `class` written
//!   in code is an `other` named `class`; a `lambda` is a `closure`.
//! - A tuple, a list, a set and a dict are `other`s named `tuple`, `list`,
//!   `set` and `dict`, a dict's entry one named `:`; `x[i]` is an `index`,
//!   `a:b` an `other` named `:`; `*x` and `**x` `other`s named so; `(x)` an
//!   `other` named `()`; a keyword argument an `other` named by its keyword
//!   and `=`; a string with fields to fill an `other` named `str` holding
//!   them.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

/// Where an identifier is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// A value code reads, or calls when `callee`.
    Value { callee: bool },
    /// What an attribute is read from.
    Operand,
    /// A name being bound.
    Target,
}

impl Lowerer<'_> {
    /// A block of statements.
    pub(super) fn block(&mut self, block: Node<'_>) -> ir::Node {
        let mut parts = Vec::new();
        for statement in children(block) {
            self.statement(statement, &mut parts);
        }
        ir::Node::new(Kind::Block, self.line(block)).with(parts)
    }

    /// A statement, added to `out`; nothing for a def or for an assignment
    /// that made a constant or a field.
    pub(super) fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let line = self.line(node);
        let lowered = match node.kind() {
            "expression_statement" => {
                for part in children(node) {
                    if !self.consumed.contains(&part.id()) {
                        out.push(self.value(part));
                    }
                }
                return;
            }
            "decorated_definition" => {
                match node.child_by_field_name("definition") {
                    Some(definition) => self.statement(definition, out),
                    None => out.push(self.other(node)),
                }
                return;
            }
            "function_definition" | "class_definition" => {
                if self.defs.contains_key(&node.id()) {
                    return;
                }
                self.local_def(node)
            }
            "return_statement" => {
                ir::Node::new(Kind::Return, line).with(self.all(node).into_iter().take(1).collect())
            }
            "if_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("condition").map(|c| self.expr(c)));
                parts.extend(
                    node.child_by_field_name("consequence")
                        .map(|b| self.block(b)),
                );
                let mut cursor = node.walk();
                let alternatives: Vec<Node<'_>> = node
                    .children_by_field_name("alternative", &mut cursor)
                    .collect();
                for alternative in alternatives {
                    parts.push(self.clause(alternative));
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "for_statement" => {
                let mut parts = Vec::new();
                parts.extend(
                    node.child_by_field_name("right")
                        .map(|right| self.expr(right)),
                );
                if let Some(left) = node.child_by_field_name("left") {
                    let target = self.target(left);
                    parts.push(node_at(Kind::Other, self.line(left), "=", vec![target]));
                }
                parts.extend(
                    node.child_by_field_name("body")
                        .map(|body| self.block(body)),
                );
                parts.extend(
                    node.child_by_field_name("alternative")
                        .map(|alternative| self.clause(alternative)),
                );
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "while_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("condition").map(|c| self.expr(c)));
                parts.extend(
                    node.child_by_field_name("body")
                        .map(|body| self.block(body)),
                );
                parts.extend(
                    node.child_by_field_name("alternative")
                        .map(|alternative| self.clause(alternative)),
                );
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "match_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("subject").map(|s| self.expr(s)));
                if let Some(body) = node.child_by_field_name("body") {
                    for case in children(body) {
                        let mut inner = Vec::new();
                        for part in children(case) {
                            match part.kind() {
                                "block" => inner.push(self.block(part)),
                                "if_clause" => inner.push(self.other(part)),
                                _ => inner.push(self.expr(part)),
                            }
                        }
                        parts.push(node_at(Kind::Other, self.line(case), "case", inner));
                    }
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "with_statement" | "try_statement" => {
                let name = if node.kind() == "with_statement" {
                    "with"
                } else {
                    "try"
                };
                let mut parts = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "with_clause" => {
                            for item in children(part) {
                                parts.extend(children(item).into_iter().map(|v| self.expr(v)));
                            }
                        }
                        "block" => parts.push(self.block(part)),
                        _ => parts.push(self.clause(part)),
                    }
                }
                node_at(Kind::Other, line, name, parts)
            }
            "delete_statement" => {
                let parts = self.all(node);
                node_at(Kind::Other, line, "del", parts)
            }
            "pass_statement" | "break_statement" | "continue_statement" => {
                let name = node.kind().trim_end_matches("_statement");
                node_at(Kind::Other, line, name, Vec::new())
            }
            "global_statement"
            | "nonlocal_statement"
            | "import_statement"
            | "import_from_statement"
            | "future_import_statement" => {
                let name = node.kind().trim_end_matches("_statement");
                node_at(Kind::Other, line, name, Vec::new())
            }
            "raise_statement" | "assert_statement" | "print_statement" | "exec_statement" => {
                let name = node.kind().trim_end_matches("_statement");
                let parts = self.all(node);
                node_at(Kind::Other, line, name, parts)
            }
            "block" => self.block(node),
            _ => self.value(node),
        };
        out.push(lowered);
    }

    /// An `elif`, an `else`, an `except` or a `finally`.
    fn clause(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "else_clause" => match node.child_by_field_name("body") {
                Some(body) => self.block(body),
                None => ir::Node::new(Kind::Block, line),
            },
            "elif_clause" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("condition").map(|c| self.expr(c)));
                parts.extend(
                    node.child_by_field_name("consequence")
                        .map(|b| self.block(b)),
                );
                node_at(Kind::Other, line, "elif", parts)
            }
            "except_clause" | "except_group_clause" => {
                let alias = node.child_by_field_name("alias").map(|alias| alias.id());
                let mut parts = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "block" => parts.push(self.block(part)),
                        _ if Some(part.id()) == alias => {
                            let target = self.target(part);
                            parts.push(node_at(Kind::Other, self.line(part), "as", vec![target]));
                        }
                        _ => parts.push(self.expr(part)),
                    }
                }
                node_at(Kind::Other, line, "except", parts)
            }
            "finally_clause" => {
                let parts = children(node).into_iter().map(|b| self.block(b)).collect();
                node_at(Kind::Other, line, "finally", parts)
            }
            _ => self.other(node),
        }
    }

    /// A `def` or a `class` written in code: its name bound to what it makes.
    fn local_def(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let name = node
            .child_by_field_name("name")
            .map_or("", |name| self.text(name))
            .to_owned();
        let made = if node.kind() == "function_definition" {
            let mut parts = self.closure_parameters(node);
            parts.extend(
                node.child_by_field_name("body")
                    .map(|body| self.block(body)),
            );
            ir::Node::new(Kind::Closure, line).with(parts)
        } else {
            let mut parts: Vec<ir::Node> = node
                .child_by_field_name("superclasses")
                .map(|arguments| self.arguments(arguments))
                .unwrap_or_default();
            parts.extend(
                node.child_by_field_name("body")
                    .map(|body| self.block(body)),
            );
            node_at(Kind::Other, line, "class", parts)
        };
        let decorators = super::decorators(node);
        let value = if decorators.is_empty() {
            made
        } else {
            let mut parts: Vec<ir::Node> = decorators.into_iter().map(|d| self.expr(d)).collect();
            parts.push(made);
            node_at(Kind::Other, line, "@", parts)
        };
        node_at(Kind::Let, line, &name, vec![value])
    }

    /// A `let` for each parameter of a `def` or a `lambda` written in code,
    /// holding its default; its annotation asks for nothing.
    fn closure_parameters(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let Some(parameters) = node.child_by_field_name("parameters") else {
            return Vec::new();
        };
        let mut lets = Vec::new();
        for parameter in children(parameters) {
            let line = self.line(parameter);
            let (name, ty, default) = match parameter.kind() {
                "identifier" => (Some(parameter), None, None),
                "typed_parameter" => (
                    children(parameter)
                        .into_iter()
                        .find(|child| child.kind() != "type"),
                    parameter.child_by_field_name("type"),
                    None,
                ),
                "default_parameter" | "typed_default_parameter" => (
                    parameter.child_by_field_name("name"),
                    parameter.child_by_field_name("type"),
                    parameter.child_by_field_name("value"),
                ),
                "list_splat_pattern" | "dictionary_splat_pattern" => {
                    (children(parameter).into_iter().next(), None, None)
                }
                _ => continue,
            };
            let Some(name) = name else { continue };
            let name = self.text(name).trim_start_matches('*').to_owned();
            let mut binding = node_at(
                Kind::Let,
                line,
                &name,
                default.map(|value| self.expr(value)).into_iter().collect(),
            );
            binding.ty = ty.map(|ty| super::types::unasked(self.annotation(ty)));
            lets.push(binding);
        }
        lets
    }

    /// A value, or an assignment written where one is.
    pub(super) fn value(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "assignment" => {
                let target = node
                    .child_by_field_name("left")
                    .map(|left| self.target(left));
                let annotation = node
                    .child_by_field_name("type")
                    .map(|ty| self.annotation(ty));
                let value = node
                    .child_by_field_name("right")
                    .map(|right| self.value(right));
                let mut lowered = match (target, value) {
                    (Some(target), Some(value)) => {
                        ir::Node::new(Kind::Assign, line).with(vec![target, value])
                    }
                    (target, value) => node_at(
                        Kind::Other,
                        line,
                        "annotated",
                        target.into_iter().chain(value).collect(),
                    ),
                };
                lowered.ty = annotation;
                lowered
            }
            "augmented_assignment" => {
                let target = node
                    .child_by_field_name("left")
                    .map(|left| self.target(left));
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("=", |operator| self.text(operator))
                    .to_owned();
                let value: Vec<ir::Node> = node
                    .child_by_field_name("right")
                    .map(|right| self.value(right))
                    .into_iter()
                    .collect();
                let op = node_at(Kind::Op, line, &operator, value);
                match target {
                    Some(target) => ir::Node::new(Kind::Assign, line).with(vec![target, op]),
                    None => op,
                }
            }
            _ => self.expr(node),
        }
    }

    /// What a binding assigns to: a name, an attribute, an element, or each
    /// part of a pattern.
    fn target(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let parts = |lowerer: &mut Self| -> Vec<ir::Node> {
            children(node)
                .into_iter()
                .map(|part| lowerer.target(part))
                .collect()
        };
        match node.kind() {
            "identifier" => self.identifier(node, Role::Target),
            "pattern_list" | "expression_list" => {
                let parts = parts(self);
                node_at(Kind::Other, line, ",", parts)
            }
            "tuple_pattern" | "tuple" => {
                let parts = parts(self);
                node_at(Kind::Other, line, "tuple", parts)
            }
            "list_pattern" | "list" => {
                let parts = parts(self);
                node_at(Kind::Other, line, "list", parts)
            }
            "list_splat_pattern" | "list_splat" => {
                let parts = parts(self);
                node_at(Kind::Other, line, "*", parts)
            }
            "parenthesized_expression" => {
                let parts = parts(self);
                node_at(Kind::Other, line, "()", parts)
            }
            "as_pattern_target" => match children(node).as_slice() {
                [one] => self.target(*one),
                _ => {
                    let parts = parts(self);
                    node_at(Kind::Other, line, ",", parts)
                }
            },
            _ => self.expr(node),
        }
    }

    fn identifier(&mut self, node: Node<'_>, role: Role) -> ir::Node {
        let line = self.line(node);
        let name = self.text(node);
        if self.scopes.is_local(node) {
            return ir::Node::named(Kind::Local, line, name);
        }
        let mut lowered = ir::Node::named(Kind::Name, line, name);
        let asks = match role {
            Role::Target => false,
            Role::Operand => self.imported.contains(name),
            Role::Value { callee } => callee || !matches!(name, "self" | "cls" | "_"),
        };
        if asks {
            lowered.symbol = ask();
        }
        lowered
    }

    /// Each named child of `node`, as code.
    fn all(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .into_iter()
            .map(|child| self.value(child))
            .collect()
    }

    /// What Python writes and the IR has no kind for: an `other` named by
    /// its syntax, holding its parts.
    fn other(&mut self, node: Node<'_>) -> ir::Node {
        let parts = self.all(node);
        node_at(Kind::Other, self.line(node), node.kind(), parts)
    }

    /// The arguments of a call, or of a `class`'s superclasses.
    fn arguments(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        if node.kind() != "argument_list" {
            return vec![self.expr(node)];
        }
        let mut parts = Vec::new();
        for argument in children(node) {
            parts.push(self.expr(argument));
        }
        parts
    }

    pub(super) fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "identifier" => self.identifier(node, Role::Value { callee: false }),
            "attribute" => {
                let object = node.child_by_field_name("object");
                let value = match object {
                    Some(object) if object.kind() == "identifier" => {
                        self.identifier(object, Role::Operand)
                    }
                    Some(object) => self.expr(object),
                    None => ir::Node::new(Kind::Other, line),
                };
                let name = node
                    .child_by_field_name("attribute")
                    .map_or("", |attribute| self.text(attribute));
                let mut field = node_at(Kind::Field, line, name, vec![value]);
                field.symbol = ask();
                field
            }
            "call" => {
                let callee = match node.child_by_field_name("function") {
                    Some(function) if function.kind() == "identifier" => {
                        self.identifier(function, Role::Value { callee: true })
                    }
                    Some(function) => self.expr(function),
                    None => ir::Node::new(Kind::Other, line),
                };
                let mut parts = vec![callee];
                if let Some(arguments) = node.child_by_field_name("arguments") {
                    parts.extend(self.arguments(arguments));
                }
                ir::Node::new(Kind::Call, line).with(parts)
            }
            "subscript" => {
                let value = node.child_by_field_name("value").map_or_else(
                    || ir::Node::new(Kind::Other, line),
                    |value| self.expr(value),
                );
                let mut cursor = node.walk();
                let subscripts: Vec<Node<'_>> = node
                    .children_by_field_name("subscript", &mut cursor)
                    .filter(|part| part.kind() != "comment")
                    .collect();
                let mut indices: Vec<ir::Node> =
                    subscripts.into_iter().map(|part| self.expr(part)).collect();
                let index = match indices.len() {
                    1 => indices.remove(0),
                    _ => node_at(Kind::Other, line, ",", indices),
                };
                ir::Node::new(Kind::Index, line).with(vec![value, index])
            }
            "slice" => {
                let parts = self.all(node);
                node_at(Kind::Other, line, ":", parts)
            }
            "binary_operator" | "boolean_operator" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |operator| self.text(operator))
                    .to_owned();
                let parts = self.all(node);
                node_at(Kind::Op, line, &operator, parts)
            }
            "comparison_operator" => {
                let mut cursor = node.walk();
                let operator: Vec<&str> = node
                    .children_by_field_name("operators", &mut cursor)
                    .map(|operator| self.text(operator))
                    .collect();
                let operator = operator.first().copied().unwrap_or("").to_owned();
                let parts = self.all(node);
                node_at(Kind::Op, line, &operator, parts)
            }
            "not_operator" => {
                let parts = self.all(node);
                node_at(Kind::Op, line, "not", parts)
            }
            "unary_operator" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |operator| self.text(operator))
                    .to_owned();
                let parts = self.all(node);
                node_at(Kind::Op, line, &operator, parts)
            }
            "conditional_expression" => {
                let mut parts = self.all(node);
                if parts.len() == 3 {
                    parts.swap(0, 1);
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "lambda" => {
                let mut parts = self.closure_parameters(node);
                parts.extend(node.child_by_field_name("body").map(|body| self.expr(body)));
                ir::Node::new(Kind::Closure, line).with(parts)
            }
            "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression" => {
                let mut parts = Vec::new();
                let body = node.child_by_field_name("body");
                for part in children(node) {
                    if Some(part.id()) == body.map(|body| body.id()) {
                        continue;
                    }
                    match part.kind() {
                        "for_in_clause" => {
                            parts.extend(part.child_by_field_name("right").map(|r| self.expr(r)));
                            if let Some(left) = part.child_by_field_name("left") {
                                let target = self.target(left);
                                parts.push(node_at(
                                    Kind::Other,
                                    self.line(left),
                                    "=",
                                    vec![target],
                                ));
                            }
                        }
                        "if_clause" => {
                            let condition = self.all(part);
                            parts.push(node_at(Kind::Other, self.line(part), "if", condition));
                        }
                        _ => parts.push(self.expr(part)),
                    }
                }
                parts.extend(body.map(|body| self.expr(body)));
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "pair" => {
                let parts = self.all(node);
                node_at(Kind::Other, line, ":", parts)
            }
            "list" | "tuple" | "set" | "dictionary" => {
                let name = match node.kind() {
                    "dictionary" => "dict",
                    kind => kind,
                };
                let parts = self.all(node);
                node_at(Kind::Other, line, name, parts)
            }
            "expression_list" | "pattern_list" => {
                let parts = self.all(node);
                node_at(Kind::Other, line, ",", parts)
            }
            "parenthesized_expression" => {
                let parts = self.all(node);
                node_at(Kind::Other, line, "()", parts)
            }
            "list_splat" | "parenthesized_list_splat" => {
                let parts = self.all(node);
                node_at(Kind::Other, line, "*", parts)
            }
            "dictionary_splat" => {
                let parts = self.all(node);
                node_at(Kind::Other, line, "**", parts)
            }
            "named_expression" => {
                let mut parts = Vec::new();
                parts.extend(
                    node.child_by_field_name("name")
                        .map(|name| self.target(name)),
                );
                parts.extend(
                    node.child_by_field_name("value")
                        .map(|value| self.expr(value)),
                );
                node_at(Kind::Other, line, ":=", parts)
            }
            "as_pattern" => {
                let alias = node.child_by_field_name("alias").map(|alias| alias.id());
                let mut parts = Vec::new();
                for part in children(node) {
                    if Some(part.id()) == alias {
                        parts.push(self.target(part));
                    } else {
                        parts.push(self.expr(part));
                    }
                }
                node_at(Kind::Other, line, "as", parts)
            }
            "await" | "yield" => {
                let parts = self.all(node);
                node_at(Kind::Other, line, node.kind(), parts)
            }
            "string" => {
                let fields: Vec<Node<'_>> = children(node)
                    .into_iter()
                    .filter(|part| part.kind() == "interpolation")
                    .collect();
                if fields.is_empty() {
                    return ir::Node::named(Kind::Lit, line, self.text(node));
                }
                let parts = fields
                    .into_iter()
                    .filter_map(|field| field.child_by_field_name("expression"))
                    .map(|expression| self.value(expression))
                    .collect();
                node_at(Kind::Other, line, "str", parts)
            }
            "concatenated_string" => {
                let parts: Vec<ir::Node> = children(node)
                    .into_iter()
                    .map(|part| self.expr(part))
                    .collect();
                if parts.iter().all(|part| part.kind == Kind::Lit) {
                    return ir::Node::named(Kind::Lit, line, self.text(node));
                }
                node_at(Kind::Other, line, "str", parts)
            }
            // A dotted path in a pattern or a `print >>` names a value as
            // written, which Python's reading never looked up.
            "dotted_name" => ir::Node::named(Kind::Name, line, self.dotted(node)),
            "integer" | "float" | "true" | "false" | "none" | "ellipsis" => {
                ir::Node::named(Kind::Lit, line, self.text(node))
            }
            "assignment" | "augmented_assignment" => self.value(node),
            "keyword_argument" => self.keyword(node),
            "function_definition" | "class_definition" => self.local_def(node),
            _ => self.other(node),
        }
    }

    /// `name=value`, as an argument.
    fn keyword(&mut self, node: Node<'_>) -> ir::Node {
        let name = node
            .child_by_field_name("name")
            .map_or("", |name| self.text(name));
        let name = format!("{name}=");
        let value = node
            .child_by_field_name("value")
            .map(|value| self.expr(value))
            .into_iter()
            .collect();
        node_at(Kind::Other, self.line(node), &name, value)
    }
}

fn node_at(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    ir::Node::named(kind, line, name).with(children)
}

/// Each use of a field of `self` that a method makes outside the functions
/// written in it, with whether it overwrites the field with a parameter
/// and whether it returns it: what a method that only hands a field out is
/// made of. Calls, other writes, indexing and longer chains say nothing.
pub(super) fn self_fields(
    body: &ir::Node,
    params: &[&str],
    found: &mut impl FnMut(&str, bool, bool),
) {
    fn walk<'n>(
        node: &'n ir::Node,
        above: &mut Vec<&'n ir::Node>,
        params: &[&str],
        found: &mut impl FnMut(&str, bool, bool),
    ) {
        if node.kind == Kind::Field
            && node.children.first().is_some_and(|value| {
                matches!(value.kind, Kind::Local | Kind::Name) && value.name() == "self"
            })
            && !above
                .last()
                .is_some_and(|parent| parent.kind == Kind::Field && first_of(parent, node))
        {
            let callee = above
                .last()
                .is_some_and(|parent| parent.kind == Kind::Call && first_of(parent, node));
            if !callee {
                if write_position(node, above) {
                    if assigned_param(node, above, params) {
                        found(node.name(), true, false);
                    }
                } else if !above
                    .last()
                    .is_some_and(|parent| parent.kind == Kind::Index && first_of(parent, node))
                {
                    found(node.name(), false, return_position(above));
                }
            }
        }
        if node.kind == Kind::Closure {
            return;
        }
        above.push(node);
        for child in &node.children {
            walk(child, above, params, found);
        }
        above.pop();
    }
    walk(body, &mut Vec::new(), params, found);
}

fn first_of(parent: &ir::Node, node: &ir::Node) -> bool {
    parent
        .children
        .first()
        .is_some_and(|first| std::ptr::eq(first, node))
}

fn is_other(node: &ir::Node, names: &[&str]) -> bool {
    node.kind == Kind::Other && names.contains(&node.name())
}

/// `x = ..`, `x[i] = ..`, `del x`, `x += ..`, `for x in ..`, through
/// parentheses and lists of targets.
fn write_position(node: &ir::Node, above: &[&ir::Node]) -> bool {
    let mut current = node;
    for (at, parent) in above.iter().enumerate().rev() {
        if is_other(parent, &["()", ",", "list", "tuple"]) {
        } else if parent.kind == Kind::Index {
            if !first_of(parent, current) {
                return false;
            }
        } else if parent.kind == Kind::Assign || is_other(parent, &[":=", "annotated"]) {
            return first_of(parent, current);
        } else if is_other(parent, &["="]) {
            return at > 0 && above[at - 1].kind == Kind::Loop;
        } else {
            return is_other(parent, &["del"]);
        }
        current = parent;
    }
    false
}

/// `return x`, through parentheses.
fn return_position(above: &[&ir::Node]) -> bool {
    for parent in above.iter().rev() {
        match parent.kind {
            Kind::Return => return true,
            Kind::Other if parent.name() == "()" => {}
            _ => return false,
        }
    }
    false
}

/// `self.x = p`, with `p` a parameter, through parentheses and an index.
fn assigned_param(node: &ir::Node, above: &[&ir::Node], params: &[&str]) -> bool {
    let mut current = node;
    for parent in above.iter().rev() {
        if is_other(parent, &["()"]) {
        } else if parent.kind == Kind::Index {
            if !first_of(parent, current) {
                return false;
            }
        } else if parent.kind == Kind::Assign {
            return first_of(parent, current)
                && parent.children.get(1).is_some_and(|value| {
                    matches!(value.kind, Kind::Local | Kind::Name) && params.contains(&value.name())
                });
        } else {
            return false;
        }
        current = parent;
    }
    false
}
