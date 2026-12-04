//! What decides an answer and differs by language: how a use of a value is
//! read from what holds it, which types are plain data, what a function's
//! body says of it. Each language's rules are a module here, looked up by a
//! node's name; what they share is in this one.

mod go;
mod python;
mod rust;
mod typescript;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use super::Language;
use crate::ir::{Def, Kind, Node, Type};

/// What code does with the value a node names, by what holds the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    /// It reads or copies the value: `let x = q.count`, `q.x + 1`.
    CopyOrRead,
    /// It borrows the value to read it: `&q.name`.
    SharedBorrow,
    /// It calls a method on the value that is not known to only read it.
    MethodCall,
    /// It writes the value, borrows it to write, indexes it, calls a method
    /// that changes it, or reaches into it.
    Work,
}

/// A type as a lint weighs it: its path, what it is applied to, and whether
/// it is written as a borrow. A reference type's shape is what it refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Shape {
    pub path: Vec<String>,
    pub args: Vec<Shape>,
    pub shared_ref: bool,
    pub mut_ref: bool,
}

impl Shape {
    fn named(path: Vec<String>, args: Vec<Shape>) -> Shape {
        Shape {
            path,
            args,
            shared_ref: false,
            mut_ref: false,
        }
    }
}

/// What a value a member is reached through is.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Receiver<'w> {
    /// The receiver of the function the code is in: `self`, `this`.
    SelfValue,
    Local(&'w str),
    /// A path, or a name the language reads as one.
    Path,
    /// Fields of another receiver: `self.ring`, `q.inner.buf`.
    FieldChain {
        base: Box<Receiver<'w>>,
        fields: Vec<&'w Node>,
    },
    /// What a call returns.
    CallResult,
    Unknown,
}

/// What a function's body says of it, before what it names is known.
#[derive(Debug, Default)]
pub(super) struct Body<'w> {
    /// It works something out: an operator, a branch, a loop, or a call that
    /// does more than pass a value on.
    pub computes: bool,
    /// It is one call, passing its parameters on.
    pub forwarding: Option<Forwarding<'w>>,
    /// It takes its receiver, computes nothing, and reaches fields of it.
    pub accessor: Option<Accessor>,
}

/// A body that is one call, each argument a parameter.
#[derive(Debug)]
pub(super) struct Forwarding<'w> {
    /// What it calls: a `Name`, or the `Field` of a method.
    pub callee: &'w Node,
    /// The fields of the receiver the method is called on, outermost first.
    pub fields: Vec<&'w Node>,
}

#[derive(Debug, Default)]
pub(super) struct Accessor {
    /// By the name of each field of the receiver it reaches.
    pub ops: BTreeMap<String, Op>,
    /// It takes its receiver by value, giving or taking fields whole.
    pub by_value: bool,
    /// It borrows its receiver to read, returns a type that points nowhere,
    /// and writes nothing.
    pub returns_copies: bool,
    /// It overwrites through a shared borrow, calls a parameter, or returns a
    /// borrow to write.
    pub lends_to_write: bool,
}

/// How a body reaches one field of its receiver.
#[derive(Debug, Default)]
pub(super) struct Op {
    /// The field, when the node that names it has a symbol.
    pub field: Option<String>,
    /// It is written, lent to write, or a method is called on it.
    pub lent: bool,
    pub shared_borrow: bool,
    pub write: bool,
}

/// `language`'s shape of `ty`, if it has one.
pub(super) fn shape(language: Option<Language>, ty: &Type) -> Option<Shape> {
    match language? {
        Language::Rust => rust::shape(ty),
        Language::Go => go::shape(ty),
        Language::Python => python::shape(ty),
        Language::TypeScript => typescript::shape(ty),
    }
}

/// What code at `node`, under `above` (its parent last), does with what it names.
pub(super) fn access(language: Option<Language>, node: &Node, above: &[&Node]) -> Access {
    match language {
        Some(Language::Rust) => rust::access(node, above),
        Some(Language::Go) => go::access(node, above),
        Some(Language::Python) => python::access(node, above),
        Some(Language::TypeScript) => typescript::access(node, above),
        None => Access::CopyOrRead,
    }
}

/// What `def`'s body, in `language`, says of it.
pub(super) fn body<'w>(language: Option<Language>, def: &'w Def) -> Body<'w> {
    match language {
        Some(Language::Rust) => rust::body(def),
        Some(Language::Go) => go::body(def),
        Some(Language::Python) => python::body(def),
        Some(Language::TypeScript) => typescript::body(def),
        None => Body::default(),
    }
}

/// What the value `node` is, as a receiver of a member.
pub(super) fn receiver<'w>(
    language: Option<Language>,
    def: Option<&Def>,
    node: &'w Node,
) -> Receiver<'w> {
    match language {
        Some(Language::Rust) => rust::receiver(def, node),
        Some(Language::Go) => go::receiver(def, node),
        Some(Language::Python) => python::receiver(node),
        Some(Language::TypeScript) => typescript::receiver(node),
        None => Receiver::Unknown,
    }
}

/// Whether a node with a symbol, under `above`, uses what it names. A
/// Python or TypeScript name a member is read from does not: the member
/// does.
pub(super) fn is_use(language: Option<Language>, node: &Node, above: &[&Node]) -> bool {
    !matches!(language, Some(Language::Python | Language::TypeScript))
        || node.kind != Kind::Name
        || !above
            .last()
            .is_some_and(|parent| parent.kind == Kind::Field && first_of(parent, node))
}

