//! Names that affect how Swift code is read.

use super::types::Types;
use crate::analysis::access::Methods;

/// Scalar value types in Swift.
const SCALARS: [&str; 16] = [
    "Bool",
    "Int",
    "Int8",
    "Int16",
    "Int32",
    "Int64",
    "UInt",
    "UInt8",
    "UInt16",
    "UInt32",
    "UInt64",
    "Float",
    "Double",
    "CGFloat",
    "Character",
    "TimeInterval",
];

/// Plain immutable/value data types in Swift and Foundation.
const PLAIN: [&str; 9] = [
    "String",
    "Substring",
    "StaticString",
    "Data",
    "UUID",
    "URL",
    "Date",
    "Decimal",
    "Duration",
];

pub(super) const TYPES: Types = Types {
    scalars: &SCALARS,
    plain: &PLAIN,
    state_types: &["Optional", "Bool"],
    state_lits: &["true", "false", "nil"],
    maps: &["Dictionary"],
    ..Types::EMPTY
};

/// Mutating methods of Swift standard library collections and value types.
const MUTATING: [&str; 26] = [
    "add",
    "append",
    "clear",
    "formIntersection",
    "formSymmetricDifference",
    "formUnion",
    "insert",
    "merge",
    "partition",
    "pop",
    "popFirst",
    "popLast",
    "push",
    "remove",
    "removeAll",
    "removeFirst",
    "removeLast",
    "removeSubrange",
    "removeValue",
    "replaceSubrange",
    "reserveCapacity",
    "reverse",
    "set",
    "shuffle",
    "sort",
    "swapAt",
];

pub(super) const METHODS: Methods = Methods {
    mutates: &MUTATING,
    map_keys: &["removeValue", "updateValue"],
    ..Methods::EMPTY
};
