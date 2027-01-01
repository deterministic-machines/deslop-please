//! What the names of operators and of common libraries mean to what an
//! expression says.

use crate::ir::last;

/// Whether an operator tells whether its operands are equal.
pub fn compares(operator: &str) -> bool {
    matches!(operator, "==" | "!=" | "===" | "!==")
}

/// Whether the operands of an operator can change places.
pub fn commutes(operator: &str) -> bool {
    compares(operator) || chains(operator)
}

/// Whether an operator can take any number of operands in turn.
pub fn chains(operator: &str) -> bool {
    matches!(
        operator,
        "+" | "*" | "&" | "|" | "^" | "&&" | "||" | "and" | "or"
    )
}

/// How tightly an operator binds its operands, where every language agrees.
pub fn binds(operator: &str) -> Option<u8> {
    Some(match operator {
        "||" | "or" => 1,
        "&&" | "and" => 2,
        "==" | "!=" | "===" | "!==" | "<" | "<=" | ">" | ">=" => 3,
        "+" | "-" => 4,
        "*" | "/" | "%" => 5,
        _ => return None,
    })
}

/// Whether an operator joins tests.
pub fn joins_tests(operator: &str) -> bool {
    matches!(operator, "&&" | "||" | "and" | "or")
}

/// Whether an operator gives the same for any two operands that are equal.
pub fn tells_apart(operator: &str) -> bool {
    matches!(
        operator,
        "-" | "/" | "%" | "==" | "!=" | "===" | "!==" | "<" | "<=" | "&&" | "||"
    )
}

/// Whether a node named so leaves a turn of the loop around it.
pub fn leaves_loop(name: &str) -> bool {
    name.starts_with("break") || name.starts_with("continue")
}

/// The comparison that says the same with its operands turned around, of the
/// two the one that reads upwards.
pub fn turned(operator: &str) -> Option<&'static str> {
    match operator {
        ">" => Some("<"),
        ">=" => Some("<="),
        _ => None,
    }
}

/// The comparison that holds when this one does not.
pub fn opposite(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "==" => "!=",
        "!=" => "==",
        "===" => "!==",
        "!==" => "===",
        "<" => ">=",
        ">=" => "<",
        ">" => "<=",
        "<=" => ">",
        _ => return None,
    })
}

/// Whether a macro works something out from its parts as an operator does.
/// What the text of another one holds says nothing of what it does.
pub fn is_opaque_macro(name: &str) -> bool {
    name.len() > 1 && name.ends_with('!') && !tests_pattern(name) && !is_assertion(name)
}

/// Whether a macro states what must hold.
pub fn is_assertion(name: &str) -> bool {
    let name = name.strip_prefix("debug_").unwrap_or(name);
    matches!(name, "assert!" | "assert_eq!" | "assert_ne!")
}

/// Whether a library's method gives a value of its own for what it reads.
pub fn copies(method: &str) -> bool {
    matches!(
        method,
        "all"
            | "any"
            | "clone"
            | "cloned"
            | "contains"
            | "contains_key"
            | "copied"
            | "count"
            | "ends_with"
            | "is_empty"
            | "is_none"
            | "is_some"
            | "len"
            | "load"
            | "position"
            | "starts_with"
            | "sum"
            | "to_owned"
            | "to_string"
            | "to_vec"
    )
}

/// Whether a library's method gives a borrow of what it is called on.
pub fn lends(method: &str) -> bool {
    matches!(
        method.strip_suffix("_mut").unwrap_or(method),
        "as" | "as_bytes"
            | "as_deref"
            | "as_ref"
            | "as_slice"
            | "as_str"
            | "entry"
            | "first"
            | "get"
            | "iter"
            | "keys"
            | "last"
            | "peek"
            | "values"
    )
}

/// Whether a library's type lends what it borrows only while it lives.
pub fn is_guard(ty: &str) -> bool {
    ty.ends_with("Guard") || matches!(ty, "Ref" | "RefMut")
}

/// Whether what a call of this name gives says no more than what it is
/// called on or with: the same value, held or lent in another way.
pub fn adds_nothing(name: &str) -> bool {
    WRAPS.contains(&name) || HANDS_ON.contains(&name)
}

/// Whether a name that nothing declares is a constant's or a variant's.
pub fn names_constant(path: &str) -> bool {
    let name = last(path);
    let first_upper = name.starts_with(|first: char| first.is_uppercase());
    !WRAPS.contains(&path)
        && first_upper
        && (path.contains("::") || !name.contains(|c: char| c.is_lowercase()))
}

