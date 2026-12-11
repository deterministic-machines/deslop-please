//! Names that affect how C++ code is read.

use super::Types;

pub(super) const TYPES: Types = Types {
    scalars: &SCALARS,
    ..Types::EMPTY
};

const SCALARS: [&str; 9] = [
    "bool", "char", "short", "int", "long", "float", "double", "unsigned", "signed",
];
