//! Names that affect how Python code is read.

use super::Types;
use crate::analysis::access::Methods;

/// Methods of Python's collections that change what they are called on.
const MUTATING: [&str; 22] = [
    "append",
    "appendleft",
    "add",
    "clear",
    "difference_update",
    "discard",
    "extend",
    "extendleft",
    "insert",
    "intersection_update",
    "pop",
    "popleft",
    "popitem",
    "remove",
    "reverse",
    "rotate",
    "setdefault",
    "sort",
    "symmetric_difference_update",
    "update",
    "__delitem__",
    "__setitem__",
];

pub(super) const METHODS: Methods = Methods {
    mutates: &MUTATING,
    map_keys: &["get", "pop", "setdefault"],
    ..Methods::EMPTY
};

pub(super) const TYPES: Types = Types {
    plain: &PLAIN,
    scalars: &SCALARS,
    state_types: &["Optional", "bool", "NoneType"],
    state_lits: &["True", "False", "None"],
    maps: &["dict", "defaultdict", "OrderedDict"],
    ..Types::EMPTY
};

const SCALARS: [&str; 6] = ["bool", "int", "float", "complex", "str", "bytes"];

const PLAIN: [&str; 3] = ["None", "Decimal", "Path"];
