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
    /// What lies outside the workspace and gives the file every name it
    /// holds, as its language names it: `java.time` for `import java.time.*`.
    pub globs: Vec<Symbol>,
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
    /// For a function: it makes a new value of the type it is written for,
    /// which its receiver, if it has one, is while it runs.
    pub constructor: bool,
    /// For a function: the trait or interface it is written to satisfy.
    pub implements: Option<Type>,
    /// A field's or constant's type, a function's return type, the type an
    /// `impl` block is for, what a type alias stands for.
    pub ty: Option<Type>,
    /// A function's parameters in order; a receiver is the first.
    pub params: Vec<Param>,
    /// The types its generic parameters, its bounds and its `where` clause
    /// name, the supertypes a type is written to extend, and the exceptions
    /// a function is written to throw.
    pub bounds: Vec<Type>,
    /// The attributes or decorators written on it.
    pub annotations: Vec<Node>,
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
            constructor: false,
            implements: None,
            ty: None,
            params: Vec::new(),
            bounds: Vec::new(),
            annotations: Vec::new(),
            instances: None,
            body: None,
        }
    }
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

impl Param {
    /// Whether its type is a reference to read through.
    pub fn is_reference(&self) -> bool {
        let form = self.ty.as_ref().and_then(|ty| ty.form);
        form == Some(Form::Reference)
    }
}

/// The last name of a path written with `::`.
pub fn last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// Whether a type of this name is declared somewhere, unlike `[]`, `*` and
/// what is made of other types where it is written, as Go's `map` is.
pub fn is_declared_name(name: &str) -> bool {
    let made = matches!(name, "map" | "chan" | "fn" | "struct" | "interface");
    !made
        && name.starts_with(|first: char| first.is_alphabetic() || first == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

impl Type {
    /// Whether it is a reference or a pointer.
    pub fn points(&self) -> bool {
        matches!(
            self.form,
            Some(Form::Reference | Form::MutableReference | Form::Pointer)
        )
    }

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

    /// The types it is applied to, without its lifetimes.
    pub fn held(&self) -> impl Iterator<Item = &Type> {
        let types = self.args.iter();
        types.filter(|arg| arg.form != Some(Form::Lifetime))
    }

    /// Whether it is one name, and not a path or applied to something.
    pub fn is_bare(&self) -> bool {
        !self.name.contains('.') && self.args.is_empty()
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
    /// For a `let`: it is declared so that the code after it may change it.
    pub mutable: bool,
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
            mutable: false,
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

    /// A node of `kind` named `name`, holding `children`.
    pub fn tree(kind: Kind, line: u32, name: &str, children: Vec<Node>) -> Node {
        Node::named(kind, line, name).with(children)
    }

    pub fn block(line: u32, parts: Vec<Node>) -> Node {
        Node::new(Kind::Block, line).with(parts)
    }

    /// What `parts` are as one node: the only one, or a block of them.
    pub fn joined(line: u32, parts: Vec<Node>) -> Node {
        match <[Node; 1]>::try_from(parts) {
            Ok([only]) => only,
            Err(parts) => Node::block(line, parts),
        }
    }

    /// `parts`, or an empty block where there are none: what is run is there
    /// though it does nothing.
    pub fn or_nothing(line: u32, parts: Vec<Node>) -> Vec<Node> {
        match parts.is_empty() {
            true => vec![Node::new(Kind::Block, line)],
            false => parts,
        }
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

    /// What stands where a part is left out before another that is written:
    /// the start of `..end`, or an element that a pattern does not name.
    pub fn left_out(line: u32) -> Node {
        Node::named(Kind::Other, line, "_")
    }

    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }

    /// Whether it is the first part of the node right above it, one of `kind`:
    /// what a `call` calls, what a `field` is read from.
    pub fn leads(&self, above: &[&Node], kind: Kind) -> bool {
        above
            .last()
            .is_some_and(|parent| parent.kind == kind && self.is_first_of(parent))
    }

    /// Whether it is the first part of `parent`.
    pub fn is_first_of(&self, parent: &Node) -> bool {
        let first = parent.children.first();
        first.is_some_and(|first| std::ptr::eq(first, self))
    }

    /// The local it is written on, when that is its first part.
    pub fn on_local(&self) -> Option<&Node> {
        let first = self.children.first()?;
        (first.kind == Kind::Local).then_some(first)
    }

    /// The pattern and the body of an arm that tests a pattern.
    pub fn as_arm(&self) -> Option<(&[Node], &Node)> {
        let is_arm = self.kind == Kind::Other && self.name() == "arm";
        let (body, pattern) = self.children.split_last()?;
        is_arm.then_some((pattern, body))
    }
}

/// What a node is. A reader takes a kind it does not know for `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A def named by its path; its children are the type arguments written
    /// on the path, each a `Name`, or a `Lit` for a constant.
    Name,
    /// A local, a parameter or the receiver.
    Local,
    /// A literal. A string with expressions to fill holds them.
    Lit,
    /// A member of a value: a field, or a method named to be called. Its
    /// child is the value.
    Field,
    /// An element or a subrange of a value: the value, then the index or
    /// the bounds that were written.
    Index,
    /// What is called, then the arguments.
    Call,
    /// A value made by naming its type and its fields: an `Init` for each.
    New,
    /// One field of a `New`: its value.
    Init,
    /// A write: where to, then what, when a value is given. A place
    /// declared without a value and a place removed are writes of none.
    Assign,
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
    pub const ALL: [Kind; 26] = [
        Kind::Name,
        Kind::Local,
        Kind::Lit,
        Kind::Field,
        Kind::Index,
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
        Kind::Group,
        Kind::Address,
        Kind::Deref,
        Kind::Propagate,
        Kind::Await,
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
            Kind::Field => "field",
            Kind::Index => "index",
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
            Kind::Group => "group",
            Kind::Address => "address",
            Kind::Deref => "deref",
            Kind::Propagate => "propagate",
            Kind::Await => "await",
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
