//! Annotations, as types. A name or a dotted path is a type of that name,
//! `X[A, B]` is `X` applied to `A` and `B`, `A | B` is a type named `|` of
//! its members, and a string that holds a path is that path, as a forward
//! reference. Anything else is a type named by its text, applied to
//! nothing. Every part of an annotation is at the line it starts on.

use tree_sitter::Node;

use crate::ir;
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

/// `ty` asking for no symbol anywhere in it.
pub(super) fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}

impl Lowerer<'_> {
    /// The annotation `node` as a type, each name in it asking for a symbol.
    pub(super) fn annotation(&self, node: Node<'_>) -> ir::Type {
        self.ty(node, self.line(node))
    }

    fn ty(&self, node: Node<'_>, line: u32) -> ir::Type {
        let named = |name: &str, args: Vec<ir::Type>| ir::Type {
            name: name.to_owned(),
            symbol: None,
            args,
            line,
        };
        let path = |name: String| ir::Type {
            name,
            symbol: ask(),
            args: Vec::new(),
            line,
        };
        let all = |node: Node<'_>| -> Vec<ir::Type> {
            children(node)
                .into_iter()
                .map(|child| self.ty(child, line))
                .collect()
        };
        match node.kind() {
            "identifier" => path(self.text(node).to_owned()),
            "attribute" | "member_type" => path(self.dotted(node)),
            "subscript" => {
                let mut ty = match node.child_by_field_name("value") {
                    Some(value) => self.ty(value, line),
                    None => named(self.text(node), Vec::new()),
                };
                let mut cursor = node.walk();
                ty.args = node
                    .children_by_field_name("subscript", &mut cursor)
                    .filter(|argument| argument.kind() != "comment")
                    .map(|argument| self.ty(argument, line))
                    .collect();
                ty
            }
            "generic_type" => {
                let parts = children(node);
                let Some((base, rest)) = parts.split_first() else {
                    return named(self.text(node), Vec::new());
                };
                let mut ty = self.ty(*base, line);
                ty.args = rest
                    .iter()
                    .filter(|part| part.kind() == "type_parameter")
                    .flat_map(|part| children(*part))
                    .map(|argument| self.ty(argument, line))
                    .collect();
                ty
            }
            "union_type" => named("|", all(node)),
            "binary_operator" => {
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |operator| self.text(operator));
                named(operator, all(node))
            }
            "type" | "parenthesized_expression" | "constrained_type" | "splat_type" => {
                match children(node).as_slice() {
                    [one] => self.ty(*one, line),
                    _ => named(self.text(node), all(node)),
                }
            }
            "type_parameter" | "block" | "expression_list" => named(",", all(node)),
            "string" => match self.forward_reference(node) {
                Some(name) => path(name),
                None => named(self.text(node), Vec::new()),
            },
            _ => named(self.text(node), Vec::new()),
        }
    }

    /// `a.b.c`, with what is written between the parts left out.
    pub(super) fn dotted(&self, node: Node<'_>) -> String {
        self.text(node)
            .split('.')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>()
            .join(".")
    }

    /// The path a string written as a type holds: `"Queue"`, `'app.Queue'`.
    fn forward_reference(&self, node: Node<'_>) -> Option<String> {
        let name: String = children(node)
            .into_iter()
            .filter(|child| child.kind() == "string_content")
            .map(|child| self.text(child))
            .collect();
        let name = name.trim();
        let plain = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '.' || c == '_');
        plain.then(|| name.to_owned())
    }

    /// The type a field holds when only its first value says: a literal's,
    /// or what a call of a class or a collection makes.
    pub(super) fn value_type(&self, value: Node<'_>) -> Option<ir::Type> {
        let line = self.line(value);
        let simple = |name: &str| {
            Some(ir::Type {
                name: name.to_owned(),
                symbol: None,
                args: Vec::new(),
                line,
            })
        };
        match value.kind() {
            "list" | "list_comprehension" => simple("list"),
            "dictionary" | "dictionary_comprehension" => simple("dict"),
            "set" | "set_comprehension" => simple("set"),
            "integer" => simple("int"),
            "float" => simple("float"),
            "string" | "concatenated_string" => simple("str"),
            "true" | "false" => simple("bool"),
            "call" => {
                let function = value.child_by_field_name("function")?;
                if !matches!(function.kind(), "identifier" | "attribute") {
                    return None;
                }
                let path = self.dotted(function);
                let last = path.rsplit('.').next()?;
                let class = last.chars().next().is_some_and(char::is_uppercase)
                    || matches!(last, "list" | "dict" | "set" | "bytearray" | "deque");
                class.then(|| ir::Type {
                    name: path,
                    symbol: None,
                    args: Vec::new(),
                    line,
                })
            }
            _ => None,
        }
    }
}
