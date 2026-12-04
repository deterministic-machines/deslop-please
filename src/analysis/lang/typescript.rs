//! Names that affect how Typescript code is read.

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
