//! Names that affect how Swift code is read.

use crate::analysis::access::Methods;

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
    ..Methods::EMPTY
};
