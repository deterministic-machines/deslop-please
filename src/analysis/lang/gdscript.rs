//! Names that affect how GDScript code is read.

use super::types::Types;
use crate::analysis::access::Methods;

/// Scalar values of the Variant types: a method call on one cannot reach
/// past its value.
const SCALARS: [&str; 3] = ["bool", "int", "float"];

/// Other Variant types whose values are copied: plain data.
const PLAIN: [&str; 21] = [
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
];

pub(super) const TYPES: Types = Types {
    scalars: &SCALARS,
    plain: &PLAIN,
    ..Types::EMPTY
};

/// Methods of `Array`, `Dictionary` and the packed arrays that change what
/// they are called on.
const MUTATING: [&str; 20] = [
    "append",
    "append_array",
    "assign",
    "clear",
    "erase",
    "fill",
    "insert",
    "make_read_only",
    "merge",
    "pop_at",
    "pop_back",
    "pop_front",
    "push_back",
    "push_front",
    "remove_at",
    "resize",
    "reverse",
    "shuffle",
    "sort",
    "sort_custom",
];

/// Methods that copy what they are called on out.
const COPIES: [&str; 1] = ["duplicate"];

pub(super) const METHODS: Methods = Methods {
    mutates: &MUTATING,
    copies: &COPIES,
    ..Methods::EMPTY
};
