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
                let op = children(node)
                    .into_iter()
                    .find(|c| c.kind() == "try_operator")
                    .map(|c| self.text(c).trim().to_owned())
                    .unwrap_or_else(|| "try".to_owned());
                let inner = node.child_by_field_name("expr").or_else(|| {
                    children(node)
                        .into_iter()
                        .find(|c| c.kind() != "try_operator")
                });
                match inner {
                    Some(e) => super::node(Kind::Propagate, line, &op, vec![self.expr(e)]),
                    None => ir::Node::named(Kind::Other, line, &op),
                }
            }
            "await_expression" => {
                let inner = node
                    .child_by_field_name("expr")
                    .or_else(|| children(node).into_iter().next());
                match inner {
                    Some(e) => super::node(Kind::Await, line, "await", vec![self.expr(e)]),
                    None => ir::Node::named(Kind::Other, line, "await"),
                }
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
            "as_expression" => self.as_expr(node),
            "check_expression" => self.check_expr(node),
            "ternary_expression" => {
                let parts = self.parts(node, &["condition", "if_true", "if_false"]);
                if parts.is_empty() {
                    ir::Node::named(Kind::Other, line, "?:")
                } else {
                    super::node(Kind::Branch, line, "?:", parts)
                }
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
            "key_path_expression" => self.key_path(node),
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
            "property_declaration" => out.extend(self.local_properties(stmt)),
            "typealias_declaration" => {
                let mut other = ir::Node::named(Kind::Other, self.line(stmt), "typealias");
                other.ty = stmt.child_by_field_name("value").map(|v| self.ty(v));
                out.push(other);
            }
            "function_declaration" => out.push(self.local_function(stmt)),
            "class_declaration" | "protocol_declaration" => out.push(self.local_type(stmt)),
            _ => out.push(self.expr(stmt)),
        }
    }

    fn local_function(&mut self, stmt: Node<'_>) -> ir::Node {
        let line = self.line(stmt);
        let name = stmt
            .child_by_field_name("name")
            .map(|n| self.text(n).to_owned())
            .unwrap_or_else(|| "_".to_owned());
        let mut parts = Vec::new();
        for param in self.parameters(stmt) {
            let mut p = ir::Node::named(Kind::Let, line, param.name);
            p.ty = param.ty;
            if let Some(default) = param.default {
                p.children.push(default);
            }
            parts.push(p);
        }
        let body = stmt
            .child_by_field_name("body")
            .map(|b| self.block(b))
            .unwrap_or_else(|| ir::Node::new(Kind::Block, line));
        parts.push(body);
        let mut closure = ir::Node::new(Kind::Closure, line).with(parts);
        closure.ty = stmt.child_by_field_name("return_type").map(|t| self.ty(t));
        super::node(Kind::Let, line, &name, vec![closure])
    }

    fn local_type(&mut self, stmt: Node<'_>) -> ir::Node {
        let line = self.line(stmt);
        let mut parts = Vec::new();
        for bound in self.inheritance_and_constraints(stmt) {
            let mut n = ir::Node::named(Kind::Name, bound.line, &bound.name);
            if bound.symbol.is_some() {
                n.symbol = ask();
            }
            n.ty = Some(bound);
            parts.push(n);
        }
        if let Some(body) = stmt.child_by_field_name("body") {
            for member in children(body) {
                self.statement(member, &mut parts);
            }
        }
        super::node(Kind::Other, line, stmt.kind(), parts)
    }

    fn as_expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let op = children(node)
            .into_iter()
            .find(|c| c.kind() == "as_operator")
            .map(|c| self.text(c).trim().to_owned())
            .unwrap_or_else(|| "as".to_owned());
        let ty = node
            .child_by_field_name("type")
            .or_else(|| node.child_by_field_name("name"))
            .map(|t| self.ty(t));
        let expr = node.child_by_field_name("expr").map(|e| self.expr(e));
        let mut out = if op == "as"
            && let Some(inner) = expr
        {
            super::node(Kind::View, line, "as", vec![inner])
        } else {
            super::node(Kind::Op, line, &op, expr.into_iter().collect())
        };
        out.ty = ty;
        out
    }

    fn check_expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let parts = self.parts(node, &["target"]);
        let ty = node
            .child_by_field_name("type")
            .or_else(|| node.child_by_field_name("name"))
            .map(|t| self.ty(t));
        let mut out = super::node(Kind::Op, line, "is", parts);
        out.ty = ty;
        out
    }

    fn key_path(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut base: Option<ir::Node> = None;
        for child in children(node) {
            match child.kind() {
                "type_identifier" | "user_type" | "array_type" | "dictionary_type"
                | "optional_type" => {
                    base = Some(self.type_expr(child));
                }
                "type_arguments" => {
                    if let Some(current) = base.as_mut()
                        && let Some(ty) = current.ty.as_mut()
                    {
                        for arg in children(child) {
                            if arg.kind() != "type_modifiers" {
                                ty.args.push(self.ty(arg));
                            }
                        }
                    }
                }
                "simple_identifier" => {
                    let member = self.text(child).to_owned();
                    let target = base
                        .take()
                        .unwrap_or_else(|| ir::Node::named(Kind::Other, line, "\\."));
                    let mut field =
                        super::node(Kind::Field, self.line(child), &member, vec![target]);
                    field.symbol = ask();
                    base = Some(field);
                }
                _ => {}
            }
        }
        match base {
            Some(inner) => super::node(Kind::Other, line, "\\.", vec![inner]),
            None => ir::Node::named(Kind::Other, line, "\\."),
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
            super::node(Kind::Lit, line, "str", interpolations)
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
            return ir::Node::named(Kind::Other, line, "call");
        };
        let suffix = named.find(|c| c.kind() == "call_suffix");
        let is_subscript = suffix.is_some_and(|s| self.is_subscript_suffix(s));
        let callee = self.expr(callee_node);
        let mut parts = vec![callee];
        if let Some(suffix) = suffix {
            self.collect_call_args(suffix, &mut parts);
        }
        if is_subscript {
            if parts.len() <= 4 {
                ir::Node::new(Kind::Index, line).with(parts)
            } else {
                let target = parts.remove(0);
                let indices = ir::Node::new(Kind::Group, line).with(parts);
                ir::Node::new(Kind::Index, line).with(vec![target, indices])
            }
        } else {
            ir::Node::new(Kind::Call, line).with(parts)
        }
    }

    fn constructor(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let callee = match node.child_by_field_name("constructed_type") {
            Some(ty_node) => self.type_expr(ty_node),
            None => ir::Node::named(Kind::Name, line, self.text(node)),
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
        if parts.is_empty() {
            ir::Node::named(Kind::Other, line, self.text(node))
        } else {
            ir::Node::new(Kind::Call, line).with(parts)
        }
    }

    fn assignment(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let op = node
            .child_by_field_name("operator")
            .map(|o| self.text(o).trim().to_owned())
            .unwrap_or_else(|| "=".to_owned());
        let target = node.child_by_field_name("target").map(|t| self.expr(t));
        let result = node.child_by_field_name("result").map(|r| self.expr(r));
        match (target, result) {
            (Some(target), Some(result)) if op == "=" => {
                ir::Node::new(Kind::Assign, line).with(vec![target, result])
            }
            (Some(target), Some(result)) => {
                let value = super::node(Kind::Op, line, &op, vec![result]);
                ir::Node::new(Kind::Assign, line).with(vec![target, value])
            }
            (Some(target), None) => ir::Node::new(Kind::Assign, line).with(vec![target]),
            (None, Some(result)) => super::node(Kind::Other, line, &op, vec![result]),
            (None, None) => ir::Node::named(Kind::Other, line, &op),
        }
    }

    fn postfix(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let op = node
            .child_by_field_name("operation")
            .map(|o| self.text(o).to_owned())
            .unwrap_or_default();
        let parts = self.parts(node, &["target"]);
        if matches!(op.as_str(), "!" | "?") && parts.len() == 1 {
            super::node(Kind::Propagate, line, &op, parts)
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
        if op == "&" && parts.len() == 1 {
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
        if parts.is_empty() {
            ir::Node::named(Kind::Other, line, "if")
        } else {
            super::node(Kind::Branch, line, "if", parts)
        }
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
        if parts.is_empty() {
            ir::Node::named(Kind::Other, line, "guard")
        } else {
            super::node(Kind::Branch, line, "guard", parts)
        }
    }

    fn switch_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = self.parts(node, &["expr"]);
        for child in children(node) {
            if child.kind() == "switch_entry" {
                let mut entry_parts = Vec::new();
                for inner in children(child) {
                    match inner.kind() {
                        "default_keyword" | "modifiers" => {}
                        "switch_pattern" => entry_parts.extend(self.all(inner)),
                        "statements" => entry_parts.push(self.block(inner)),
                        _ => entry_parts.push(self.expr(inner)),
                    }
                }
                parts.push(super::node(
                    Kind::Other,
                    self.line(child),
                    "arm",
                    entry_parts,
                ));
            }
        }
        if parts.is_empty() {
            ir::Node::named(Kind::Other, line, "switch")
        } else {
            super::node(Kind::Branch, line, "switch", parts)
        }
    }

    fn for_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = self.parts(node, &["collection"]);
        let item_ty = children(node)
            .into_iter()
            .find(|c| c.kind() == "type_annotation")
            .map(|t| self.ty(t));
        if let Some(item) = node.child_by_field_name("item") {
            parts.push(self.binding_pattern(item, item_ty, None));
        }
        for child in children(node) {
            match child.kind() {
                "statements" => parts.push(self.block(child)),
                "where_clause" => parts.extend(self.all(child)),
                _ => {}
            }
        }
        if parts.is_empty() {
            ir::Node::named(Kind::Other, line, "for")
        } else {
            super::node(Kind::Loop, line, "for", parts)
        }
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
        if parts.is_empty() {
            ir::Node::named(Kind::Other, line, "while")
        } else {
            super::node(Kind::Loop, line, "while", parts)
        }
    }

    fn do_statement(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        let mut has_catch = false;
        for child in children(node) {
            match child.kind() {
                "statements" => parts.push(self.block(child)),
                "catch_block" => {
                    has_catch = true;
                    let mut catch_parts = Vec::new();
                    if let Some(err) = child.child_by_field_name("error") {
                        catch_parts.push(self.expr(err));
                    }
                    for inner in children(child) {
                        match inner.kind() {
                            "statements" => catch_parts.push(self.block(inner)),
                            "where_clause" => catch_parts.extend(self.all(inner)),
                            _ => {}
                        }
                    }
                    parts.push(super::node(
                        Kind::Other,
                        self.line(child),
                        "catch",
                        catch_parts,
                    ));
                }
                _ => {}
            }
        }
        if has_catch {
            super::node(Kind::Op, line, "do", parts)
        } else {
            ir::Node::new(Kind::Block, line).with(parts)
        }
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
            super::node(Kind::Op, line, "throw", parts)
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
                    let expr = self.expr(value);
                    if let Some(name) = item.child_by_field_name("name")
                        && name.kind() == "simple_identifier"
                    {
                        parts.push(super::node(
                            Kind::Let,
                            self.line(item),
                            self.text(name),
                            vec![expr],
                        ));
                    } else {
                        parts.push(expr);
                    }
                }
            }
        }
        let mut return_ty = None;
        if let Some(sig) = node.child_by_field_name("type") {
            return_ty = sig.child_by_field_name("return_type").map(|t| self.ty(t));
            for child in children(sig) {
                if child.kind() == "lambda_function_type_parameters" {
                    for param in children(child) {
                        if param.kind() == "lambda_parameter" {
                            parts.push(self.lambda_param(param));
                        }
                    }
                }
            }
        }
        let mut body = None;
        for child in children(node) {
            if child.kind() == "statements" {
                body = Some(self.block(child));
            }
        }
        parts.push(body.unwrap_or_else(|| ir::Node::new(Kind::Block, line)));
        let mut closure = ir::Node::new(Kind::Closure, line).with(parts);
        closure.ty = return_ty;
        closure
    }

    fn lambda_param(&mut self, param: Node<'_>) -> ir::Node {
        let line = self.line(param);
        let explicit_ty = param.child_by_field_name("type");
        let name_node = param.child_by_field_name("name");
        let (name, ty) = match (name_node, explicit_ty) {
            (Some(n), Some(t)) => (self.text(n).to_owned(), Some(self.ty(t))),
            (Some(n), None) if n.kind() == "simple_identifier" => (self.text(n).to_owned(), None),
            (Some(n), None) => ("_".to_owned(), Some(self.ty(n))),
            (None, Some(t)) => ("_".to_owned(), Some(self.ty(t))),
            (None, None) => ("_".to_owned(), None),
        };
        let mut let_node = ir::Node::named(Kind::Let, line, name);
        let_node.ty = ty;
        let_node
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
        let mut nodes = self.local_properties(prop);
        match nodes.len() {
            0 => ir::Node::named(Kind::Let, line, "_"),
            1 => nodes.pop().unwrap(),
            _ => ir::Node::new(Kind::Block, line).with(nodes),
        }
    }

    fn local_properties(&mut self, prop: Node<'_>) -> Vec<ir::Node> {
        let mut out = Vec::new();
        for entry in self.property_entries(prop) {
            let ty = entry.type_annotation.map(|t| self.ty(t));
            let val = entry.value.map(|v| self.expr(v));
            out.push(self.binding_pattern(entry.pattern, ty, val));
        }
        out
    }

    fn binding_pattern(
        &mut self,
        pattern: Node<'_>,
        ty: Option<ir::Type>,
        value: Option<ir::Node>,
    ) -> ir::Node {
        let line = self.line(pattern);
        if let Some(bound) = pattern.child_by_field_name("bound_identifier") {
            let mut node = ir::Node::named(Kind::Let, self.line(bound), self.text(bound));
            node.ty = ty;
            if let Some(v) = value {
                node.children.push(v);
            }
            return node;
        }
        if pattern.kind() == "simple_identifier" {
            let mut node = ir::Node::named(Kind::Let, line, self.text(pattern));
            node.ty = ty;
            if let Some(v) = value {
                node.children.push(v);
            }
            return node;
        }
        let names = self.pattern_names(pattern);
        if names.is_empty() {
            let mut node = ir::Node::named(Kind::Let, line, "_");
            node.ty = ty;
            if let Some(v) = value {
                node.children.push(v);
            }
            return node;
        }
        if names.len() == 1 && !self.text(pattern).contains(',') {
            let mut node = ir::Node::named(Kind::Let, line, &names[0]);
            node.ty = ty;
            if let Some(v) = value {
                node.children.push(v);
            }
            return node;
        }
        let bindings: Vec<ir::Node> = names
            .into_iter()
            .map(|name| ir::Node::named(Kind::Let, line, name))
            .collect();
        let group = ir::Node::new(Kind::Group, line).with(bindings);
        let children = match value {
            Some(v) => vec![v, group],
            None => vec![group],
        };
        let mut bind = ir::Node::new(Kind::Bind, line).with(children);
        bind.ty = ty;
        bind
    }
}
