//! Names that affect how Go code is read.

use super::Types;
use crate::analysis::access::Methods;

/// Builtins that change what their first argument holds.
const MUTATING_BUILTINS: [&str; 4] = ["append", "copy", "delete", "clear"];

pub(super) const METHODS: Methods = Methods {
    writes_first_argument: &MUTATING_BUILTINS,
    ..Methods::EMPTY
};

pub(super) const TYPES: Types = Types {
    plain: &PLAIN,
    scalars: &SCALARS,
    ..Types::EMPTY
};

/// Scalar values: a method call on one cannot reach past its value.
const SCALARS: [&str; 19] = [
    "bool",
    "string",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "byte",
    "rune",
];

/// Other types whose values are plain data.
const PLAIN: [&str; 1] = ["Duration"];