/// Whether a member access that names nothing counts as one no producer
/// placed. A Python attribute read from an element, as in `xs[0].name`, is
/// not one: Python's reading of a chain stops at an element. Nor is a call
/// of a TypeScript module's member through `import * as`.
pub(super) fn counts_unplaced(language: Option<Language>, node: &Node, above: &[&Node]) -> bool {
    match language {
        Some(Language::Python) => python::is_placed(node),
        Some(Language::TypeScript) => typescript::is_placed(node, above),
        _ => true,
    }
}

/// The members a type reads through a query, as accesses naming nothing.
pub(super) fn queried_members(language: Option<Language>, ty: &Type) -> Vec<&str> {
    match language {
        Some(Language::TypeScript) => typescript::queried_members(ty),
        _ => Vec::new(),
    }
}

/// Whether a method is a Python property's setter.
pub(super) fn is_setter(language: Option<Language>, def: &Def) -> bool {
    language == Some(Language::Python) && python::is_setter(def)
}

/// Whether a field of type `ty` holds nothing: a marker plays no part.
pub(super) fn holds_nothing(language: Option<Language>, ty: &Type) -> bool {
    language == Some(Language::Rust) && rust::holds_nothing(ty)
}

/// Whether returning a field of `ty` hands out a reference to what the field
/// keeps, rather than a copy of its value.
pub(super) fn is_reference_field(language: Option<Language>, ty: &Shape) -> bool {
    match language {
        Some(Language::TypeScript | Language::Python) => !is_plain_data(ty),
        Some(Language::Go) => {
            ty.mut_ref
                || matches!(
                    ty.path.last().map(String::as_str),
                    Some("slice" | "Map" | "chan")
                )
        }
        Some(Language::Rust) | None => false,
    }
}

/// Every node in `node`, each with what holds it, its parent last, in the
/// order they are written.
pub(super) fn walk<'w>(node: &'w Node, visit: &mut impl FnMut(&'w Node, &[&'w Node])) {
    fn go<'w>(
        node: &'w Node,
        above: &mut Vec<&'w Node>,
        visit: &mut impl FnMut(&'w Node, &[&'w Node]),
    ) {
        visit(node, above);
        above.push(node);
        for child in &node.children {
            go(child, above, visit);
        }
        above.pop();
    }
    go(node, &mut Vec::new(), visit);
}

/// Whether `node`, under `above`, is what a call calls.
pub(super) fn is_callee(node: &Node, above: &[&Node]) -> bool {
    above.last().is_some_and(|parent| {
        parent.kind == Kind::Call
            && parent
                .children
                .first()
                .is_some_and(|first| std::ptr::eq(first, node))
    })
}

/// Whether `node` is the first child of `parent`.
fn first_of(parent: &Node, node: &Node) -> bool {
    parent
        .children
        .first()
        .is_some_and(|first| std::ptr::eq(first, node))
}

/// Types whose values are plain data: a borrow of one reads a value, no matter
/// how the owning struct keeps it.
const PLAIN_DATA: [&str; 59] = [
    "bool",
    "char",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "isize",
    "usize",
    "f32",
    "f64",
    "str",
    "String",
    "Path",
    "PathBuf",
    "OsStr",
    "OsString",
    "CStr",
    "CString",
    "Ipv4Addr",
    "Ipv6Addr",
    "IpAddr",
    "SocketAddr",
    "Duration",
    "SystemTime",
    "Instant",
    "number",
    "string",
    "boolean",
    "bigint",
    "symbol",
    "Date",
    "RegExp",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "byte",
    "rune",
    "bytes",
    "None",
    "Decimal",
];

/// Scalar primitives: a non-mutating method call on one cannot reach into more
/// than its own value.
const SCALARS: [&str; 41] = [
    "bool",
    "char",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "isize",
    "usize",
    "f32",
    "f64",
    "number",
    "string",
    "boolean",
    "bigint",
    "symbol",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "byte",
    "rune",
    "str",
    "bytes",
];

/// Whether `ty` holds only plain data (numbers, text, bytes, optionally inside
/// `Option`/`Box`/`Vec`, arrays, slices, or tuples of plain data).
pub(super) fn is_plain_data(ty: &Shape) -> bool {
    if ty.path.is_empty() {
        return ty.args.iter().all(is_plain_data);
    }
    let Some(name) = ty.path.last().map(String::as_str) else {
        return false;
    };
    if matches!(name, "Option" | "Optional" | "Box" | "Vec") && ty.args.len() == 1 {
        return is_plain_data(&ty.args[0]);
    }
    ty.args.is_empty() && PLAIN_DATA.contains(&name)
}

/// Whether `ty` is a bare scalar primitive (not wrapped in `Option`, `Box`,
/// `Vec`, etc.), so a non-mutating method call cannot reach past its value.
pub(super) fn is_scalar(ty: &Shape) -> bool {
    !ty.shared_ref
        && !ty.mut_ref
        && ty.args.is_empty()
        && ty
            .path
            .last()
            .is_some_and(|name| SCALARS.contains(&name.as_str()))
}
