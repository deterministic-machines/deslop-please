//! Code, as nodes. Go's syntax lowers as `docs/ir.md` says, and as this:
//!
//! - A method's receiver, a parameter and a local are `local`s. Another
//!   identifier is a `name`.
//! - `&x` is a `ref`; `*x` an `other` named `*`; `!x`, `-x`, `^x` and `<-x`
//!   `op`s of one part; `(x)` an `other` named `()`; `x[i:j]` one named
//!   `[:]`; `x.(T)` one named `.()`; a list of values one named `,`.
//! - `T{..}` is a `new` when `T` names a type, each field it gives an `init`
//!   named by its key or its place; a literal of a slice, an array, a map or
//!   a struct written in place is an `other` named `{}`, holding its type and
//!   its elements, each keyed one an `other` named `:`.
//! - `new(T)` is a `call` of `new`, holding the type.
//! - `a, b := x, y` is a `let` for each name; `a, b := f()` an `other` named
//!   `let`: the value, then a `let` for each name. `a, b = x, y` is one
//!   `assign` of two `other`s named `,`; `x += y` an `assign` of `x` and an
//!   `op` named `+=` holding `y`.
//! - `if`, `switch` and `select` are `branch`es, each case an `other` named
//!   `case` or `default`; a statement before one makes a `block` of the two.
//!   A `for` is a `loop`: what it ranges over and what each turn binds, or
//!   its condition, its body and its step.
//! - `go`, `defer`, `x <- v` (named `<-`), a label and a jump are `other`s.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lowered::ask;

use super::{BUILTINS, Lowerer, children, field_children, node};

