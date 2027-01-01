//! One file as a language's lowering leaves it, before its names are bound:
//! its defs with their IR, its imports, its inline modules, and what each
//! function binds its locals to. Nothing here leaves the producer but the IR
//! the defs carry; the rest is what binding names takes.
//!
//! A lowering writes no symbol. Where it wants one, on a node or a type that
//! names something, it writes [`ASK`] instead, and binding puts the symbol
//! there, or nothing when it finds none. What names nothing a reader of the
//! language would look up, such as a binding a pattern makes, asks nothing.

use crate::ir;
use crate::language::Language;
use crate::tree::NodeId;

/// The symbol a lowering writes where it asks binding for one. No symbol is
/// empty, so this one never reaches the IR.
pub const ASK: &str = "";

/// [`ASK`], as a node's or a type's symbol.
pub fn ask() -> Option<ir::Symbol> {
    Some(ASK.to_owned())
}

/// Whether a node or a type asks to be bound.
pub fn asks(symbol: Option<&ir::Symbol>) -> bool {
    symbol.is_some_and(|symbol| symbol == ASK)
}

/// `ty` with nothing in it asking to be bound: the type of a second name, or
/// of a second def, that the code writes once.
pub fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}

/// The type of each name that a declaration of several gives `ty`, without
/// end: what the code writes once asks to be bound once.
pub fn shared(ty: Option<ir::Type>) -> impl Iterator<Item = Option<ir::Type>> {
    std::iter::successors(Some(ty), |ty| Some(ty.clone().map(unasked)))
}

/// Which module of a file something is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Scope {
    /// The file's own module.
    #[default]
    File,
    /// The inline module of this index of [`Lowered::inline_modules`].
    Inline(usize),
}

#[derive(Debug)]
pub struct Lowered {
    /// Relative to the workspace's root, `/`-separated.
    pub path: String,
    pub module: NodeId,
    pub language: Language,
    pub test: bool,
    pub lines: usize,
    pub inline_modules: Vec<InlineModule>,
    pub imports: Vec<Import>,
    /// Local declarations exported under another name: `(local, exported)`.
    pub export_aliases: Vec<(String, String)>,
    pub decls: Vec<Decl>,
    /// What is written in each module of the file outside any def.
    pub bodies: Vec<(Scope, ir::Node)>,
    /// The decls whose written type or value does not say what using them
    /// gives: a function whose return type names a type parameter, which
    /// each call fills in, and a property delegated with `by`, whose value
    /// is the delegate and not what it holds.
    pub opaque: Vec<usize>,
}

impl Lowered {
    pub fn new(
        path: &str,
        module: NodeId,
        language: Language,
        test: bool,
        lines: usize,
    ) -> Lowered {
        Lowered {
            path: path.to_owned(),
            module,
            language,
            test,
            lines,
            inline_modules: Vec::new(),
            imports: Vec::new(),
            export_aliases: Vec::new(),
            decls: Vec::new(),
            bodies: Vec::new(),
            opaque: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub struct InlineModule {
    pub parent: Scope,
    pub name: String,
    pub test: bool,
    pub line: u32,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub scope: Scope,
    /// The path's segments as the language writes them: `["crate", "kinds", "Kind"]`.
    pub path: Vec<String>,
    /// The module specifier as written, for a language that resolves paths
    /// through a resolver rather than a module tree: `"./ring"`.
    pub specifier: Option<String>,
    pub kind: ImportKind,
    /// `pub use ...`, `export ... from '...'`.
    pub reexport: bool,
}

impl Import {
    /// The one name that it binds.
    pub fn binds(&self) -> Option<&str> {
        match &self.kind {
            ImportKind::Named { name, alias } => Some(alias.as_deref().unwrap_or(name)),
            ImportKind::Namespace { alias } | ImportKind::Default { alias } => Some(alias),
            ImportKind::Glob | ImportKind::SideEffect | ImportKind::Include { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportKind {
    /// A textual include, visible starting at this index in the file's declarations.
    Include { position: usize },
    /// `use a::b::Foo as Bar`, `import { Foo as Bar } from './b'`.
    Named { name: String, alias: Option<String> },
    /// `import Foo from './b'`.
    Default { alias: String },
    /// `use a::b as ns`, `import * as ns from './b'`.
    Namespace { alias: String },
    /// `use a::b::*`, `export * from './a'`.
    Glob,
    /// `import './setup'`, `import _ "embed"`.
    SideEffect,
}

/// A definition, with what its lowering knows before names are bound.
#[derive(Debug)]
pub struct Decl {
    pub scope: Scope,
    /// The declaration in this file it is written in and belongs to: a type
    /// for its fields, an `impl` block for its items, a variant for its fields.
    pub parent: Option<usize>,
    /// Its name as written, bare: `Queue`, `push`, `items`.
    pub name: String,
    /// Parameter types and method qualifiers that identify a redeclaration.
    pub signature: Option<String>,
    /// Exported as the module's default (TypeScript).
    pub default_export: bool,
    /// Visible across its enclosing package without an explicit import (Swift `internal`/`package`/`public`/`open`).
    pub package_visible: bool,
    /// An `impl` block of a trait, or a function in one.
    pub trait_impl: bool,
    /// The def, with its name bare and nothing bound: its symbol, `in`, `of`
    /// and the symbols its IR carries are the binding's to write.
    pub def: ir::Def,
    /// What the function binds its locals to, in order.
    pub bindings: Vec<Binding>,
    /// The types a Java or Kotlin type extends and implements, whose
    /// members it has as its own when it does not declare them.
    pub supertypes: Vec<ir::Type>,
    /// A Java or Kotlin function one of whose parameters takes any number
    /// of arguments: `Item... items`, `vararg items: Item`.
    pub variadic: bool,
}

/// A local of a function, and what gives it its value.
#[derive(Debug, Clone)]
pub struct Binding {
    pub name: String,
    pub declared: Option<ir::Type>,
    pub init: Option<Init>,
}

#[derive(Debug, Clone)]
pub enum Init {
    /// The value an expression evaluates to.
    Value(ir::Node),
    /// Element `index` of the tuple a call returns: `let (a, b) = f()`.
    TupleElement { call: ir::Node, index: usize },
    /// The field `name` of the struct or variant `path` a pattern takes apart: `Q { items, .. }`.
    Field { path: Vec<String>, name: String },
    /// Payload `index` of a tuple variant: `Kind::Ready(v) => ..`.
    VariantPayload { path: Vec<String>, index: usize },
}
