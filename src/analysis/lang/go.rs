//! Names that affect how Go code is read.

use crate::analysis::access::Methods;

/// Builtins that change what their first argument holds.
const MUTATING_BUILTINS: [&str; 4] = ["append", "copy", "delete", "clear"];

pub(super) const METHODS: Methods = Methods {
    writes_first_argument: &MUTATING_BUILTINS,
    ..Methods::EMPTY
};
