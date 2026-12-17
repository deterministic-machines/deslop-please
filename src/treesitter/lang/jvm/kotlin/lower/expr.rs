//! Kotlin code and types, lowered to the kinds in `docs/ir.md`. A name
//! written alone is a local, a member of the class it is written in, or a
//! name asking what it names; a member always asks. Calling a class makes
//! one, as `new` does in Java.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lang::jvm::lower::{
    asking, children, has_token, line, named_type, tested, tree, unasked,
};

use super::{Lowerer, TYPES};

/// An array of `element`s: what a `vararg` parameter holds.
pub(super) fn array_of(element: ir::Type, line: u32) -> ir::Type {
    named_type("Array", line, vec![element])
}

/// `test` under a `!` when `operator` is written with one: `!is`, `!in`.
fn negated(test: ir::Node, operator: &str) -> ir::Node {
    if operator.starts_with('!') {
        tree(Kind::Op, test.line, "!", vec![test])
    } else {
        test
    }
}

impl Lowerer<'_> {
    /// Each named child of `node`, lowered.
    fn all(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .into_iter()
            .map(|child| self.expr(child))
            .collect()
    }

    /// The operator `node` is written with: its unnamed tokens, `!in` for
    /// `!` and `in`.
    fn operator(&self, node: Node<'_>) -> String {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .filter(|child| !child.is_named())
            .map(|child| self.text(child))
            .collect()
    }

    /// A call's arguments: the value of each, named or not.
    pub fn arguments(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let mut values = Vec::new();
        for argument in children(node) {
            let value = if argument.kind() == "value_argument" {
                children(argument).last().copied()
            } else {
                Some(argument)
            };
            values.extend(value.map(|value| self.expr(value)));
        }
        values
    }

    /// The statements of a body, a `{ ... }` holding them or one alone.
    fn statements<'t>(node: Node<'t>) -> Vec<Node<'t>> {
        children(node)
            .into_iter()
            .flat_map(|child| match child.kind() {
                "statements" => children(child),
                _ => vec![child],
            })
            .collect()
    }

    /// The statements of `node`, in a scope of their own.
    pub(super) fn block(&mut self, node: Node<'_>) -> ir::Node {
        self.code.enter();
        let mut parts = Vec::new();
        for statement in Self::statements(node) {
            self.statement(statement, &mut parts);
        }
        self.code.leave();
        ir::Node::new(Kind::Block, line(node)).with(parts)
    }

    /// The block `node` holds between its braces: a `try`'s, a `catch`'s,
    /// a `finally`'s, an `init`'s or a constructor's.
    pub(super) fn braced(&mut self, node: Node<'_>) -> ir::Node {
        let mut cursor = node.walk();
        let at = node
            .children(&mut cursor)
            .find(|child| !child.is_named() && self.text(*child) == "{")
            .map_or(line(node), line);
        let statements = children(node)
            .into_iter()
            .find(|part| part.kind() == "statements");
        match statements {
            Some(statements) => ir::Node {
                line: at,
                ..self.block(statements)
            },
            None => ir::Node::new(Kind::Block, at),
        }
    }

    /// One arm or body as one node, in a scope of its own.
    fn single(&mut self, node: Node<'_>) -> ir::Node {
        if has_token(node, self.source, "{") || node.kind() == "statements" {
            return self.block(node);
        }
        self.code.enter();
        let mut parts = Vec::new();
        for statement in Self::statements(node) {
            self.statement(statement, &mut parts);
        }
        self.code.leave();
        match <[ir::Node; 1]>::try_from(parts) {
            Ok([only]) => only,
            Err(parts) => ir::Node::new(Kind::Block, line(node)).with(parts),
        }
    }

    /// The local `declaration` declares, `(a, b)` or `x: Int`: a `let` for
    /// each name, with no value.
    fn declared(&mut self, declaration: Node<'_>, out: &mut Vec<ir::Node>) {
        match declaration.kind() {
            "multi_variable_declaration" => {
                for inner in children(declaration) {
                    self.declared(inner, out);
                }
            }
            "variable_declaration" => {
                let parts = children(declaration);
                let Some(name) = parts.iter().find(|part| part.kind() == "simple_identifier")
                else {
                    return;
                };
                let name = self.text(*name);
                let ty = parts
                    .iter()
                    .find(|part| TYPES.contains(&part.kind()))
                    .map(|ty| self.ty(*ty));
                out.push(self.code.local(name, line(declaration), ty, None));
            }
            _ => {}
        }
    }

    /// `val x: T = value`, `val (a, b) = pair`: a `let` of a name bound to
    /// its value, or a `bind` of the value and its names.
    fn local(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        let value = self.property_value(node).map(|value| self.expr(value));
        let parts = children(node);
        if let Some(names) = parts
            .iter()
            .find(|part| part.kind() == "multi_variable_declaration")
        {
            let mut pattern = Vec::new();
            self.declared(*names, &mut pattern);
            return ir::Node::binding(at, pattern, value.into_iter().collect());
        }
        let Some(declaration) = parts
            .iter()
            .find(|part| part.kind() == "variable_declaration")
        else {
            return ir::Node::ungroup(at, value.into_iter().collect());
        };
        let declaration = children(*declaration);
        let name = declaration
            .iter()
            .find(|part| part.kind() == "simple_identifier")
            .map_or("", |name| self.text(*name));
        let ty = declaration
            .iter()
            .find(|part| TYPES.contains(&part.kind()))
            .map(|ty| self.ty(*ty));
        self.code.local(name, at, ty, value)
    }

    /// `(val a, var b) = pair`, `[val a, val b] = list`: a `bind` of the value
    /// and its names. With no `val` or `var` it is the grammar misreading
    /// `data[k] = v` with `data` taken as a modifier, and it is lowered as an
    /// assignment to an index.
    fn destructuring(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        let value = self.property_value(node).map(|value| self.expr(value));
        let Some(names) = children(node)
            .into_iter()
            .find(|part| part.kind() == "multi_variable_declaration")
        else {
            return ir::Node::ungroup(at, value.into_iter().collect());
        };
        let entries = children(names);
        if entries.iter().any(|entry| self.binding(*entry).is_some()) {
            let mut pattern = Vec::new();
            self.declared(names, &mut pattern);
            return ir::Node::binding(at, pattern, value.into_iter().collect());
        }
        let base = children(node)
            .into_iter()
            .find(|part| part.kind() == "modifiers")
            .map(|modifiers| self.code.identifier(self.text(modifiers), at, false));
        let indices = entries
            .iter()
            .filter_map(|entry| self.name(*entry, "simple_identifier"))
            .map(|name| self.code.identifier(name, at, false));
        let index_parts: Vec<ir::Node> = base.into_iter().chain(indices).collect();
        let index = if (1..=4).contains(&index_parts.len()) {
            ir::Node::new(Kind::Index, at).with(index_parts)
        } else {
            tree(Kind::Other, at, "[]", index_parts)
        };
        ir::Node::new(Kind::Assign, at).with([index].into_iter().chain(value).collect())
    }

    /// A statement, added to `out`.
    pub fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let at = line(node);
        let lowered = match node.kind() {
            "property_declaration" => self.local(node),
            "destructuring_declaration" => self.destructuring(node),
            "anonymous_initializer" => self.braced(node),
            "function_declaration" => {
                let name = self.name(node, "simple_identifier").unwrap_or("");
                self.code.declare(name);
                let closure = self.function_literal(node);
                tree(Kind::Let, at, name, vec![closure])
            }
            "class_declaration" | "object_declaration" => {
                let name = self.name(node, "type_identifier").unwrap_or("");
                self.code.declare(name);
                let body: Vec<ir::Node> = children(node)
                    .into_iter()
                    .filter(|part| matches!(part.kind(), "class_body" | "enum_class_body"))
                    .map(|body| self.anonymous(body))
                    .collect();
                tree(Kind::Let, at, name, body)
            }
            "annotated_expression" | "labeled_expression" => {
                for part in children(node) {
                    if !matches!(part.kind(), "annotation" | "label") {
                        self.statement(part, out);
                    }
                }
                return;
            }
            // A label is written before what it labels; an accessor is its
            // property's.
            "type_alias" | "label" | "getter" | "setter" => return,
            "for_statement" => {
                self.code.enter();
                let mut parts = Vec::new();
                let mut names = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "variable_declaration" | "multi_variable_declaration" => {
                            self.declared(part, &mut names);
                        }
                        "annotation" | "label" => {}
                        "control_structure_body" => {
                            parts.append(&mut names);
                            parts.push(self.single(part));
                        }
                        _ => parts.push(self.expr(part)),
                    }
                }
                parts.append(&mut names);
                self.code.leave();
                ir::Node::new(Kind::Loop, at).with(parts)
            }
            // The condition and the body, in the order they are written.
            "while_statement" | "do_while_statement" => {
                let parts = children(node)
                    .into_iter()
                    .map(|part| match part.kind() {
                        "control_structure_body" => self.single(part),
                        _ => self.expr(part),
                    })
                    .collect();
                ir::Node::new(Kind::Loop, at).with(parts)
            }
            _ => self.expr(node),
        };
        out.push(lowered);
    }

    /// A function written in code, or one given as `fun(x: Int) = x`: a
    /// closure of a `let` for each parameter, then its body.
    pub(super) fn function_literal(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        self.code.enter();
        let mut parts = Vec::new();
        for part in children(node) {
            match part.kind() {
                "function_value_parameters" => {
                    for param in self.parameters(part) {
                        let mut bound = ir::Node::named(Kind::Let, at, &param.name);
                        bound.ty = param.ty;
                        parts.push(bound);
                    }
                }
                "function_body" => parts.push(self.function_body(part)),
                _ => {}
            }
        }
        self.code.leave();
        if parts.is_empty() {
            parts.push(ir::Node::new(Kind::Block, at));
        }
        ir::Node::new(Kind::Closure, at).with(parts)
    }

    /// The type `this@label` is: the class around the code named `label`,
    /// or what the extension function named so extends. A lambda's label
    /// gives none.
    fn labeled(&self, label: &str, at: u32) -> Option<ir::Type> {
        if let Some(path) = self.code.class_around(label) {
            return Some(unasked(named_type(path, at, Vec::new())));
        }
        self.extended
            .iter()
            .rev()
            .find(|(name, _)| name == label)
            .map(|(_, extended)| extended.clone())
    }

    /// `{ a, b -> ... }`, or `{ ... }`, which takes `it`.
    fn lambda(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        self.code.enter_lambda();
        let mut parts = Vec::new();
        let parameters = children(node)
            .into_iter()
            .find(|part| part.kind() == "lambda_parameters");
        match parameters {
            Some(parameters) => {
                for parameter in children(parameters) {
                    self.declared(parameter, &mut parts);
                }
            }
            None => {
                self.code.declare("it");
                parts.push(ir::Node::named(Kind::Let, at, "it"));
            }
        }
        let mut body = Vec::new();
        for statement in children(node)
            .into_iter()
            .filter(|part| part.kind() == "statements")
            .flat_map(children)
        {
            self.statement(statement, &mut body);
        }
        self.code.leave_lambda();
        parts.push(ir::Node::new(Kind::Block, at).with(body));
        ir::Node::new(Kind::Closure, at).with(parts)
    }

    /// `base` and what follows it, in order: `.b` and `?.b` a field of what
    /// is before, `[i]` an index into it, `(args)` a call on it.
    fn chain(&mut self, parts: &[Node<'_>], at: u32) -> ir::Node {
        let Some((base, suffixes)) = parts.split_first() else {
            return ir::Node::new(Kind::Other, at);
        };
        let mut value = if base.kind() == "simple_identifier"
            && suffixes
                .first()
                .is_some_and(|suffix| suffix.kind() == "call_suffix")
        {
            self.code.identifier(self.text(*base), at, true)
        } else {
            self.expr(*base)
        };
        for suffix in suffixes {
            value = match suffix.kind() {
                "indexing_suffix" => {
                    let mut parts = vec![value];
                    parts.extend(self.all(*suffix));
                    if (1..=4).contains(&parts.len()) {
                        ir::Node::new(Kind::Index, at).with(parts)
                    } else {
                        tree(Kind::Other, at, "[]", parts)
                    }
                }
                "call_suffix" => {
                    let mut call = vec![value];
                    for part in children(*suffix) {
                        match part.kind() {
                            "value_arguments" => call.extend(self.arguments(part)),
                            "annotated_lambda" => call.push(self.expr(part)),
                            _ => {}
                        }
                    }
                    ir::Node::new(Kind::Call, at).with(call)
                }
                "navigation_suffix" => match children(*suffix).last() {
                    Some(name) if name.kind() == "simple_identifier" => {
                        asking(Kind::Field, at, self.text(*name), vec![value])
                    }
                    // `this::class`, `Array<T>::class`.
                    _ if has_token(*suffix, self.source, "class") => {
                        tree(Kind::Other, at, "::class", vec![value])
                    }
                    _ => tree(Kind::Other, at, "navigation_suffix", vec![value]),
                },
                _ => {
                    let suffix = self.expr(*suffix);
                    ir::Node::ungroup(at, vec![value, suffix])
                }
            };
        }
        value
    }

    /// An expression.
    pub fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        let kind = node.kind();
        match kind {
            "simple_identifier" | "interpolated_identifier" => {
                self.code.identifier(self.text(node), at, false)
            }
            "this_expression" => match children(node).first().map(|label| self.text(*label)) {
                None => ir::Node::named(Kind::Local, at, "this"),
                Some(label) => match self.labeled(label, at) {
                    Some(ty) => {
                        let mut this = ir::Node::named(Kind::Local, at, "this");
                        this.ty = Some(ty);
                        this
                    }
                    // A lambda's label: which receiver it is, binding does
                    // not know, so it is a local no code declares.
                    None => ir::Node::named(Kind::Local, at, format!("this@{label}")),
                },
            },
            "super_expression" => ir::Node::named(Kind::Local, at, "super"),
            "statements" | "control_structure_body" => self.single(node),
            "parenthesized_expression"
            | "annotated_expression"
            | "labeled_expression"
            | "interpolated_expression" => {
                let parts = children(node)
                    .into_iter()
                    .filter(|part| !matches!(part.kind(), "annotation" | "label"))
                    .map(|part| self.expr(part))
                    .collect();
                ir::Node::ungroup(at, parts)
            }
            "integer_literal" | "long_literal" | "hex_literal" | "bin_literal"
            | "unsigned_literal" | "real_literal" | "character_literal" | "boolean_literal"
            | "null_literal" => ir::Node::named(Kind::Lit, at, self.text(node)),
            "string_literal" => {
                let fields: Vec<ir::Node> = children(node)
                    .into_iter()
                    .filter(|part| {
                        matches!(
                            part.kind(),
                            "interpolated_identifier" | "interpolated_expression"
                        )
                    })
                    .map(|field| self.expr(field))
                    .collect();
                if fields.is_empty() {
                    ir::Node::named(Kind::Lit, at, self.text(node))
                } else {
                    tree(Kind::Lit, at, "str", fields)
                }
            }
            "navigation_expression" | "indexing_expression" => self.chain(&children(node), at),
            "call_expression" => {
                let mut parts = Vec::new();
                for (position, part) in children(node).into_iter().enumerate() {
                    match part.kind() {
                        "simple_identifier" if position == 0 => {
                            parts.push(self.code.identifier(self.text(part), at, true));
                        }
                        "call_suffix" => {
                            for suffix in children(part) {
                                match suffix.kind() {
                                    "value_arguments" => parts.extend(self.arguments(suffix)),
                                    "annotated_lambda" => parts.push(self.expr(suffix)),
                                    _ => {}
                                }
                            }
                        }
                        _ => parts.push(self.expr(part)),
                    }
                }
                ir::Node::new(Kind::Call, at).with(parts)
            }
            "assignment" => {
                let mut parts = Vec::new();
                let pieces = children(node);
                let operator = self.operator(node);
                // What it writes to: a name, or one and what follows it.
                parts.extend(
                    pieces
                        .first()
                        .map(|target| self.chain(&children(*target), line(*target))),
                );
                let value = pieces.get(1).map(|value| self.expr(*value));
                if operator == "=" {
                    parts.extend(value);
                } else {
                    parts.push(tree(Kind::Op, at, &operator, value.into_iter().collect()));
                }
                ir::Node::new(Kind::Assign, at).with(parts)
            }
            "prefix_expression" | "postfix_expression" => {
                let operator = self.operator(node);
                let argument: Vec<ir::Node> = children(node)
                    .into_iter()
                    .filter(|part| !matches!(part.kind(), "annotation" | "label"))
                    .map(|part| self.expr(part))
                    .collect();
                match operator.as_str() {
                    "" => ir::Node::ungroup(at, argument),
                    "!!" if argument.len() == 1 => tree(Kind::View, at, "!!", argument),
                    "++" | "--" if argument.len() == 1 => {
                        let operation = ir::Node::named(Kind::Op, at, &operator);
                        ir::Node::new(Kind::Assign, at)
                            .with(argument.into_iter().chain([operation]).collect())
                    }
                    _ => tree(Kind::Op, at, &operator, argument),
                }
            }
            "additive_expression"
            | "multiplicative_expression"
            | "comparison_expression"
            | "equality_expression"
            | "conjunction_expression"
            | "disjunction_expression"
            | "elvis_expression"
            | "range_expression" => self.binary(node),
            // `x in xs`, `x !in xs`, `x is T`, `x !is T`.
            "check_expression" => {
                let operator = self.operator(node);
                let pieces = children(node);
                if operator.ends_with("is") {
                    let mut parts: Vec<ir::Node> = pieces
                        .first()
                        .map(|left| self.expr(*left))
                        .into_iter()
                        .collect();
                    parts.push(tested(at, pieces.get(1).map(|ty| self.ty(*ty))));
                    return negated(tree(Kind::Op, at, "is", parts), &operator);
                }
                let parts = self.all(node);
                tree(Kind::Op, at, &operator, parts)
            }
            // `a to b` calls `to` on `a`.
            "infix_expression" => match children(node).as_slice() {
                [left, name, right] => {
                    let left = self.expr(*left);
                    let callee = asking(Kind::Field, at, self.text(*name), vec![left]);
                    let right = self.expr(*right);
                    ir::Node::new(Kind::Call, at).with(vec![callee, right])
                }
                _ => {
                    let parts = self.all(node);
                    tree(Kind::Other, at, kind, parts)
                }
            },
            "as_expression" => {
                let pieces = children(node);
                let parts: Vec<ir::Node> = pieces
                    .first()
                    .map(|left| self.expr(*left))
                    .into_iter()
                    .collect();
                let name = if has_token(node, self.source, "as?") {
                    "as?"
                } else {
                    "as"
                };
                let mut view = if parts.len() == 1 {
                    tree(Kind::View, at, name, parts)
                } else {
                    tree(Kind::Other, at, name, parts)
                };
                view.ty = pieces.get(1).map(|ty| self.ty(*ty));
                view
            }
            "if_expression" => {
                let mut parts = Vec::new();
                parts.extend(
                    node.child_by_field_name("condition")
                        .map(|condition| self.expr(condition)),
                );
                for arm in ["consequence", "alternative"] {
                    parts.extend(node.child_by_field_name(arm).map(|arm| self.single(arm)));
                }
                ir::Node::new(Kind::Branch, at).with(parts)
            }
            "when_expression" => self.when(node),
            "try_expression" => {
                let mut parts = vec![self.braced(node)];
                for part in children(node) {
                    match part.kind() {
                        "catch_block" => {
                            self.code.enter();
                            let mut inner = Vec::new();
                            let pieces = children(part);
                            if let Some(name) = pieces
                                .iter()
                                .find(|piece| piece.kind() == "simple_identifier")
                            {
                                let name = self.text(*name);
                                let ty = pieces
                                    .iter()
                                    .find(|piece| TYPES.contains(&piece.kind()))
                                    .map(|ty| self.ty(*ty));
                                inner.push(self.code.local(name, line(part), ty, None));
                            }
                            inner.push(self.braced(part));
                            self.code.leave();
                            parts.push(tree(Kind::Other, line(part), "catch", inner));
                        }
                        "finally_block" => {
                            let inner = vec![self.braced(part)];
                            parts.push(tree(Kind::Other, line(part), "finally", inner));
                        }
                        _ => {}
                    }
                }
                tree(Kind::Op, at, "try", parts)
            }
            // `return`, `throw`, `break` and `continue`, labeled or not.
            "jump_expression" => {
                let parts: Vec<ir::Node> = children(node)
                    .into_iter()
                    .filter(|part| part.kind() != "label")
                    .map(|part| self.expr(part))
                    .collect();
                let jump = self.text(node);
                if jump.starts_with("return") {
                    ir::Node::new(Kind::Return, at).with(parts)
                } else if jump.starts_with("throw") {
                    tree(Kind::Op, at, "throw", parts)
                } else if jump.starts_with("break") {
                    ir::Node::named(Kind::Other, at, "break")
                } else {
                    ir::Node::named(Kind::Other, at, "continue")
                }
            }
            "lambda_literal" => self.lambda(node),
            "annotated_lambda" => {
                let parts = children(node)
                    .into_iter()
                    .filter(|part| part.kind() == "lambda_literal")
                    .map(|part| self.lambda(part))
                    .collect();
                ir::Node::ungroup(at, parts)
            }
            "anonymous_function" => self.function_literal(node),
            "object_literal" => {
                let (supertypes, code) = self.heritage(node);
                let mut parts = self.heritage_code(&code);
                parts.extend(
                    children(node)
                        .into_iter()
                        .filter(|part| part.kind() == "class_body")
                        .map(|body| self.anonymous(body)),
                );
                let mut object = tree(Kind::Other, at, "object", parts);
                if !supertypes.is_empty() {
                    let mut written = ir::Type::new("object", at);
                    written.args = supertypes;
                    object.ty = Some(written);
                }
                object
            }
            // `::f`, `A::b`, `A::class`.
            "callable_reference" => {
                let parts = children(node);
                if has_token(node, self.source, "class") {
                    let base = parts.iter().map(|part| self.type_node(*part)).collect();
                    return tree(Kind::Other, at, "::class", base);
                }
                let Some((name, base)) = parts.split_last() else {
                    return ir::Node::new(Kind::Other, at);
                };
                let base: Vec<ir::Node> = base.iter().map(|part| self.type_node(*part)).collect();
                let name = self.text(*name);
                if base.is_empty() {
                    return self.code.identifier(name, at, true);
                }
                if base.len() == 1 {
                    asking(Kind::Field, at, name, base)
                } else {
                    tree(Kind::Other, at, name, base)
                }
            }
            "collection_literal" => {
                let parts = self.all(node);
                tree(Kind::Other, at, "[]", parts)
            }
            "spread_expression" => {
                let parts = self.all(node);
                if parts.len() == 1 {
                    ir::Node::new(Kind::Spread, at).with(parts)
                } else {
                    tree(Kind::Other, at, "*", parts)
                }
            }
            "property_declaration" => self.local(node),
            _ => {
                let parts = self.all(node);
                tree(Kind::Other, at, kind, parts)
            }
        }
    }

    /// Unwind left-nested binary expressions iteratively so deeply chained
    /// `+` / `&&` / `||` expressions stay O(1) in lowering stack depth.
    fn binary(&mut self, mut node: Node<'_>) -> ir::Node {
        const BINARY: [&str; 8] = [
            "additive_expression",
            "multiplicative_expression",
            "comparison_expression",
            "equality_expression",
            "conjunction_expression",
            "disjunction_expression",
            "elvis_expression",
            "range_expression",
        ];
        let mut chain: Vec<(u32, String, Vec<Node<'_>>)> = Vec::new();
        while BINARY.contains(&node.kind()) {
            let at = line(node);
            let operator = self.operator(node);
            let mut items = children(node).into_iter();
            let Some(left) = items.next() else {
                let mut acc = tree(Kind::Op, at, &operator, Vec::new());
                for (at, operator, rest) in chain.into_iter().rev() {
                    let mut parts = vec![acc];
                    parts.extend(rest.into_iter().map(|part| self.expr(part)));
                    acc = tree(Kind::Op, at, &operator, parts);
                }
                return acc;
            };
            chain.push((at, operator, items.collect()));
            node = left;
        }
        let mut acc = self.expr(node);
        for (at, operator, rest) in chain.into_iter().rev() {
            let mut parts = vec![acc];
            parts.extend(rest.into_iter().map(|part| self.expr(part)));
            acc = tree(Kind::Op, at, &operator, parts);
        }
        acc
    }

    /// `when (x) { a, b -> ...; is T -> ...; else -> ... }`: a branch on
    /// what it tests, an `other` named `case` or `default` for each entry.
    fn when(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        self.code.enter();
        let mut parts = Vec::new();
        for part in children(node) {
            match part.kind() {
                "when_subject" => {
                    let mut value = None;
                    let mut pattern = Vec::new();
                    for inner in children(part) {
                        match inner.kind() {
                            "variable_declaration" => self.declared(inner, &mut pattern),
                            "annotation" => {}
                            _ => value = Some(self.expr(inner)),
                        }
                    }
                    parts.push(match <[ir::Node; 1]>::try_from(pattern) {
                        Ok([mut name]) => {
                            name.children.extend(value);
                            name
                        }
                        Err(_) => value.unwrap_or_else(|| ir::Node::new(Kind::Other, at)),
                    });
                }
                "when_entry" => {
                    self.code.enter();
                    let mut inner = Vec::new();
                    let mut tested = false;
                    for piece in children(part) {
                        match piece.kind() {
                            "when_condition" => {
                                tested = true;
                                for condition in children(piece) {
                                    inner.push(self.condition(condition));
                                }
                            }
                            // `is T if x > 0`: the guard after the test.
                            "guard_condition" => inner.extend(self.all(piece)),
                            _ => inner.push(self.single(piece)),
                        }
                    }
                    self.code.leave();
                    let name = if tested { "case" } else { "default" };
                    parts.push(tree(Kind::Other, line(part), name, inner));
                }
                _ => {}
            }
        }
        self.code.leave();
        if parts.is_empty() {
            tree(Kind::Other, at, "when", parts)
        } else {
            ir::Node::new(Kind::Branch, at).with(parts)
        }
    }

    /// What a `when` entry tests: a value, `is T` or `in range`.
    fn condition(&mut self, condition: Node<'_>) -> ir::Node {
        let at = line(condition);
        match condition.kind() {
            "type_test" => {
                let ty = children(condition)
                    .into_iter()
                    .find(|part| TYPES.contains(&part.kind()))
                    .map(|ty| self.ty(ty));
                negated(tested(at, ty), &self.operator(condition))
            }
            "range_test" => {
                let values = self.all(condition);
                negated(tree(Kind::Op, at, "in", values), &self.operator(condition))
            }
            _ => self.expr(condition),
        }
    }

    /// A type written where a value is, as what a reference starts from: a
    /// name asking for its class.
    fn type_node(&mut self, ty: Node<'_>) -> ir::Node {
        let at = line(ty);
        // `aspect::class` may start from a local.
        if ty.kind() == "type_identifier" {
            return self.code.identifier(self.text(ty), at, false);
        }
        if !TYPES.contains(&ty.kind()) {
            return self.expr(ty);
        }
        let lowered = self.ty(ty);
        asking(Kind::Name, at, &lowered.name, Vec::new())
    }

    /// A type.
    pub fn ty(&mut self, node: Node<'_>) -> ir::Type {
        let at = line(node);
        match node.kind() {
            "user_type" => {
                let mut path = Vec::new();
                let mut args = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "type_identifier" => path.push(self.text(part)),
                        "type_arguments" => args.extend(self.type_arguments(part)),
                        _ => {}
                    }
                }
                let name = match path.as_slice() {
                    [one] => self.code.type_name(one),
                    _ => path.join("."),
                };
                named_type(&name, at, args)
            }
            "nullable_type" => {
                let mut optional = ir::Type::new("?", at).formed(ir::Form::Optional);
                optional.args = children(node)
                    .into_iter()
                    .filter(|part| TYPES.contains(&part.kind()))
                    .map(|part| self.ty(part))
                    .collect();
                optional
            }
            "non_nullable_type" | "parenthesized_type" => children(node)
                .into_iter()
                .find(|part| TYPES.contains(&part.kind()))
                .map_or_else(|| ir::Type::new("", at), |inner| self.ty(inner)),
            // `A.(B) -> C`: a function of `B` to `C`, and of `A` as its
            // receiver, a type named `this` before them.
            "function_type" => {
                let mut function = ir::Type::new("fn", at);
                for part in children(node) {
                    match part.kind() {
                        "receiver_type" => function.args.extend(
                            children(part)
                                .into_iter()
                                .find(|inner| TYPES.contains(&inner.kind()))
                                .map(|inner| {
                                    let mut receiver = ir::Type::new("this", at);
                                    receiver.args.push(self.ty(inner));
                                    receiver
                                }),
                        ),
                        "function_type_parameters" => {
                            for parameter in children(part) {
                                let ty = if parameter.kind() == "parameter" {
                                    children(parameter)
                                        .into_iter()
                                        .find(|inner| TYPES.contains(&inner.kind()))
                                } else {
                                    Some(parameter)
                                };
                                function.args.extend(ty.map(|ty| self.ty(ty)));
                            }
                        }
                        kind if TYPES.contains(&kind) => function.args.push(self.ty(part)),
                        _ => {}
                    }
                }
                function
            }
            _ => ir::Type::new(self.text(node), at),
        }
    }

    /// The types `<A, B>` gives, `*` for a projection of any.
    fn type_arguments(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        let at = line(node);
        children(node)
            .into_iter()
            .map(|projection| {
                children(projection)
                    .into_iter()
                    .find(|inner| TYPES.contains(&inner.kind()))
                    .map_or_else(|| ir::Type::new("*", at), |inner| self.ty(inner))
            })
            .collect()
    }

    /// The type a property holds when only its value says: a literal's, what
    /// calling a class makes, or what a collection builder of the standard
    /// library makes. What a call of the workspace returns is binding's to
    /// say.
    pub fn value_type(&mut self, node: Node<'_>) -> Option<ir::Type> {
        let at = line(node);
        let text = self.text(node);
        let long = text.ends_with(['L', 'l']);
        let name = match node.kind() {
            "string_literal" => "String",
            "character_literal" => "Char",
            "boolean_literal" => "Boolean",
            "integer_literal" | "hex_literal" | "bin_literal" if long => "Long",
            "integer_literal" | "hex_literal" | "bin_literal" => "Int",
            "long_literal" => "Long",
            "unsigned_literal" if long => "ULong",
            "unsigned_literal" => "UInt",
            "real_literal" if text.ends_with(['f', 'F']) => "Float",
            "real_literal" => "Double",
            // `-1` is a number as `1` is.
            "prefix_expression" if matches!(self.operator(node).as_str(), "-" | "+") => {
                return children(node)
                    .first()
                    .filter(|operand| operand.kind().ends_with("_literal"))
                    .and_then(|operand| self.value_type(*operand));
            }
            "parenthesized_expression" => return self.value_type(*children(node).first()?),
            "call_expression" => return self.made(node),
            _ => return None,
        };
        Some(named_type(name, at, Vec::new()))
    }

    /// What the call `node` makes, when it calls a class, `Queue(7)`,
    /// `HashMap<String, Item>()`, or a builder, `mutableListOf<Item>()`.
    fn made(&mut self, node: Node<'_>) -> Option<ir::Type> {
        let at = line(node);
        let parts = children(node);
        let callee = self.text(*parts.first()?);
        let path = callee
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            .then_some(callee)?;
        let last = path.rsplit('.').next()?;
        let name = match BUILDERS.iter().find(|(builder, _)| *builder == path) {
            Some((_, made)) => (*made).to_owned(),
            // `TODO()` returns nothing, as a throw does.
            None if last.starts_with(char::is_uppercase) && last != "TODO" => {
                if path.contains('.') {
                    path.to_owned()
                } else {
                    self.code.type_name(path)
                }
            }
            None => return None,
        };
        let args = parts
            .iter()
            .filter(|part| part.kind() == "call_suffix")
            .flat_map(|suffix| children(*suffix))
            .filter(|part| part.kind() == "type_arguments")
            .flat_map(|arguments| self.type_arguments(arguments))
            .collect();
        Some(named_type(&name, at, args))
    }
}

/// The collection builders of Kotlin's standard library, and the type each
/// makes.
const BUILDERS: [(&str, &str); 21] = [
    ("listOf", "List"),
    ("emptyList", "List"),
    ("listOfNotNull", "List"),
    ("mutableListOf", "MutableList"),
    ("arrayListOf", "ArrayList"),
    ("setOf", "Set"),
    ("emptySet", "Set"),
    ("mutableSetOf", "MutableSet"),
    ("hashSetOf", "HashSet"),
    ("linkedSetOf", "LinkedHashSet"),
    ("sortedSetOf", "TreeSet"),
    ("mapOf", "Map"),
    ("emptyMap", "Map"),
    ("mutableMapOf", "MutableMap"),
    ("hashMapOf", "HashMap"),
    ("linkedMapOf", "LinkedHashMap"),
    ("sortedMapOf", "TreeMap"),
    ("arrayOf", "Array"),
    ("emptyArray", "Array"),
    ("sequenceOf", "Sequence"),
    ("emptySequence", "Sequence"),
];
