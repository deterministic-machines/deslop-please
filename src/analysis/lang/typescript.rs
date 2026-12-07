//! Names that affect how Typescript code is read.

use super::Types;
use crate::analysis::access::Methods;

/// Methods of JavaScript's collections that change what they are called on.
const MUTATING: [&str; 12] = [
    "push", "pop", "shift", "unshift", "splice", "sort", "reverse", "fill", "set", "delete",
    "clear", "add",
];

pub(super) const METHODS: Methods = Methods {
    mutates: &MUTATING,
    ..Methods::EMPTY
};

pub(super) const TYPES: Types = Types {
    scalars: &SCALARS,
    plain: &["Date", "RegExp"],
    ..Types::EMPTY
};

/// Scalar values: a method call on one cannot reach past its value.
const SCALARS: [&str; 5] = ["number", "string", "boolean", "bigint", "symbol"];
