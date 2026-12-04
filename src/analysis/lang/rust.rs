//! Names that affect how Rust code is read.

use crate::analysis::access::Methods;

/// Methods that only copy their receiver out.
const COPIES_OUT: [&str; 5] = ["clone", "cloned", "copied", "to_owned", "load"];

pub(super) const METHODS: Methods = Methods {
    copies: &COPIES_OUT,
    copies_without_arguments: &["get"],
    borrows: &BORROWS,
    mutates: &MUTATING,
    passes: &PASSES,
    overwrites: &OVERWRITES,
    ..Methods::EMPTY
};

/// Methods that borrow their receiver to read.
const BORROWS: [&str; 8] = [
    "as_bytes", "as_deref", "as_path", "as_ref", "as_slice", "as_str", "borrow", "deref",
];

/// Methods that change what they are called on.
const MUTATING: [&str; 24] = [
    "append",
    "clear",
    "dedup",
    "drain",
    "extend",
    "extend_from_slice",
    "fill",
    "insert",
    "pop",
    "push",
    "remove",
    "resize",
    "retain",
    "reverse",
    "rotate_left",
    "rotate_right",
    "set",
    "sort",
    "sort_by",
    "sort_by_key",
    "splice",
    "split_off",
    "swap",
    "swap_remove",
];

/// Calls that overwrite what they are called on through a shared reference.
const OVERWRITES: [&str; 5] = ["replace", "set", "store", "swap", "take"];

/// Calls that only pass a value on.
const PASSES: [&str; 32] = [
    "Ok",
    "Some",
    "as_deref",
    "as_deref_mut",
    "as_mut",
    "as_mut_slice",
    "as_path",
    "as_ref",
    "as_slice",
    "as_str",
    "borrow",
    "borrow_mut",
    "clone",
    "cloned",
    "copied",
    "deref",
    "deref_mut",
    "expect",
    "get",
    "get_mut",
    "into_inner",
    "load",
    "lock",
    "read",
    "replace",
    "set",
    "store",
    "swap",
    "take",
    "to_owned",
    "unwrap",
    "write",
];

/// Marker types with no stored state.
pub(super) const MARKERS: &[&str] = &["PhantomData", "PhantomPinned"];

/// Names of types that lend access to the values they hold.
pub(super) const BORROW_TYPES: &[&str] = &["Ref", "RefMut"];
pub(super) const MUTABLE_SUFFIX: &str = "Mut";
pub(super) const GUARD_SUFFIX: &str = "Guard";
pub(super) const READ_GUARD_SUFFIX: &str = "ReadGuard";
