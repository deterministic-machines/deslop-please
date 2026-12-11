use super::{children, declarator_name, declared_type, line, qualified_name, text};
use crate::ir::{self, Kind, Param};
use crate::treesitter::lowered::ask;
use tree_sitter::Node;

pub(super) struct Body<'s> {
    source: &'s str,
    locals: Vec<String>,
}

impl<'s> Body<'s> {
    pub(super) fn new(source: &'s str, params: &[Param]) -> Self {
        Self {
            source,
            locals: params.iter().map(|p| p.name.clone()).collect(),
        }
    }

    fn parts(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .into_iter()
            .map(|n| self.expression(n))
            .collect()
    }

    fn lambda(&mut self, node: Node<'_>) -> ir::Node {
        let start = self.locals.len();
        let mut parts = Vec::new();
        if let Some(captures) = node.child_by_field_name("captures") {
            for capture in children(captures) {
                let (name, value) = match capture.kind() {
                    "identifier" | "this" => (capture, capture),
                    "lambda_capture_initializer" => {
                        let (Some(name), Some(value)) = (
                            capture.child_by_field_name("left"),
                            capture.child_by_field_name("right"),
                        ) else {
                            continue;
                        };
                        (name, value)
                    }
                    _ => continue,
                };
                parts.push(
                    ir::Node::named(Kind::Let, line(name), text(name, self.source))
                        .with(vec![self.expression(value)]),
                );
            }
        }
        // Every capture initializer looks up names outside the lambda.
        if let Some(parameters) = node
            .child_by_field_name("declarator")
            .and_then(|d| d.child_by_field_name("parameters"))
        {
            for param in children(parameters) {
                let declarator = param.child_by_field_name("declarator");
                let Some(name) = declarator.and_then(declarator_name) else {
                    continue;
                };
                let mut binding = ir::Node::named(Kind::Let, line(name), text(name, self.source));
                binding.ty = declared_type(param, declarator, self.source);
                parts.push(binding);
            }
        }
        self.locals
            .extend(parts.iter().map(|p| p.name().to_owned()));
        if let Some(body) = node.child_by_field_name("body") {
            parts.push(self.expression(body));
        }
        self.locals.truncate(start);
        if parts.is_empty() {
            return ir::Node::named(Kind::Other, line(node), node.kind());
        }
        ir::Node::new(Kind::Closure, line(node)).with(parts)
    }

    pub(super) fn expression(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        let other = || ir::Node::named(Kind::Other, at, node.kind());
        match node.kind() {
            "identifier" | "qualified_identifier" | "this" => {
                let name = qualified_name(node, self.source);
                if node.kind() == "this" || self.locals.contains(&name) {
                    ir::Node::named(Kind::Local, at, name)
                } else {
                    let mut value = ir::Node::named(Kind::Name, at, name);
                    value.symbol = ask();
                    value
                }
            }
            "field_expression" => {
                let (Some(base), Some(field)) = (
                    node.child_by_field_name("argument"),
                    node.child_by_field_name("field"),
                ) else {
                    return other();
                };
                if field.kind() != "field_identifier" {
                    return other().with(vec![self.expression(base)]);
                }
                let mut value = self.expression(base);
                if node
                    .child_by_field_name("operator")
                    .is_some_and(|op| text(op, self.source) == "->")
                {
                    value = ir::Node::named(Kind::Deref, at, "->").with(vec![value]);
                }
                let mut member =
                    ir::Node::named(Kind::Field, at, text(field, self.source)).with(vec![value]);
                member.symbol = ask();
                member
            }
            "call_expression" => {
                let Some(function) = node.child_by_field_name("function") else {
                    return other();
                };
                let mut parts = vec![self.expression(function)];
                if let Some(args) = node.child_by_field_name("arguments") {
                    parts.extend(self.parts(args));
                }
                ir::Node::new(Kind::Call, at).with(parts)
            }
            "compound_statement" => {
                let start = self.locals.len();
                let parts = self.parts(node);
                self.locals.truncate(start);
                ir::Node::new(Kind::Block, at).with(parts)
            }
            "expression_statement" | "parenthesized_expression" => {
                ir::Node::ungroup(at, self.parts(node))
            }
            "return_statement" => ir::Node::new(Kind::Return, at).with(
                children(node)
                    .first()
                    .map(|n| self.expression(*n))
                    .into_iter()
                    .collect(),
            ),
            "declaration" => {
                let mut declarations = vec![];
                for d in node.children_by_field_name("declarator", &mut node.walk()) {
                    let Some(id) = declarator_name(d) else {
                        continue;
                    };
                    let name = text(id, self.source).to_owned();
                    self.locals.push(name.clone());
                    let declared = declared_type(node, Some(d), self.source);
                    let init = d.child_by_field_name("value").map(|n| self.expression(n));
                    let mut decl =
                        ir::Node::named(Kind::Let, at, name).with(init.into_iter().collect());
                    decl.ty = declared;
                    declarations.push(decl);
                }
                ir::Node::ungroup(at, declarations)
            }
            "assignment_expression" => {
                let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) else {
                    return other();
                };
                ir::Node::named(
                    Kind::Assign,
                    at,
                    node.child_by_field_name("operator")
                        .map_or("=", |n| text(n, self.source)),
                )
                .with(vec![self.expression(left), self.expression(right)])
            }
            "pointer_expression" => {
                let (Some(op), Some(value)) = (
                    node.child_by_field_name("operator"),
                    node.child_by_field_name("argument"),
                ) else {
                    return other();
                };
                let op = text(op, self.source);
                let kind = if op == "&" {
                    Kind::Address
                } else {
                    Kind::Deref
                };
                ir::Node::named(kind, at, op).with(vec![self.expression(value)])
            }
            "update_expression" => {
                let (Some(target), Some(op)) = (
                    node.child_by_field_name("argument"),
                    node.child_by_field_name("operator"),
                ) else {
                    return other();
                };
                ir::Node::named(Kind::Assign, at, text(op, self.source))
                    .with(vec![self.expression(target)])
            }
            "binary_expression" | "unary_expression" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map_or(node.kind(), |n| text(n, self.source));
                ir::Node::named(Kind::Op, at, operator).with(self.parts(node))
            }
            "number_literal" | "string_literal" | "char_literal" | "raw_string_literal"
            | "true" | "false" | "null" => ir::Node::named(Kind::Lit, at, text(node, self.source)),
            "if_statement"
            | "switch_statement"
            | "conditional_expression"
            | "for_statement"
            | "for_range_loop"
            | "while_statement"
            | "do_statement" => {
                let kind = if matches!(
                    node.kind(),
                    "if_statement" | "switch_statement" | "conditional_expression"
                ) {
                    Kind::Branch
                } else {
                    Kind::Loop
                };
                let start = self.locals.len();
                let parts = self.parts(node);
                self.locals.truncate(start);
                if parts.is_empty() {
                    other()
                } else {
                    ir::Node::new(kind, at).with(parts)
                }
            }
            "lambda_expression" => self.lambda(node),
            "ERROR" => other(),
            kind if kind.starts_with("preproc_") => other(),
            _ => other().with(self.parts(node)),
        }
    }
}
