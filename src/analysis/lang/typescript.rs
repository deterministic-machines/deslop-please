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
    map_keys: &["get", "set", "has", "delete"],
    ..Methods::EMPTY
};

pub(super) const TYPES: Types = Types {
    scalars: &SCALARS,
    plain: &["Date", "RegExp"],
    state_types: &["boolean"],
    state_lits: &["true", "false", "null", "undefined"],
    maps: &["Map", "WeakMap"],
    ..Types::EMPTY
};

const SCALARS: [&str; 5] = ["number", "string", "boolean", "bigint", "symbol"];
