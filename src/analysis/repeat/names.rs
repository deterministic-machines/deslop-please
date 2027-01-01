//! What Rust's own names and those of its libraries say of code that the
//! workspace does not hold.

use crate::analysis::Language;
use crate::analysis::lang::types;
use crate::ir::Type;

/// Whether a macro ends its function in a failure.
pub fn gives_up(name: &str) -> bool {
    matches!(name, "bail!" | "panic!" | "unreachable!")
}

/// Whether what a value of this type holds can change while it is borrowed.
pub fn is_cell(ty: &str) -> bool {
    ty.starts_with("Atomic") || CELLS.contains(&ty)
}

const CELLS: [&str; 14] = [
    "ArcSwap",
    "Cell",
    "Condvar",
    "DashMap",
    "File",
    "LazyCell",
    "LazyLock",
    "Mutex",
    "OnceCell",
    "OnceLock",
    "RefCell",
    "RwLock",
    "SyncUnsafeCell",
    "UnsafeCell",
];

/// Whether what a name outside the workspace stands for, a path or a method,
/// asks what can answer otherwise the next time: a file, the environment,
/// another process or thread, a clock.
pub fn asks_outside(name: &str) -> bool {
    OUTSIDE.iter().any(|module| {
        name.strip_prefix(module)
            .is_some_and(|rest| rest.starts_with("::"))
    }) || ASKS.contains(&name)
}

const OUTSIDE: [&str; 12] = [
    "fs_err",
    "libc",
    "rand",
    "std::env",
    "std::fs",
    "std::io",
    "std::net",
    "std::os",
    "std::process",
    "std::thread",
    "std::time",
    "tokio",
];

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

/// Whether `ty` is a type parameter, by how they are named.
pub fn is_type_parameter(ty: &Type) -> bool {
    ty.form.is_none() && ty.symbol.is_none() && matches!(ty.name.as_bytes(), [b'A'..=b'Z'])
}