/// Whether the syntax of this name stands for code that is written elsewhere
/// in the program, as an item in a block, or that could not be read.
pub fn is_unread(syntax: &str) -> bool {
    syntax.ends_with("_item") || syntax.starts_with("preproc_") || syntax == "ERROR"
}

/// Whether a macro only tells whether a pattern takes a value.
pub fn tests_pattern(name: &str) -> bool {
    name == "matches!"
}

/// Whether a literal is a text that says something: one character is as
/// likely to part a path in any other program.
pub fn is_text(literal: &str) -> bool {
    let quoted = literal.trim_start_matches(['b', 'c', 'f', 'r', '#']);
    let said = quoted.trim_matches(['"', '\'', '`', '#']);
    quoted.starts_with(['"', '\'', '`']) && said.len() - 2 * said.matches("{}").count() > 1
}

/// Whether a constant only says how an atomic is ordered among the others.
pub fn is_ordering(name: &str) -> bool {
    matches!(
        last(name),
        "AcqRel" | "Acquire" | "Relaxed" | "Release" | "SeqCst"
    )
}

const WRAPS: [&str; 13] = [
    "Arc::new",
    "Box::new",
    "Default::default",
    "Err",
    "None",
    "Ok",
    "Rc::new",
    "Some",
    "String::new",
    "Vec::new",
    "false",
    "true",
    "undefined",
];

const HANDS_ON: [&str; 18] = [
    "as_bytes",
    "as_deref",
    "as_deref_mut",
    "as_mut",
    "as_ref",
    "as_slice",
    "as_str",
    "clone",
    "cloned",
    "collect",
    "copied",
    "into",
    "into_iter",
    "iter",
    "iter_mut",
    "to_owned",
    "to_string",
    "unwrap",
];

/// Whether a member is so common in libraries that one whose type is unknown
/// is no more likely to be the workspace's.
pub fn is_common(member: &str) -> bool {
    COMMON.contains(&member)
}

#[rustfmt::skip]
const COMMON: [&str; 186] = [
    "add", "all", "and_then", "any", "append", "as_bytes", "as_deref", "as_millis", "as_mut",
    "as_mut_ptr", "as_nanos", "as_ptr", "as_ref", "as_secs", "as_slice", "as_str", "at",
    "borrow", "borrow_mut", "bytes", "cast", "catch", "chain", "chars", "checked_add",
    "checked_mul", "checked_sub", "chunks", "clear", "clone", "cloned", "cmp", "collect",
    "compare_exchange", "concat", "contains", "contains_key", "copied", "copy_from_slice",
    "count", "current", "dedup", "delete", "display", "div_ceil", "drain", "duration_since",
    "elapsed", "end", "endsWith", "ends_with", "entry", "enumerate", "eq", "err", "every",
    "exists", "expect", "extend", "fetch_add", "fetch_sub", "file_name", "filter", "filter_map",
    "finally", "find", "findIndex", "first", "flat_map", "flatten", "fold", "forEach",
    "from_le_bytes", "get", "get_mut", "has", "includes", "indexOf", "insert", "into",
    "into_iter", "is_dir", "is_empty", "is_err", "is_file", "is_multiple_of", "is_none",
    "is_ok", "is_some", "iter", "iter_mut", "join", "keys", "last", "len", "length", "lines",
    "load", "lock", "map", "map_err", "map_or", "map_or_else", "max", "min", "ne", "next",
    "next_back", "next_multiple_of", "offset", "ok", "ok_or", "ok_or_else", "or_default",
    "or_insert", "padStart", "parent", "parse", "path", "peek", "pop", "pop_back", "pop_front",
    "position", "pow", "preventDefault", "push", "push_back", "read", "recv", "reduce",
    "remove", "replace", "retain", "rev", "saturating_add", "saturating_sub", "send", "set",
    "size", "skip", "slice", "some", "sort", "sort_by", "sort_by_key", "sort_unstable", "split",
    "split_at", "split_at_mut", "start", "startsWith", "starts_with", "step_by",
    "stopPropagation", "store", "strip_prefix", "strip_suffix", "sub", "sum", "take", "target",
    "then", "then_some", "toFixed", "toString", "to_le_bytes", "to_owned", "to_path_buf",
    "to_string", "to_vec", "trim", "trimEnd", "truncate", "try_into", "unwrap", "unwrap_or",
    "unwrap_or_default", "unwrap_or_else", "values", "values_mut", "windows", "wrapping_add",
    "wrapping_sub", "write", "zip",
];
