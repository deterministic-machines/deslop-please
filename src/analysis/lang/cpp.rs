//! Names that affect how C++ code is read.

use super::Types;
use crate::analysis::access::Methods;

pub(super) const METHODS: Methods = Methods {
    map_keys: &["at", "find", "contains", "erase", "insert", "emplace"],
    ..Methods::EMPTY
};

pub(super) const TYPES: Types = Types {
    scalars: &SCALARS,
    state_types: &["optional", "bool"],
    state_lits: &["true", "false", "nullptr", "nullopt"],
    maps: &["map", "unordered_map"],
    ..Types::EMPTY
};

const SCALARS: [&str; 9] = [
    "bool", "char", "short", "int", "long", "float", "double", "unsigned", "signed",
];
