//! Types as GDScript writes them. A name or a dotted path is a type of that
//! name, `Array[T]` is `Array` applied to `T`. A Variant type, whose values
//! are copied, describes no sharing; every other type an object's. A value
//! with no type written has the type its literal is, or `as` casts it to.

use tree_sitter::Node;

use crate::ir::{self, Sharing};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

/// The built-in types whose values are copied, not shared.
const VALUES: [&str; 26] = [
    "bool",
    "int",
    "float",
    "String",
    "StringName",
    "NodePath",
    "Vector2",
    "Vector2i",
    "Vector3",
    "Vector3i",
    "Vector4",
    "Vector4i",
    "Rect2",
    "Rect2i",
    "Transform2D",
    "Transform3D",
    "Basis",
    "Quaternion",
    "Plane",
    "AABB",
    "Projection",
    "Color",
    "RID",
    "Callable",
    "Signal",
    "Variant",
];

/// `ty` asking for no symbol anywhere in it.
pub(super) fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}

impl Lowerer<'_> {
    /// The type `node` writes, each name in it asking for a symbol.
    pub(super) fn annotation(&self, node: Node<'_>) -> ir::Type {
        let line = self.line(node);
        match node.kind() {
            "type" => match children(node).into_iter().next() {
                Some(inner) => self.annotation(inner),
                None => ir::Type::new(self.text(node), line),
            },
            "subscript" => {
                let parts = children(node);
                let mut ty = match parts.first() {
                    Some(base) => self.annotation(*base),
                    None => ir::Type::new(self.text(node), line),
                };
                if let Some(arguments) = node.child_by_field_name("arguments") {
                    ty.args = children(arguments)
                        .into_iter()
                        .map(|argument| self.annotation(argument))
                        .collect();
                }
                ty
            }
            _ => {
                let name = self.text(node);
                let ty = ir::Type {
                    symbol: ask(),
                    ..ir::Type::new(name, line)
                };
                if VALUES.contains(&name) {
                    ty
                } else {
                    ty.shared(Sharing::Object)
                }
            }
        }
    }

    /// The built-in type a literal value is, asking for no symbol.
    pub(super) fn literal_type(&self, value: Node<'_>) -> Option<ir::Type> {
        let name = match value.kind() {
            "integer" => "int",
            "float" => "float",
            "string" => "String",
            "string_name" => "StringName",
            "node_path" => "NodePath",
            "true" | "false" => "bool",
            "array" => {
                return Some(ir::Type::new("Array", self.line(value)).shared(Sharing::Object));
            }
            "dictionary" => {
                return Some(ir::Type::new("Dictionary", self.line(value)).shared(Sharing::Object));
            }
            _ => return self.cast_type(value),
        };
        Some(ir::Type::new(name, self.line(value)))
    }

    /// The type `value as T` casts to, asking for no symbol.
    pub(super) fn cast_type(&self, value: Node<'_>) -> Option<ir::Type> {
        let value = if value.kind() == "parenthesized_expression" {
            children(value).into_iter().next()?
        } else {
            value
        };
        if value.kind() != "binary_operator" {
            return None;
        }
        let operator = value.child_by_field_name("op")?;
        if self.text(operator) != "as" {
            return None;
        }
        let target = value.child_by_field_name("right")?;
        Some(unasked(self.annotation(target)))
    }
}
