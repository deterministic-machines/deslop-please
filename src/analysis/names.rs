//! What Rust's own names and those of its libraries say of code that the
//! workspace does not hold.

use crate::analysis::Language;
use crate::analysis::lang::types;

/// Whether a macro ends its function in a failure.
pub fn gives_up(name: &str) -> bool {
    matches!(name, "bail!" | "panic!" | "unreachable!")
}

/// Whether what a value of this type holds can change while it is borrowed.
pub fn is_cell(ty: &str) -> bool {
    ty.starts_with("Atomic") || CELLS.contains(&ty)
}

const CELLS: [&str; 15] = [
    "ArcSwap",
    "Cell",
    "Condvar",
    "DashMap",
    "File",
    "LazyCell",
    "LazyLock",
    "Mutex",
    "NonNull",
    "OnceCell",
    "OnceLock",
    "RefCell",
    "RwLock",
    "SyncUnsafeCell",
    "UnsafeCell",
];

/// Whether what a name outside the workspace stands for, a path or a method,
/// asks what can answer otherwise the next time: a file, the environment,
/// another process or thread, a clock. What another crate does is unknown.
pub fn asks_outside(name: &str) -> bool {
    match name.split_once("::") {
        Some(("std" | "core" | "alloc", rest)) => {
            OUTSIDE.contains(&rest.split("::").next().unwrap_or(rest))
        }
        Some((of, _)) => of.starts_with(|first: char| first.is_ascii_lowercase()),
        None => ASKS.contains(&name),
    }
}

const OUTSIDE: [&str; 8] = ["env", "fs", "io", "net", "os", "process", "thread", "time"];

const ASKS: [&str; 19] = [
    "asm!",
    "canonicalize",
    "elapsed",
    "exists",
    "is_dir",
    "is_file",
    "is_symlink",
    "metadata",
    "output",
    "read_dir",
    "read_link",
    "read_volatile",
    "recv",
    "spawn",
    "status",
    "symlink_metadata",
    "try_exists",
    "try_recv",
    "wait",
];

pub fn is_collection(ty: &str) -> bool {
    matches!(
        ty,
        "BTreeMap"
            | "BTreeSet"
            | "HashMap"
            | "HashSet"
            | "IndexMap"
            | "IndexSet"
            | "SmallVec"
            | "Vec"
            | "VecDeque"
    )
}

/// Whether every value of a library type has the same size.
pub fn is_fixed(ty: &str) -> bool {
    types(Some(Language::Rust)).scalars.contains(&ty)
}

/// Whether a method of a library only reads what it is called on, and gives
/// nothing that holds it.
pub fn only_reads(method: &str) -> bool {
    READS.contains(&method)
}

const READS: [&str; 45] = [
    "all",
    "any",
    "as_bytes",
    "as_deref",
    "as_path",
    "as_ref",
    "as_slice",
    "as_str",
    "binary_search",
    "bytes",
    "chars",
    "clone",
    "cloned",
    "concat",
    "contains",
    "contains_key",
    "copied",
    "count",
    "ends_with",
    "eq",
    "first",
    "get",
    "is_empty",
    "is_err",
    "is_none",
    "is_ok",
    "is_some",
    "iter",
    "join",
    "keys",
    "last",
    "len",
    "lines",
    "max",
    "min",
    "position",
    "split",
    "starts_with",
    "sum",
    "to_owned",
    "to_string",
    "to_vec",
    "trim",
    "values",
    "windows",
];

/// Whether a method of a library may change what it is called on.
pub fn writes(method: &str) -> bool {
    const STARTS: [&str; 9] = [
        "extend", "fetch_", "fill", "pop", "push", "put", "read_", "sort", "write",
    ];
    method.ends_with("_mut")
        || WRITES.contains(&method)
        || STARTS.iter().any(|start| method.starts_with(start))
}

const WRITES: [&str; 34] = [
    "advance",
    "append",
    "clear",
    "clone_from",
    "clone_from_slice",
    "compare_exchange",
    "copy_from_slice",
    "copy_within",
    "dedup",
    "drain",
    "entry",
    "flush",
    "get_or_insert",
    "get_or_insert_with",
    "insert",
    "next",
    "next_back",
    "nth",
    "read",
    "remove",
    "replace",
    "resize",
    "retain",
    "reverse",
    "rotate_left",
    "rotate_right",
    "set",
    "shift",
    "splice",
    "split_off",
    "store",
    "swap",
    "take",
    "truncate",
];

/// Whether an operator only reads its operands: `+` takes the text before it.
pub fn compares(operator: &str) -> bool {
    matches!(operator, "==" | "!=" | "<" | ">" | "<=" | ">=")
}

/// Whether a name that nothing declares is a static that a macro made.
pub fn is_static(name: &str) -> bool {
    name.len() > 1
        && name
            .bytes()
            .all(|byte| !byte.is_ascii_lowercase() && byte != b':')
}
