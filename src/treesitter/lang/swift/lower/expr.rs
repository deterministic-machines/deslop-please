//! Swift expressions and statements lowered to the IR node kinds in `docs/ir.md`.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lowered::ask;

use super::{BUILTINS, Lowerer, children};

impl Lowerer<'_> {
    /// Lower a Swift expression or statement node into IR code.
    pub(super) fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "self_expression" => ir::Node::named(Kind::Local, line, "self"),
            "super_expression" => ir::Node::named(Kind::Name, line, "super"),
            "simple_identifier" => self.identifier(node),
            "type_identifier" | "user_type" => self.type_expr(node),
            "integer_literal" | "real_literal" | "hex_literal" | "bin_literal" | "oct_literal"
            | "boolean_literal" | "nil_literal" | "regex_literal" | "special_literal" => {
                ir::Node::named(Kind::Lit, line, self.text(node))
            }
            "line_string_literal" | "multi_line_string_literal" | "raw_string_literal" => {
                self.string_literal(node)
            }
            "navigation_expression" => self.navigation(node),
            "call_expression" => self.call(node),
            "constructor_expression" => self.constructor(node),
            "assignment" => self.assignment(node),
            "directly_assignable_expression" => match children(node).first() {
                Some(inner) => self.expr(*inner),
                None => ir::Node::named(Kind::Name, line, self.text(node)),
            },
            "try_expression" => {
                let inner = node
                    .child_by_field_name("expr")
                    .map(|e| vec![self.expr(e)])
                    .unwrap_or_default();
                ir::Node::new(Kind::Propagate, line).with(inner)
            }
            "await_expression" => {
                let inner = node
                    .child_by_field_name("expr")
                    .map(|e| vec![self.expr(e)])
                    .unwrap_or_else(|| self.all(node));
                ir::Node::new(Kind::Await, line).with(inner)
            }
            "consume_expression" | "unsafe_expression" => node
                .child_by_field_name("expr")
                .map(|e| self.expr(e))
                .unwrap_or_else(|| ir::Node::new(Kind::Other, line)),
            "postfix_expression" => self.postfix(node),
            "prefix_expression" => self.prefix(node),
            "additive_expression"
            | "multiplicative_expression"
            | "comparison_expression"
            | "equality_expression"
            | "conjunction_expression"
            | "disjunction_expression"
            | "bitwise_operation"
            | "infix_expression" => self.binary(node),
            "nil_coalescing_expression" => {
                let parts = self.parts(node, &["value", "if_nil"]);
                super::node(Kind::Op, line, "??", parts)
            }
            "range_expression" => {
                let op = node
                    .child_by_field_name("op")
                    .map(|o| self.text(o).to_owned())
                    .unwrap_or_else(|| "...".to_owned());
                let parts = self.parts(node, &["start", "end"]);
                super::node(Kind::Op, line, &op, parts)
            }
            "open_start_range_expression" => {
                let parts = self.parts(node, &["end"]);
                super::node(Kind::Op, line, "..", parts)
            }
            "open_end_range_expression" => {
                let parts = self.parts(node, &["start"]);
                super::node(Kind::Op, line, "..", parts)
            }
            "as_expression" => {
                let mut parts = self.parts(node, &["expr"]);
                if let Some(ty) = node.child_by_field_name("type") {
                    parts.push(self.type_expr(ty));
                }
                super::node(Kind::Other, line, "as", parts)
            }
            "check_expression" => {
                let mut parts = self.parts(node, &["target"]);
                if let Some(ty) = node.child_by_field_name("type") {
                    parts.push(self.type_expr(ty));
                }
                super::node(Kind::Other, line, "is", parts)
            }
            "ternary_expression" => {
                let parts = self.parts(node, &["condition", "if_true", "if_false"]);
                super::node(Kind::Branch, line, "?:", parts)
            }
            "if_statement" => self.if_statement(node),
            "guard_statement" => self.guard_statement(node),
            "switch_statement" => self.switch_statement(node),
            "for_statement" => self.for_statement(node),
            "while_statement" | "repeat_while_statement" => self.while_statement(node),
            "do_statement" => self.do_statement(node),
            "control_transfer_statement" => self.control_transfer(node),
            "lambda_literal" => self.lambda(node),
            "tuple_expression" => self.tuple_expr(node),
            "array_literal" | "dictionary_literal" => {
                let items = self.all(node);
                if items.is_empty() {
                    ir::Node::named(Kind::Lit, line, self.text(node))
                } else {
                    ir::Node::new(Kind::Group, line).with(items)
                }
            }
            "function_body" | "statements" => self.block(node),
            "property_declaration" => self.local_property(node),
            "macro_invocation" => self.macro_invocation(node),
            "key_path_expression" => super::node(Kind::Other, line, "\\.", Vec::new()),
            "array_type" | "dictionary_type" | "optional_type" | "tuple_type" => {
                self.type_expr(node)
            }
            _ => {
                let items = self.all(node);
                if items.is_empty() {
                    ir::Node::named(Kind::Other, line, node.kind())
                } else if items.len() == 1 {
                    items.into_iter().next().unwrap()
                } else {
                    super::node(Kind::Other, line, node.kind(), items)
                }
            }
        }
    }

    pub(super) fn block(&mut self, block: Node<'_>) -> ir::Node {
        let line = self.line(block);
        let mut parts = Vec::new();
        for child in children(block) {
            match child.kind() {
                "statements" => {
                    for stmt in children(child) {
                        self.statement(stmt, &mut parts);
                    }
                }
                _ => self.statement(child, &mut parts),
            }
        }
        ir::Node::new(Kind::Block, line).with(parts)
    }

    fn statement(&mut self, stmt: Node<'_>, out: &mut Vec<ir::Node>) {
        match stmt.kind() {
            "import_declaration" | "directive" | "shebang_line" => {}
            "class_declaration"
            | "protocol_declaration"
            | "typealias_declaration"
            | "function_declaration" => {
                // Nested local declarations: visit their bodies so references are captured.
                if let Some(body) = stmt.child_by_field_name("body") {
                    out.push(self.expr(body));
                }
            }
            _ => out.push(self.expr(stmt)),
        }
    }

    fn parts(&mut self, node: Node<'_>, fields: &[&str]) -> Vec<ir::Node> {
        fields
            .iter()
            .filter_map(|field| node.child_by_field_name(field))
            .map(|child| self.expr(child))
            .collect()
    }

    fn all(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .into_iter()
            .map(|child| self.expr(child))
            .collect()
    }

    fn identifier(&self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let name = self.text(node);
        if name == "_" || self.scopes.is_local(name, node.start_byte()) {
            return ir::Node::named(Kind::Local, line, name);
        }
        let mut found = ir::Node::named(Kind::Name, line, name);
        if !BUILTINS.contains(&name) {
            found.symbol = ask();
        }
        found
    }

    fn type_expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let ty = self.ty(node);
        let mut found = ir::Node::named(Kind::Name, line, &ty.name);
        if ty.symbol.is_some() {
            found.symbol = ask();
        }
        found.ty = Some(ty);
        found
    }

    fn string_literal(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut interpolations = Vec::new();
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.kind() == "interpolated_expression" || child.kind() == "raw_str_interpolation"
            {
                if let Some(value) = child.child_by_field_name("value") {
                    interpolations.push(self.expr(value));
                } else if let Some(inner) = child.child_by_field_name("interpolation") {
                    interpolations.push(self.expr(inner));
                } else {
                    interpolations.extend(self.all(child));
                }
            }
        }
        if interpolations.is_empty() {
            ir::Node::named(Kind::Lit, line, self.text(node))
        } else {
            super::node(Kind::Other, line, "str", interpolations)
        }
    }

    fn navigation(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let member = node
            .child_by_field_name("suffix")
            .and_then(|s| s.child_by_field_name("suffix"))
            .map(|id| self.text(id).to_owned())
            .unwrap_or_default();
        let Some(target) = node.child_by_field_name("target") else {
            // Leading-dot implicit member syntax (e.g. `.zero`, `.seconds(1)`).
            return ir::Node::named(Kind::Name, line, format!(".{member}"));
        };
        let mut base = self.expr(target);
        if target.kind() == "simple_identifier" && self.namespaces.contains(self.text(target)) {
            base.qualifier = Some(ir::Qualifier::Namespace);
        }
        let mut field = super::node(Kind::Field, line, &member, vec![base]);
        field.symbol = ask();
        field
    }

    fn call(&mut self, call: Node<'_>) -> ir::Node {
        let line = self.line(call);
        let mut named = children(call).into_iter();
        let Some(callee_node) = named.next() else {
            return ir::Node::new(Kind::Call, line);
        };
        let suffix = named.find(|c| c.kind() == "call_suffix");
        let is_subscript = suffix.is_some_and(|s| self.is_subscript_suffix(s));
        let callee = self.expr(callee_node);
        let mut parts = vec![callee];
        if let Some(suffix) = suffix {
            self.collect_call_args(suffix, &mut parts);
        }
        if is_subscript {
            ir::Node::new(Kind::Index, line).with(parts)
        } else {
            ir::Node::new(Kind::Call, line).with(parts)
        }
    }

    fn constructor(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let callee = match node.child_by_field_name("constructed_type") {
            Some(ty_node) => self.type_expr(ty_node),
            None => ir::Node::new(Kind::Name, line),
        };
        let mut parts = vec![callee];
        for child in children(node) {
            if child.kind() == "constructor_suffix" {
                self.collect_call_args(child, &mut parts);
            }
        }
        ir::Node::new(Kind::Call, line).with(parts)
    }

    fn is_subscript_suffix(&self, suffix: Node<'_>) -> bool {
        for child in children(suffix) {
            if child.kind() == "value_arguments" {
                return self.text(child).starts_with('[');
            }
        }
        false
    }

    fn collect_call_args(&mut self, suffix: Node<'_>, out: &mut Vec<ir::Node>) {
        for child in children(suffix) {
            match child.kind() {
                "value_arguments" => {
                    for arg in children(child) {
                        if arg.kind() == "value_argument" {
                            if let Some(value) = arg.child_by_field_name("value") {
                                out.push(self.expr(value));
                            } else {
                                out.extend(self.all(arg));
                            }
                        } else {
                            out.push(self.expr(arg));
                        }
                    }
                }
                "lambda_literal" => out.push(self.lambda(child)),
                _ => {}
            }
        }
    }

    fn macro_invocation(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        for child in children(node) {
            match child.kind() {
                "simple_identifier" => {
                    parts.push(ir::Node::named(
                        Kind::Name,
                        line,
                        format!("#{}", self.text(child)),
                    ));
                }
                "call_suffix" => self.collect_call_args(child, &mut parts),
                _ => {}
            }
        }
        ir::Node::new(Kind::Call, line).with(parts)
    }

    fn assignment(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let op = node
            .child_by_field_name("operator")
            .map(|o| self.text(o).to_owned())
            .unwrap_or_else(|| "=".to_owned());
        let mut parts = Vec::new();
        if let Some(target) = node.child_by_field_name("target") {
            parts.push(self.expr(target));
        }
        if let Some(result) = node.child_by_field_name("result") {
            parts.push(self.expr(result));
        }
        super::node(Kind::Assign, line, &op, parts)
    }

    fn postfix(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let op = node
            .child_by_field_name("operation")
            .map(|o| self.text(o).to_owned())
            .unwrap_or_default();
        let parts = self.parts(node, &["target"]);
        if matches!(op.as_str(), "!" | "?") {
            ir::Node::new(Kind::Propagate, line).with(parts)
        } else {
            super::node(Kind::Op, line, &op, parts)
        }
    }

    fn prefix(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let op = node
            .child_by_field_name("operation")
            .map(|o| self.text(o).to_owned())
            .unwrap_or_default();
        if op == "."
            && let Some(target) = node.child_by_field_name("target")
        {
            return match target.kind() {
                "simple_identifier" => {
                    ir::Node::named(Kind::Name, line, format!(".{}", self.text(target)))
                }
                _ => self.expr(target),
            };
        }
        let parts = self.parts(node, &["target"]);
        if op == "&" {
            super::node(Kind::Address, line, "&", parts)
        } else {
            super::node(Kind::Op, line, &op, parts)
        }
    }

    fn binary(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let op = node
            .child_by_field_name("op")
            .map(|o| self.text(o).to_owned())
            .unwrap_or_default();
        let parts = self.parts(node, &["lhs", "rhs"]);
        super::node(Kind::Op, line, &op, parts)
    }

    fn if_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        for child in children(node) {
            match child.kind() {
                "else" => {}
                "statements" => parts.push(self.block(child)),
                _ => parts.push(self.expr(child)),
            }
        }
        super::node(Kind::Branch, line, "if", parts)
    }

    fn guard_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        for child in children(node) {
            match child.kind() {
                "else" => {}
                "statements" => parts.push(self.block(child)),
                _ => parts.push(self.expr(child)),
            }
        }
        super::node(Kind::Branch, line, "guard", parts)
    }

    fn switch_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = self.parts(node, &["expr"]);
        for child in children(node) {
            if child.kind() == "switch_entry" {
                let mut entry_parts = Vec::new();
                for inner in children(child) {
                    match inner.kind() {
                        "switch_pattern" | "default_keyword" | "modifiers" => {}
                        "statements" => entry_parts.push(self.block(inner)),
                        _ => entry_parts.push(self.expr(inner)),
                    }
                }
                parts.push(ir::Node::new(Kind::Block, self.line(child)).with(entry_parts));
            }
        }
        super::node(Kind::Branch, line, "switch", parts)
    }

    fn for_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = self.parts(node, &["collection"]);
        for child in children(node) {
            match child.kind() {
                "statements" => parts.push(self.block(child)),
                "where_clause" => parts.extend(self.all(child)),
                _ => {}
            }
        }
        super::node(Kind::Loop, line, "for", parts)
    }

    fn while_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        for child in children(node) {
            match child.kind() {
                "statements" => parts.push(self.block(child)),
                _ => parts.push(self.expr(child)),
            }
        }
        super::node(Kind::Loop, line, "while", parts)
    }

    fn do_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        for child in children(node) {
            match child.kind() {
                "statements" => parts.push(self.block(child)),
                "catch_block" => {
                    for inner in children(child) {
                        if inner.kind() == "statements" {
                            parts.push(self.block(inner));
                        }
                    }
                }
                _ => {}
            }
        }
        ir::Node::new(Kind::Block, line).with(parts)
    }

    fn control_transfer(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let text = self.text(node).trim_start();
        if text.starts_with("return") {
            let value = node
                .child_by_field_name("result")
                .map(|r| vec![self.expr(r)])
                .unwrap_or_default();
            ir::Node::new(Kind::Return, line).with(value)
        } else if text.starts_with("throw") {
            let parts = self.all(node);
            super::node(Kind::Other, line, "throw", parts)
        } else {
            let kw = text.split_whitespace().next().unwrap_or("break");
            ir::Node::named(Kind::Other, line, kw)
        }
    }

    fn lambda(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        if let Some(captures) = node.child_by_field_name("captures") {
            for item in children(captures) {
                if let Some(value) = item.child_by_field_name("value") {
                    parts.push(self.expr(value));
                }
            }
        }
        for child in children(node) {
            if child.kind() == "statements" {
                parts.push(self.block(child));
            }
        }
        ir::Node::new(Kind::Closure, line).with(parts)
    }

    fn tuple_expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut values = Vec::new();
        let mut cursor = node.walk();
        for value in node.children_by_field_name("value", &mut cursor) {
            values.push(self.expr(value));
        }
        if values.is_empty() {
            values = self.all(node);
        }
        if values.len() == 1 && !self.text(node).contains(',') {
            ir::Node::ungroup(line, values)
        } else {
            ir::Node::new(Kind::Group, line).with(values)
        }
    }

    fn local_property(&mut self, prop: Node<'_>) -> ir::Node {
        let line = self.line(prop);
        let lhs = prop
            .child_by_field_name("name")
            .and_then(|pat| pat.child_by_field_name("bound_identifier"))
            .map(|id| ir::Node::named(Kind::Local, self.line(id), self.text(id)))
            .unwrap_or_else(|| ir::Node::named(Kind::Local, line, "_"));
        let rhs = prop.child_by_field_name("value").map(|v| self.expr(v));
        match rhs {
            Some(rhs) => super::node(Kind::Assign, line, "=", vec![lhs, rhs]),
            None => lhs,
        }
    }
}
