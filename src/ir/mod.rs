//! The IR: what a producer knows of a workspace, which the lints run on
//! without the source. `docs/ir.md` is its specification; this module is that
//! document as types, with a validator ([`validate`]), the encoding a file
//! holds it in ([`write`], [`read`]), and, for tests, a printer of the
//! indented notation the document writes.
//!
//! It holds facts about the program and never a lint's answer, and it
//! depends on nothing else in the crate: anyone can produce it.

mod json;
#[cfg(test)]
mod print;
mod types;
mod validate;

pub use json::{read, write};
#[cfg(test)]
pub use print::print;
pub use types::{Form, Passing, Sharing};
pub use validate::validate;

/// The version of the format this module reads and writes.
pub const VERSION: u32 = 0;

/// A string that names one definition. Two symbols are compared and never
/// taken apart.
pub type Symbol = String;

/// Everything one producer wrote of a workspace.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Workspace {
    pub version: u32,
    /// The program that wrote it.
    pub producer: String,
    pub files: Vec<File>,
    /// Every definition, each with its body.
    pub defs: Vec<Def>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct File {
    /// Relative to the workspace's root, `/`-separated.
    pub path: String,
    /// Every line of its text, blank and comment lines too.
    pub lines: usize,
    /// The module or package it belongs to.
    pub module: Symbol,
    /// It is test code.
    pub test: bool,
    /// It is a benchmark's, which times what it runs as its work.
    pub bench: bool,
    /// What is written in it outside any def and any module written inside
    /// it: statements at the top of a script, macros among its items.
    pub body: Option<Node>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DefKind {
    Package,
    Module,
    /// A struct, enum, union, class, interface, trait or type alias.
    Type,
    Impl,
    Function,
    Field,
    Variant,
    /// A constant, a static or a variable of a module.
    Constant,
}

impl DefKind {
    pub fn name(self) -> &'static str {
        match self {
            DefKind::Package => "package",
            DefKind::Module => "module",
            DefKind::Type => "type",
            DefKind::Impl => "impl",
            DefKind::Function => "function",
            DefKind::Field => "field",
            DefKind::Variant => "variant",
            DefKind::Constant => "constant",
        }
    }

    pub fn parse(name: &str) -> Option<DefKind> {
        Some(match name {
            "package" => DefKind::Package,
            "module" => DefKind::Module,
            "type" => DefKind::Type,
            "impl" => DefKind::Impl,
            "function" => DefKind::Function,
            "field" => DefKind::Field,
            "variant" => DefKind::Variant,
            "constant" => DefKind::Constant,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Def {
    pub symbol: Symbol,
    pub kind: DefKind,
    /// How its module writes it: `Ready`, `Ready::new`, `<Ready as Display>::fmt`.
    pub name: String,
    /// The module or package it is written in; for a package, the package
    /// whose directory holds it.
    pub inside: Option<Symbol>,
    /// What it is written for: a type, for its fields, variants and methods,
    /// wherever they are written; a variant, for its fields.
    pub of: Option<Symbol>,
    /// Where it is written: a path of [`Workspace::files`], and a line.
    pub file: Option<String>,
    pub line: u32,
    /// For a package: the language it and everything in it is written in.
    pub language: Option<String>,
    /// It is test code, and so is everything in it.
    pub test: bool,
    /// The language lets code outside its module or type name it.
    pub exported: bool,
    /// For a function: the trait or interface it is written to satisfy.
    pub implements: Option<Type>,
    /// A field's or constant's type, a function's return type, the type an
    /// `impl` block is for, what a type alias stands for.
    pub ty: Option<Type>,
    /// A function's parameters in order; a receiver is the first.
    pub params: Vec<Param>,
    /// The types its generic parameters, its bounds and its `where` clause
    /// name, and the supertypes a type is written to extend.
    pub bounds: Vec<Type>,
    /// The attributes or decorators written on it.
    pub annotations: Vec<Node>,
    /// The operation of a property that this function implements.
    pub property: Option<Property>,
    /// The representation of an instance of this type.
    pub instances: Option<Sharing>,
    /// What is written in it and in no def inside it. `None`: not read.
    pub body: Option<Node>,
}

impl Def {
    /// A def with nothing but what every def has.
    pub fn new(symbol: impl Into<Symbol>, kind: DefKind, name: impl Into<String>) -> Def {
        Def {
            symbol: symbol.into(),
            kind,
            name: name.into(),
            inside: None,
            of: None,
            file: None,
            line: 0,
            language: None,
            test: false,
            exported: false,
            implements: None,
            ty: None,
            params: Vec::new(),
            bounds: Vec::new(),
            annotations: Vec::new(),
            property: None,
            instances: None,
            body: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Property {
    Getter,
    Setter,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub ty: Option<Type>,
    /// The receiver: `self`, `this`, a Go method's.
    pub receiver: bool,
    /// How the parameter receives its value, when known.
    pub passing: Option<Passing>,
    /// The value it takes when a call gives none, as code.
    pub default: Option<Node>,
}

/// A type as it is written, with what the producer knows of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Type {
    pub name: String,
    pub symbol: Option<Symbol>,
    pub args: Vec<Type>,
    pub line: u32,
    pub form: Option<Form>,
    pub sharing: Option<Sharing>,
    /// The expression whose type this type queries.
    pub query: Option<Box<Node>>,
}

impl Type {
    pub fn new(name: impl Into<String>, line: u32) -> Type {
        Type {
            name: name.into(),
            symbol: None,
            args: Vec::new(),
            line,
            form: None,
            sharing: None,
            query: None,
        }
    }

    pub fn formed(mut self, form: Form) -> Type {
        self.form = Some(form);
        self
    }

    pub fn shared(mut self, sharing: Sharing) -> Type {
        self.sharing = Some(sharing);
        self
    }

    /// It and every type inside it, outermost first.
    pub fn walk(&self) -> Vec<&Type> {
        let mut all = vec![self];
        let mut at = 0;
        while let Some(ty) = all.get(at) {
            all.extend(ty.args.iter());
            at += 1;
        }
        all
    }
}

/// How a name qualifies a member in a qualified use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Qualifier {
    Import,
    Namespace,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub kind: Kind,
    pub line: u32,
    /// The text the source writes for it: an identifier, a path, an
    /// operator, a literal.
    pub name: Option<String>,
    /// What `name` stands for, when the producer is sure.
    pub symbol: Option<Symbol>,
    /// For a `let`, and a Python `assign` or `annotated`: the type written
    /// on it; for a TypeScript `call`, the type arguments it is given; for a
    /// TypeScript `closure`, what it returns; for a TypeScript `other` that
    /// casts or holds types, those types.
    pub ty: Option<Type>,
    pub qualifier: Option<Qualifier>,
    pub children: Vec<Node>,
}

impl Node {
    pub fn new(kind: Kind, line: u32) -> Node {
        Node {
            kind,
            line,
            name: None,
            symbol: None,
            ty: None,
            qualifier: None,
            children: Vec::new(),
        }
    }

    pub fn named(kind: Kind, line: u32, name: impl Into<String>) -> Node {
        Node {
            name: Some(name.into()),
            ..Node::new(kind, line)
        }
    }

    pub fn with(mut self, children: Vec<Node>) -> Node {
        self.children = children;
        self
    }

    /// The value inside grouping syntax, or the lowered parts of malformed syntax.
    pub fn ungroup(line: u32, parts: Vec<Node>) -> Node {
        match <[Node; 1]>::try_from(parts) {
            Ok([value]) => value,
            Err(parts) => Node::new(Kind::Other, line).with(parts),
        }
    }

    /// Names bound together, with their source value written once.
    pub fn binding(line: u32, pattern: Vec<Node>, mut value: Vec<Node>) -> Node {
        value.push(Node::new(Kind::Group, line).with(pattern));
        Node::new(Kind::Bind, line).with(value)
    }

    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }
}

/// What a node is. A reader takes a kind it does not know for `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A def named by its path; its children are the type arguments written
    /// on the path, each a `Name`.
    Name,
    /// A local, a parameter or the receiver.
    Local,
    Lit,
    /// A string with expressions to fill.
    Template,
    /// A member of a value: a field, or a method named to be called. Its
    /// child is the value.
    Field,
    /// An element of a value: the value, then the index.
    Index,
    /// An element reached through the value's indexing protocol.
    Lookup,
    /// What is called, then the arguments.
    Call,
    /// A value made by naming its type and its fields: an `Init` for each.
    New,
    /// One field of a `New`: its value.
    Init,
    /// A write: where to, then what, when the value is explicit.
    Assign,
    /// A declaration of a place, with no value given.
    Declare,
    /// A removal: the place removed.
    Remove,
    /// Places or values supplied together, for a write or a return.
    Group,
    /// A borrow, `&` or `&mut`, of the place.
    Ref,
    /// A writable address taken of a place.
    Address,
    /// The place reached through a pointer or reference.
    Deref,
    /// A value extracted or an error returned to the caller.
    Propagate,
    /// A value obtained after waiting for its computation.
    Await,
    /// A subrange: the value, then the bounds that were written.
    Slice,
    /// A type assertion that leaves the runtime value unchanged.
    View,
    /// A value expanded into several arguments or elements.
    Spread,
    /// A local bound, to its value if it is given one.
    Let,
    /// A binding pattern: the value when given, then a group of bindings.
    Bind,
    Return,
    /// Parts that run in order, in one scope.
    Block,
    /// What is tested, then each arm, one of which runs.
    Branch,
    /// What it runs over, then its body, which runs any number of times.
    Loop,
    /// A function written in place: a `Let` for each parameter, then its body.
    Closure,
    /// Something worked out from its parts: an operator, a comparison, a macro.
    Op,
    /// Anything else, holding its parts.
    Other,
}

impl Kind {
    pub const ALL: [Kind; 31] = [
        Kind::Name,
        Kind::Local,
        Kind::Lit,
        Kind::Template,
        Kind::Field,
        Kind::Index,
        Kind::Lookup,
        Kind::Call,
        Kind::New,
        Kind::Init,
        Kind::Assign,
        Kind::Ref,
        Kind::Let,
        Kind::Return,
        Kind::Block,
        Kind::Branch,
        Kind::Loop,
        Kind::Closure,
        Kind::Op,
        Kind::Declare,
        Kind::Remove,
        Kind::Group,
        Kind::Address,
        Kind::Deref,
        Kind::Propagate,
        Kind::Await,
        Kind::Slice,
        Kind::View,
        Kind::Spread,
        Kind::Bind,
        Kind::Other,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Name => "name",
            Kind::Local => "local",
            Kind::Lit => "lit",
            Kind::Template => "template",
            Kind::Field => "field",
            Kind::Index => "index",
            Kind::Lookup => "lookup",
            Kind::Call => "call",
            Kind::New => "new",
            Kind::Init => "init",
            Kind::Assign => "assign",
            Kind::Ref => "ref",
            Kind::Let => "let",
            Kind::Return => "return",
            Kind::Block => "block",
            Kind::Branch => "branch",
            Kind::Loop => "loop",
            Kind::Closure => "closure",
            Kind::Op => "op",
            Kind::Declare => "declare",
            Kind::Remove => "remove",
            Kind::Group => "group",
            Kind::Address => "address",
            Kind::Deref => "deref",
            Kind::Propagate => "propagate",
            Kind::Await => "await",
            Kind::Slice => "slice",
            Kind::View => "view",
            Kind::Spread => "spread",
            Kind::Bind => "bind",
            Kind::Other => "other",
        }
    }

    /// The kind `name` names; `Other` for one this reader does not know.
    pub fn parse(name: &str) -> Kind {
        Kind::ALL
            .into_iter()
            .find(|kind| kind.name() == name)
            .unwrap_or(Kind::Other)
    }
}

#[cfg(test)]
mod tests;
