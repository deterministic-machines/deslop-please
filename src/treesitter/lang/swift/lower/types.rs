//! Swift types, as a def's signature, field, or local writes them.
//!
//! Swift builds types with `?` (optional), `[]` (array, value type), `[:]`
//! (dictionary, value type), `()` (tuple), `fn` (function type), `some`
//! (opaque), `any` (existential), `&` (protocol composition), and `Module.Type`
//! paths.

use tree_sitter::Node;

use crate::ir::{self, Form};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

/// `ty` asking for no symbol anywhere in it.
pub(super) fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}

impl Lowerer<'_> {
    /// A Swift type written in a signature, field, alias, inheritance clause,
    /// or local annotation.
    pub(super) fn ty(&mut self, node: Node<'_>) -> ir::Type {
        let line = self.line(node);
        let built = |name: &str, args: Vec<ir::Type>| {
            let mut ty = ir::Type::new(name, line);
            ty.args = args;
            ty
        };
        match node.kind() {
            "type_annotation" => match node.child_by_field_name("type") {
                Some(inner) => self.ty(inner),
                None => match children(node).first() {
                    Some(inner) => self.ty(*inner),
                    None => built("", Vec::new()),
                },
            },
            "type_identifier" | "simple_identifier" => {
                let mut ty = ir::Type::new(self.text(node), line);
                ty.symbol = ask();
                ty
            }
            "user_type" => self.user_type(node),
            "optional_type" => {
                let args = node
                    .child_by_field_name("wrapped")
                    .or_else(|| children(node).into_iter().next())
                    .map(|inner| vec![self.ty(inner)])
                    .unwrap_or_default();
                built("?", args).formed(Form::Optional)
            }
            "array_type" => {
                let args = node
                    .child_by_field_name("element")
                    .or_else(|| children(node).into_iter().next())
                    .map(|element| vec![self.ty(element)])
                    .unwrap_or_default();
                built("[]", args).formed(Form::Array)
            }
            "dictionary_type" => {
                let args = ["key", "value"]
                    .into_iter()
                    .filter_map(|field| node.child_by_field_name(field))
                    .map(|part| self.ty(part))
                    .collect();
                built("[:]", args).formed(Form::Map)
            }
            "tuple_type" => {
                let items: Vec<ir::Type> = children(node)
                    .into_iter()
                    .filter_map(|child| match child.kind() {
                        "tuple_type_item" => child
                            .child_by_field_name("type")
                            .or_else(|| child.child_by_field_name("element"))
                            .map(|t| self.ty(t)),
                        _ => Some(self.ty(child)),
                    })
                    .collect();
                if items.len() == 1 && !self.text(node).contains(',') {
                    items.into_iter().next().unwrap()
                } else {
                    built("()", items).formed(Form::Tuple)
                }
            }
            "function_type" => {
                let mut args = Vec::new();
                let mut params = ir::Type::new("()", line).formed(Form::Tuple);
                let mut cursor = node.walk();
                for param in node.children_by_field_name("params", &mut cursor) {
                    params.args.push(self.ty(param));
                }
                args.push(params);
                if let Some(ret) = node.child_by_field_name("return_type") {
                    args.push(self.ty(ret));
                }
                built("fn", args)
            }
            "opaque_type" => {
                let args = children(node).into_iter().map(|c| self.ty(c)).collect();
                built("some", args)
            }
            "existential_type" => {
                let args = children(node).into_iter().map(|c| self.ty(c)).collect();
                built("any", args)
            }
            "protocol_composition_type" => {
                let args = children(node).into_iter().map(|c| self.ty(c)).collect();
                built("&", args).formed(Form::Intersection)
            }
            "metatype" => {
                let args = children(node).into_iter().map(|c| self.ty(c)).collect();
                built("Type", args)
            }
            "bracket_qualified_type" => {
                let mut parts = children(node);
                if let Some(first) = parts.first().copied() {
                    let mut base = self.ty(first);
                    for rest in parts.drain(1..) {
                        base.args.push(self.ty(rest));
                    }
                    base
                } else {
                    built(self.text(node), Vec::new())
                }
            }
            "inheritance_specifier" => match node.child_by_field_name("inherits_from") {
                Some(inner) => self.ty(inner),
                None => match children(node).first() {
                    Some(inner) => self.ty(*inner),
                    None => built("", Vec::new()),
                },
            },
            _ => built(self.text(node), Vec::new()),
        }
    }

    fn user_type(&mut self, node: Node<'_>) -> ir::Type {
        let line = self.line(node);
        let mut segments = Vec::new();
        let mut args = Vec::new();
        for child in children(node) {
            match child.kind() {
                "type_identifier" => segments.push(self.text(child).to_owned()),
                "type_arguments" => {
                    for arg in children(child) {
                        if arg.kind() != "type_modifiers" {
                            args.push(self.ty(arg));
                        }
                    }
                }
                _ => {}
            }
        }
        let name = if segments.is_empty() {
            self.text(node).to_owned()
        } else {
            segments.join(".")
        };
        let mut ty = ir::Type::new(&name, line);
        ty.symbol = ask();
        ty.args = args;
        ty
    }

    /// Best-effort type inference for a stored property without an explicit
    /// type annotation (e.g., `let queue = Queue(limit: 7)` or `var items = [Item]()`).
    pub(super) fn infer_property_type(&mut self, value: Node<'_>) -> Option<ir::Type> {
        let line = self.line(value);
        match value.kind() {
            "constructor_expression" => value
                .child_by_field_name("constructed_type")
                .map(|ty| self.ty(ty)),
            "call_expression" => {
                let callee = children(value).into_iter().next()?;
                let name = match callee.kind() {
                    "simple_identifier" => self.text(callee).to_owned(),
                    "navigation_expression" => self.dotted_path(callee)?,
                    _ => return None,
                };
                // Capitalized callee in Swift is a type initializer (`Queue(...)`, `Core.Queue(...)`).
                let last = name.rsplit('.').next().unwrap_or("");
                if last.chars().next().is_some_and(char::is_uppercase) {
                    let mut ty = ir::Type::new(&name, line);
                    ty.symbol = ask();
                    Some(ty)
                } else {
                    None
                }
            }
            "integer_literal" | "hex_literal" | "bin_literal" | "oct_literal" => {
                Some(ir::Type::new("Int", line))
            }
            "real_literal" => Some(ir::Type::new("Double", line)),
            "boolean_literal" => Some(ir::Type::new("Bool", line)),
            "line_string_literal" | "multi_line_string_literal" | "raw_string_literal" => {
                Some(ir::Type::new("String", line))
            }
            _ => None,
        }
    }

    /// A dotted path of identifiers from a `navigation_expression`, if simple.
    pub(super) fn dotted_path(&self, node: Node<'_>) -> Option<String> {
        match node.kind() {
            "simple_identifier" | "type_identifier" => Some(self.text(node).to_owned()),
            "navigation_expression" => {
                let target = node.child_by_field_name("target")?;
                let suffix = node
                    .child_by_field_name("suffix")?
                    .child_by_field_name("suffix")?;
                Some(format!(
                    "{}.{}",
                    self.dotted_path(target)?,
                    self.text(suffix)
                ))
            }
            _ => None,
        }
    }
}