impl Lowerer<'_> {
    /// `node`, as code.
    pub(super) fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "identifier" => self.identifier(node),
            "int_literal"
            | "float_literal"
            | "imaginary_literal"
            | "rune_literal"
            | "interpreted_string_literal"
            | "raw_string_literal"
            | "nil"
            | "true"
            | "false"
            | "iota" => ir::Node::named(Kind::Lit, line, self.text(node)),
            "selector_expression" => self.selector(node),
            "call_expression" => self.call(node),
            "composite_literal" => self.composite(node),
            "func_literal" => self.closure(node),
            "unary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map(|operator| self.text(operator).to_owned())
                    .unwrap_or_default();
                let operand = self.parts(node, &["operand"]);
                match operator.as_str() {
                    "&" => super::node(Kind::Ref, line, "&", operand),
                    "*" => super::node(Kind::Other, line, "*", operand),
                    _ => super::node(Kind::Op, line, &operator, operand),
                }
            }
            "binary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map(|operator| self.text(operator).to_owned())
                    .unwrap_or_default();
                let parts = self.parts(node, &["left", "right"]);
                super::node(Kind::Op, line, &operator, parts)
            }
            "parenthesized_expression" => {
                let inner = self.all(node);
                super::node(Kind::Other, line, "()", inner)
            }
            "index_expression" => {
                let parts = self.parts(node, &["operand", "index"]);
                if parts.len() == 2 {
                    ir::Node::new(Kind::Index, line).with(parts)
                } else {
                    super::node(Kind::Other, line, "[]", parts)
                }
            }
            "slice_expression" => {
                let parts = self.parts(node, &["operand", "start", "end", "capacity"]);
                super::node(Kind::Other, line, "[:]", parts)
            }
            "type_assertion_expression" => {
                let mut parts = self.parts(node, &["operand"]);
                parts.extend(
                    node.child_by_field_name("type")
                        .map(|ty| self.type_node(ty)),
                );
                super::node(Kind::Other, line, ".()", parts)
            }
            "type_conversion_expression" => {
                let mut parts: Vec<ir::Node> = node
                    .child_by_field_name("type")
                    .map(|ty| self.type_node(ty))
                    .into_iter()
                    .collect();
                parts.extend(self.parts(node, &["operand"]));
                super::node(Kind::Other, line, "as", parts)
            }
            "type_identifier"
            | "qualified_type"
            | "generic_type"
            | "type_instantiation_expression"
            | "pointer_type"
            | "slice_type"
            | "array_type"
            | "implicit_length_array_type"
            | "map_type"
            | "channel_type"
            | "function_type"
            | "struct_type"
            | "interface_type"
            | "parenthesized_type"
            | "negated_type" => self.type_node(node),
            "expression_list" => {
                let items = self.all(node);
                super::node(Kind::Other, line, ",", items)
            }
            "literal_value" => self.literal_value(node, None),
            "variadic_argument" => {
                let inner = self.all(node);
                super::node(Kind::Other, line, "...", inner)
            }
            "block" | "statement_list" => {
                let mut parts = Vec::new();
                for child in children(node) {
                    if child.kind() == "statement_list" {
                        for statement in children(child) {
                            self.statement(statement, &mut parts);
                        }
                    } else {
                        self.statement(child, &mut parts);
                    }
                }
                ir::Node::new(Kind::Block, line).with(parts)
            }
            kind => {
                let mut parts = Vec::new();
                self.statement_of(node, kind, &mut parts);
                match parts.len() {
                    1 => parts
                        .pop()
                        .unwrap_or_else(|| ir::Node::new(Kind::Block, line)),
                    _ => ir::Node::new(Kind::Block, line).with(parts),
                }
            }
        }
    }

    /// The children of `node` under each of `fields`, as code, in order.
    fn parts(&mut self, node: Node<'_>, fields: &[&str]) -> Vec<ir::Node> {
        fields
            .iter()
            .filter_map(|field| node.child_by_field_name(field))
            .map(|child| self.expr(child))
            .collect()
    }

    /// Every named child of `node`, as code.
    fn all(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .into_iter()
            .map(|child| self.expr(child))
            .collect()
    }

    /// An identifier read as a value: a `local` when the code around it
    /// binds it, a `name` otherwise, asking unless it is a builtin.
    fn identifier(&self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let name = self.text(node);
        if self.is_local(node) {
            return ir::Node::named(Kind::Local, line, name);
        }
        let mut found = ir::Node::named(Kind::Name, line, name);
        if !BUILTINS.contains(&name) {
            found.symbol = ask();
        }
        found
    }

    /// Whether the identifier `node` is `_`, the receiver, a parameter or a
    /// local where it is written.
    fn is_local(&self, node: Node<'_>) -> bool {
        let name = self.text(node);
        name == "_"
            || self.receiver.as_deref() == Some(name)
            || self.scopes.is_local(name, node.start_byte())
    }

    /// An identifier that is written to, or names what a literal's key or a
    /// `range` gives, asking for nothing.
    fn bare(&self, node: Node<'_>) -> ir::Node {
        let kind = if self.is_local(node) {
            Kind::Local
        } else {
            Kind::Name
        };
        ir::Node::named(kind, self.line(node), self.text(node))
    }

    /// `x.f`: a `field` of what it is written on, at the line the whole
    /// selector starts.
    fn selector(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let member = node
            .child_by_field_name("field")
            .map(|field| self.text(field).to_owned())
            .unwrap_or_default();
        let value = match node.child_by_field_name("operand") {
            Some(operand) if operand.kind() == "identifier" => {
                let mut value = self.bare(operand);
                if value.kind == Kind::Name && self.namespaces.contains(value.name()) {
                    value.symbol = ask();
                }
                value
            }
            Some(operand) => self.expr(operand),
            None => ir::Node::named(Kind::Other, line, "?"),
        };
        let mut field = super::node(Kind::Field, line, &member, vec![value]);
        field.symbol = ask();
        field
    }

    fn call(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let Some(function) = node.child_by_field_name("function") else {
            return super::node(Kind::Other, line, "call", self.all(node));
        };
        let mut callee = self.expr(function);
        if let Some(arguments) = node.child_by_field_name("type_arguments") {
            let types: Vec<ir::Node> = children(arguments)
                .into_iter()
                .map(|argument| self.type_node(argument))
                .collect();
            callee = if callee.kind == Kind::Name {
                callee.children.extend(types);
                callee
            } else {
                super::node(
                    Kind::Other,
                    line,
                    "[T]",
                    std::iter::once(callee).chain(types).collect(),
                )
            };
        }
        let mut parts = vec![callee];
        if let Some(arguments) = node.child_by_field_name("arguments") {
            parts.extend(self.all(arguments));
        }
        ir::Node::new(Kind::Call, line).with(parts)
    }

    /// `T{..}`: a `new` when `T` names a type, an `other` named `{}` when it
    /// is built.
    fn composite(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let ty = node.child_by_field_name("type");
        let body = node.child_by_field_name("body");
        let named = ty.filter(|ty| match ty.kind() {
            "type_identifier" | "qualified_type" => true,
            "generic_type" => ty
                .child_by_field_name("type")
                .is_some_and(|base| matches!(base.kind(), "type_identifier" | "qualified_type")),
            _ => false,
        });
        let Some(named) = named else {
            let ty = ty.map(|ty| self.type_node(ty));
            return match body {
                Some(body) => self.literal_value(body, ty),
                None => super::node(Kind::Other, line, "{}", ty.into_iter().collect()),
            };
        };
        let ty = self.type_node(named);
        let name = ty.name().to_owned();
        let mut new = super::node(Kind::New, line, &name, ty.children);
        new.symbol = ask();
        let elements = body.map(children).unwrap_or_default();
        for (index, element) in elements.into_iter().enumerate() {
            let at = self.line(element);
            let (key, value) = match element.kind() {
                "keyed_element" => {
                    let key = element
                        .child_by_field_name("key")
                        .map(|key| self.text(key).trim().to_owned())
                        .unwrap_or_default();
                    (key, element.child_by_field_name("value"))
                }
                _ => (index.to_string(), Some(element)),
            };
            let value = value.map_or_else(
                || ir::Node::named(Kind::Other, at, "?"),
                |value| self.element(value),
            );
            new.children
                .push(super::node(Kind::Init, at, &key, vec![value]));
        }
        new
    }

    /// The elements of a literal whose type is built or left to be
    /// inferred, after `ty` when it is written.
    fn literal_value(&mut self, body: Node<'_>, ty: Option<ir::Node>) -> ir::Node {
        let line = self.line(body);
        let mut parts: Vec<ir::Node> = ty.into_iter().collect();
        for element in children(body) {
            if element.kind() == "keyed_element" {
                let at = self.line(element);
                let key = element.child_by_field_name("key").map(|key| {
                    let inner = children(key).into_iter().next();
                    match inner {
                        Some(inner) if inner.kind() == "identifier" => self.bare(inner),
                        _ => self.element(key),
                    }
                });
                let value = element
                    .child_by_field_name("value")
                    .map(|value| self.element(value));
                let pair = key.into_iter().chain(value).collect();
                parts.push(super::node(Kind::Other, at, ":", pair));
            } else {
                parts.push(self.element(element));
            }
        }
        super::node(Kind::Other, line, "{}", parts)
    }

    /// What a `literal_element` holds: code, or a literal of its own.
    fn element(&mut self, node: Node<'_>) -> ir::Node {
        if node.kind() != "literal_element" {
            return self.expr(node);
        }
        match children(node).into_iter().next() {
            Some(inner) => self.expr(inner),
            None => ir::Node::named(Kind::Other, self.line(node), "?"),
        }
    }

    /// A function written in place: a `let` for each parameter, an `other`
    /// named `result` holding what it returns, then its body.
    fn closure(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        if let Some(list) = node.child_by_field_name("parameters") {
            for param in self.parameters(list) {
                let mut binding = ir::Node::named(Kind::Let, line, &param.name);
                binding.ty = param.ty;
                parts.push(binding);
            }
        }
        if let Some(result) = node.child_by_field_name("result") {
            let types = match result.kind() {
                "parameter_list" => children(result)
                    .into_iter()
                    .filter_map(|parameter| parameter.child_by_field_name("type"))
                    .map(|ty| self.type_node(ty))
                    .collect(),
                _ => vec![self.type_node(result)],
            };
            parts.push(super::node(Kind::Other, self.line(result), "result", types));
        }
        match node.child_by_field_name("body") {
            Some(body) => parts.push(self.expr(body)),
            None => parts.push(ir::Node::new(Kind::Block, line)),
        }
        ir::Node::new(Kind::Closure, line).with(parts)
    }

    // ------------------------------------------------------------ statements

    /// `node`, a statement, as what it adds to the block it is in.
    fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let kind = node.kind();
        self.statement_of(node, kind, out);
    }

    fn statement_of(&mut self, node: Node<'_>, kind: &str, out: &mut Vec<ir::Node>) {
        let line = self.line(node);
        match kind {
            "comment" | "empty_statement" => {}
            "expression_statement" => out.extend(self.all(node)),
            "block" | "statement_list" => out.push(self.expr(node)),
            "short_var_declaration" => {
                let found = self.short_var(node);
                out.extend(found);
            }
            "assignment_statement" => out.push(self.assignment(node)),
            "inc_statement" | "dec_statement" => {
                let operator = if kind == "inc_statement" { "++" } else { "--" };
                let operand = self.all(node);
                out.push(node_named(Kind::Op, line, operator, operand));
            }
            "var_declaration" | "const_declaration" => {
                for spec in children(node) {
                    match spec.kind() {
                        "var_spec" | "const_spec" => {
                            let found = self.local_spec(spec);
                            out.extend(found);
                        }
                        "var_spec_list" => {
                            for inner in children(spec) {
                                if inner.kind() == "var_spec" {
                                    let found = self.local_spec(inner);
                                    out.extend(found);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "type_declaration" => {
                let mut parts = Vec::new();
                for spec in children(node) {
                    let name = spec.child_by_field_name("name");
                    for child in children(spec)
                        .into_iter()
                        .filter(|child| Some(*child) != name)
                    {
                        match child.kind() {
                            "type_parameter_list" => {
                                for parameter in children(child) {
                                    if let Some(constraint) = parameter.child_by_field_name("type")
                                    {
                                        parts.push(self.type_node(constraint));
                                    }
                                }
                            }
                            _ => parts.push(self.type_node(child)),
                        }
                    }
                }
                out.push(node_named(Kind::Other, line, "type", parts));
            }
            "return_statement" => {
                let values: Vec<Node<'_>> = children(node)
                    .into_iter()
                    .flat_map(|list| match list.kind() {
                        "expression_list" => children(list),
                        _ => vec![list],
                    })
                    .collect();
                let value = match values.as_slice() {
                    [] => None,
                    [one] => Some(self.expr(*one)),
                    _ => {
                        let all = values.into_iter().map(|value| self.expr(value)).collect();
                        Some(node_named(Kind::Other, line, ",", all))
                    }
                };
                out.push(ir::Node::new(Kind::Return, line).with(value.into_iter().collect()));
            }
            "if_statement" => {
                let initializer = node
                    .child_by_field_name("initializer")
                    .map(|initializer| self.expr(initializer));
                let parts = self.parts(node, &["condition", "consequence", "alternative"]);
                let branch = ir::Node::new(Kind::Branch, line).with(parts);
                out.push(with_initializer(initializer, branch, line));
            }
            "for_statement" => out.push(self.for_statement(node)),
            "expression_switch_statement" | "type_switch_statement" | "select_statement" => {
                let initializer = node
                    .child_by_field_name("initializer")
                    .map(|initializer| self.expr(initializer));
                let mut parts = Vec::new();
                if kind == "type_switch_statement" {
                    let value = node
                        .child_by_field_name("value")
                        .map(|value| self.expr(value));
                    let alias = node
                        .child_by_field_name("alias")
                        .map(children)
                        .unwrap_or_default();
                    match alias.first() {
                        Some(alias) => {
                            let name = self.text(*alias).to_owned();
                            let binding = node_named(
                                Kind::Let,
                                self.line(*alias),
                                &name,
                                value.into_iter().collect(),
                            );
                            parts.push(binding);
                        }
                        None => parts.extend(value),
                    }
                } else {
                    parts.extend(self.parts(node, &["value"]));
                }
                for case in children(node) {
                    match case.kind() {
                        "expression_case" | "type_case" | "communication_case" => {
                            parts.push(self.case(case, "case"));
                        }
                        "default_case" => parts.push(self.case(case, "default")),
                        _ => {}
                    }
                }
                if parts.is_empty() {
                    parts.push(ir::Node::new(Kind::Block, line));
                }
                let branch = ir::Node::new(Kind::Branch, line).with(parts);
                out.push(with_initializer(initializer, branch, line));
            }
            "go_statement" | "defer_statement" => {
                let name = if kind == "go_statement" {
                    "go"
                } else {
                    "defer"
                };
                let inner = self.all(node);
                out.push(node_named(Kind::Other, line, name, inner));
            }
            "send_statement" => {
                let parts = self.parts(node, &["channel", "value"]);
                out.push(node_named(Kind::Other, line, "<-", parts));
            }
            "receive_statement" => out.push(self.receive(node)),
            "labeled_statement" => {
                let mut inner = Vec::new();
                for child in children(node) {
                    if child.kind() != "label_name" {
                        self.statement(child, &mut inner);
                    }
                }
                out.push(node_named(Kind::Other, line, "label", inner));
            }
            "break_statement"
            | "continue_statement"
            | "goto_statement"
            | "fallthrough_statement" => {
                let name = kind.trim_end_matches("_statement");
                out.push(ir::Node::named(Kind::Other, line, name));
            }
            _ => {
                let inner = self.all(node);
                out.push(node_named(Kind::Other, line, kind, inner));
            }
        }
    }

    /// `a, b := ..`: a `let` for each name given its own value, or an
    /// `other` named `let` of the values and a `let` for each name.
    fn short_var(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let line = self.line(node);
        let names = node
            .child_by_field_name("left")
            .map(children)
            .unwrap_or_default();
        let values = node
            .child_by_field_name("right")
            .map(children)
            .unwrap_or_default();
        self.bind(&names, values, None, line)
    }

    /// The `let`s of `names`, given `values` and the type `declared`.
    fn bind(
        &mut self,
        names: &[Node<'_>],
        values: Vec<Node<'_>>,
        declared: Option<ir::Type>,
        line: u32,
    ) -> Vec<ir::Node> {
        let lets = |lowerer: &mut Self, values: Vec<Option<ir::Node>>| -> Vec<ir::Node> {
            names
                .iter()
                .zip(values)
                .enumerate()
                .map(|(at, (name, value))| {
                    let mut binding = node_named(
                        Kind::Let,
                        lowerer.line(*name),
                        lowerer.text(*name),
                        value.into_iter().collect(),
                    );
                    binding.ty = declared.clone().map(|ty| {
                        if at == 0 {
                            ty
                        } else {
                            super::types::unasked(ty)
                        }
                    });
                    binding
                })
                .collect()
        };
        if values.len() == names.len() || values.is_empty() {
            let values: Vec<Option<ir::Node>> = (0..names.len())
                .map(|at| values.get(at).map(|value| self.expr(*value)))
                .collect();
            return lets(self, values);
        }
        let mut parts: Vec<ir::Node> = values.into_iter().map(|value| self.expr(value)).collect();
        parts.extend(lets(self, vec![None; names.len()]));
        vec![node_named(Kind::Other, line, "let", parts)]
    }

    /// `var` or `const` in a body.
    fn local_spec(&mut self, spec: Node<'_>) -> Vec<ir::Node> {
        let line = self.line(spec);
        let declared = spec.child_by_field_name("type").map(|ty| self.ty(ty));
        let values = spec
            .child_by_field_name("value")
            .map(children)
            .unwrap_or_default();
        let names = field_children(spec, "name");
        self.bind(&names, values, declared, line)
    }

    fn assignment(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let operator = node
            .child_by_field_name("operator")
            .map(|operator| self.text(operator).to_owned())
            .unwrap_or_default();
        let side = |lowerer: &mut Self, field: &str| {
            let items = node
                .child_by_field_name(field)
                .map(children)
                .unwrap_or_default();
            match items.as_slice() {
                [one] => lowerer.expr(*one),
                _ => {
                    let all = items.into_iter().map(|item| lowerer.expr(item)).collect();
                    node_named(Kind::Other, line, ",", all)
                }
            }
        };
        let left = side(self, "left");
        let mut right = side(self, "right");
        if operator != "=" {
            right = node_named(Kind::Op, line, &operator, vec![right]);
        }
        ir::Node::new(Kind::Assign, line).with(vec![left, right])
    }

    fn for_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let body = node.child_by_field_name("body").map(|body| self.expr(body));
        let header = children(node)
            .into_iter()
            .find(|child| Some(*child) != node.child_by_field_name("body"));
        let Some(header) = header else {
            return ir::Node::new(Kind::Loop, line).with(body.into_iter().collect());
        };
        match header.kind() {
            "range_clause" => {
                let mut parts = self.parts(header, &["right"]);
                let left = header
                    .child_by_field_name("left")
                    .map(children)
                    .unwrap_or_default();
                let declares = {
                    let mut cursor = header.walk();
                    header
                        .children(&mut cursor)
                        .any(|child| !child.is_named() && self.text(child) == ":=")
                };
                if declares {
                    for name in left {
                        let binding = ir::Node::named(Kind::Let, self.line(name), self.text(name));
                        parts.push(binding);
                    }
                } else if !left.is_empty() {
                    let targets = left
                        .into_iter()
                        .map(|target| match target.kind() {
                            "identifier" => self.bare(target),
                            _ => self.expr(target),
                        })
                        .collect();
                    parts.push(node_named(Kind::Other, line, "=", targets));
                }
                parts.extend(body);
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "for_clause" => {
                let initializer = header
                    .child_by_field_name("initializer")
                    .map(|initializer| self.expr(initializer));
                let mut parts = self.parts(header, &["condition"]);
                parts.extend(body);
                parts.extend(self.parts(header, &["update"]));
                if parts.is_empty() {
                    parts.push(ir::Node::new(Kind::Block, line));
                }
                let found = ir::Node::new(Kind::Loop, line).with(parts);
                with_initializer(initializer, found, line)
            }
            _ => {
                let mut parts = vec![self.expr(header)];
                parts.extend(body);
                ir::Node::new(Kind::Loop, line).with(parts)
            }
        }
    }

    /// A case of a `switch` or a `select`: what it tests, then its body.
    fn case(&mut self, node: Node<'_>, name: &str) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        let mut body = Vec::new();
        for child in children(node) {
            match child.kind() {
                "statement_list" => {
                    for statement in children(child) {
                        self.statement(statement, &mut body);
                    }
                }
                "expression_list" => parts.extend(self.all(child)),
                "receive_statement" => parts.push(self.receive(child)),
                "send_statement" => self.statement(child, &mut parts),
                _ if node.kind() == "type_case" => parts.push(self.type_node(child)),
                _ => parts.push(self.expr(child)),
            }
        }
        parts.push(ir::Node::new(Kind::Block, line).with(body));
        node_named(Kind::Other, line, name, parts)
    }

    /// `v := <-ch`, `v, ok := <-ch`, `v = <-ch` or `<-ch` in a `select`.
    fn receive(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let value = node
            .child_by_field_name("right")
            .map(|value| self.expr(value));
        let left = node
            .child_by_field_name("left")
            .map(children)
            .unwrap_or_default();
        if left.is_empty() {
            return value.unwrap_or_else(|| ir::Node::named(Kind::Other, line, "<-"));
        }
        let declares = {
            let mut cursor = node.walk();
            node.children(&mut cursor)
                .any(|child| !child.is_named() && self.text(child) == ":=")
        };
        if !declares {
            let targets: Vec<ir::Node> = left.into_iter().map(|target| self.expr(target)).collect();
            let target = match targets.len() {
                1 => targets
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| ir::Node::new(Kind::Block, line)),
                _ => node_named(Kind::Other, line, ",", targets),
            };
            let value = value.unwrap_or_else(|| ir::Node::named(Kind::Other, line, "<-"));
            return ir::Node::new(Kind::Assign, line).with(vec![target, value]);
        }
        let lets: Vec<ir::Node> = left
            .into_iter()
            .map(|name| ir::Node::named(Kind::Let, self.line(name), self.text(name)))
            .collect();
        match lets.as_slice() {
            [_] => {
                let mut binding = lets
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| ir::Node::new(Kind::Block, line));
                binding.children = value.into_iter().collect();
                binding
            }
            _ => {
                let parts = value.into_iter().chain(lets).collect();
                node_named(Kind::Other, line, "let", parts)
            }
        }
    }
}

/// `found`, after the statement written before it, when there is one.
fn with_initializer(initializer: Option<ir::Node>, found: ir::Node, line: u32) -> ir::Node {
    match initializer {
        Some(initializer) => ir::Node::new(Kind::Block, line).with(vec![initializer, found]),
        None => found,
    }
}

fn node_named(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    node(kind, line, name, children)
}

impl Lowerer<'_> {
    /// A type written where code goes, as a node: a `name` for what names a
    /// type, an `other` for what Go builds types with.
    pub(super) fn type_node(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "type_identifier" | "qualified_type" => {
                let mut name = ir::Node::named(
                    Kind::Name,
                    line,
                    self.text(node).replace(char::is_whitespace, ""),
                );
                name.symbol = ask();
                name
            }
            "generic_type" | "type_instantiation_expression" => {
                let mut name = match node.child_by_field_name("type") {
                    Some(base) => self.type_node(base),
                    None => ir::Node::named(Kind::Other, line, node.kind()),
                };
                let arguments = match node.kind() {
                    "generic_type" => node
                        .child_by_field_name("type_arguments")
                        .map(children)
                        .unwrap_or_default(),
                    _ => children(node).into_iter().skip(1).collect(),
                };
                let arguments: Vec<ir::Node> = arguments
                    .into_iter()
                    .map(|argument| self.type_node(argument))
                    .collect();
                if name.kind == Kind::Name {
                    name.children.extend(arguments);
                    name
                } else {
                    ir::Node::named(Kind::Other, line, "[T]")
                        .with(std::iter::once(name).chain(arguments).collect())
                }
            }
            "type_elem" | "type_constraint" | "parenthesized_type" => {
                let terms = children(node);
                match terms.as_slice() {
                    [one] => self.type_node(*one),
                    _ => {
                        let parts = terms.into_iter().map(|term| self.type_node(term)).collect();
                        super::node(Kind::Other, line, "|", parts)
                    }
                }
            }
            "array_type" => {
                let length = node.child_by_field_name("length");
                let name = format!("[{}]", length.map(|length| self.text(length)).unwrap_or(""));
                let mut parts: Vec<ir::Node> = node
                    .child_by_field_name("element")
                    .map(|element| self.type_node(element))
                    .into_iter()
                    .collect();
                parts.extend(length.map(|length| self.expr(length)));
                super::node(Kind::Other, line, &name, parts)
            }
            "function_type" => {
                let parts = self.function_type_nodes(node);
                super::node(Kind::Other, line, "fn", parts)
            }
            "struct_type" | "interface_type" => {
                let mut parts = Vec::new();
                let list = match node.kind() {
                    "struct_type" => children(node).into_iter().next().map(children),
                    _ => Some(children(node)),
                };
                for member in list.unwrap_or_default() {
                    match member.kind() {
                        "field_declaration" => {
                            parts.extend(
                                member
                                    .child_by_field_name("type")
                                    .map(|ty| self.type_node(ty)),
                            );
                        }
                        "type_elem" => parts.push(self.type_node(member)),
                        "method_elem" => {
                            let inner = self.function_type_nodes(member);
                            parts.push(super::node(Kind::Other, self.line(member), "fn", inner));
                        }
                        _ => {}
                    }
                }
                let name = if node.kind() == "struct_type" {
                    "struct"
                } else {
                    "interface"
                };
                super::node(Kind::Other, line, name, parts)
            }
            "pointer_type"
            | "negated_type"
            | "slice_type"
            | "implicit_length_array_type"
            | "channel_type"
            | "map_type" => {
                let name = match node.kind() {
                    "pointer_type" => "*".to_owned(),
                    "negated_type" => "~".to_owned(),
                    "slice_type" => "[]".to_owned(),
                    "implicit_length_array_type" => "[...]".to_owned(),
                    "map_type" => "map".to_owned(),
                    _ => self.channel_name(node),
                };
                let parts = children(node)
                    .into_iter()
                    .map(|inner| self.type_node(inner))
                    .collect();
                super::node(Kind::Other, line, &name, parts)
            }
            _ => self.expr(node),
        }
    }

    /// A function type's parameters as one `()`, then its result.
    fn function_type_nodes(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let line = self.line(node);
        let parameters: Vec<ir::Node> = node
            .child_by_field_name("parameters")
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|parameter| parameter.child_by_field_name("type"))
            .map(|ty| self.type_node(ty))
            .collect();
        let mut parts = vec![super::node(Kind::Other, line, "()", parameters)];
        if let Some(result) = node.child_by_field_name("result") {
            if result.kind() == "parameter_list" {
                let results = children(result)
                    .into_iter()
                    .filter_map(|parameter| parameter.child_by_field_name("type"))
                    .map(|ty| self.type_node(ty))
                    .collect();
                parts.push(super::node(Kind::Other, self.line(result), "()", results));
            } else {
                parts.push(self.type_node(result));
            }
        }
        parts
    }
}
