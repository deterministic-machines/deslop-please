//! What deslop-please works out from the IR: everything a lint asks that the
//! IR does not say. The IR says what a program is; this layer reads, once for
//! every language, which of its names refer to what ([`Reference`]), which
//! uses only read a value (`copies`), which functions only wrap others
//! ([`Wrapper`]), which fields code outside their type may reach
//! (`may_escape`), and which tests use the real clock ([`ClockUse`]).
//!
//! What decides an answer and depends on the language, such as which methods
//! change what they are called on, is a table here, keyed by language and
//! looked up by a node's name, so it works on what a producer could not
//! resolve.

mod access;
mod clock;
mod code;
mod escape;
mod fresh;
mod items;
mod lang;
mod names;
mod repeat;
mod restate;
mod wrappers;

use std::collections::HashMap;

use crate::ir;

pub use crate::language::Language;
pub use crate::tree::{NodeId, NodeKind, Tree};

/// A workspace as the lints read it.
#[derive(Debug, Default)]
pub struct Program {
    pub tree: Tree,
    /// By [`FileId`].
    pub files: Vec<File>,
    /// By [`ItemId`].
    pub items: Vec<Item>,
    pub references: Vec<Reference>,
    /// What each wrapper hands on. No chain of forwarders loops.
    pub wrappers: HashMap<ItemId, Wrapper>,
    /// Every call in test code that waits on the real clock or reads it.
    pub clock_uses: Vec<ClockUse>,
    /// Every piece of work a function does again on what it did it on.
    pub repetitions: Vec<Repetition>,
    /// Everything that several functions each write out.
    pub restatements: Vec<Restatement>,
}

impl Program {
    /// The type that `item` is declared in.
    pub fn type_around(&self, item: ItemId) -> Option<ItemId> {
        let parent = self.items[item.index()].parent?;
        (self.items[parent.index()].kind == ItemKind::Type).then_some(parent)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(u32);

#[derive(Debug)]
pub struct File {
    /// Relative to the workspace's root, `/`-separated.
    pub path: String,
    pub module: NodeId,
    pub test: bool,
    /// Every line of its text, blank and comment lines too.
    pub lines: usize,
}

/// A def, as the lints see it.
#[derive(Debug)]
pub struct Item {
    /// How its module writes it: `Ready`, `Ready::new`, `<u64 as Display>::fmt`.
    pub name: String,
    /// The module it is written in.
    pub owner: NodeId,
    /// The module it is, for a module or a package.
    pub module: Option<NodeId>,
    pub file: Option<FileId>,
    pub kind: ItemKind,
    /// What it is written for: its def's `of`.
    pub parent: Option<ItemId>,
    /// A function written to satisfy a trait or an interface.
    pub trait_impl: bool,
    /// A function whose first parameter is a receiver.
    pub takes_self: bool,
    /// A function that makes a new value of the type it is written for.
    pub constructor: bool,
    /// A field of a marker type, `PhantomData` or `PhantomPinned`, which
    /// holds nothing.
    pub holds_nothing: bool,
    /// A field code outside its type may reach without this analysis seeing
    /// it: one the language lets outsiders name, or one whose name an access
    /// it could not place uses. It can be reported as a leak, but does not
    /// count as kept.
    pub may_escape: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// A module or a package.
    Module,
    /// A struct, enum, union, trait, class, interface, or type alias.
    Type,
    /// An `impl` block, which code names as `Self`.
    Impl,
    Function,
    Field,
    Variant,
    /// A constant, a static, or a variable of a module.
    Constant,
}

/// A node or a type that names a def of the workspace.
#[derive(Debug)]
pub struct Reference {
    pub file: FileId,
    pub line: u32,
    /// The module it is written in.
    pub from: NodeId,
    /// The def whose code holds it; `None` outside any, and in an `impl`
    /// block's header.
    pub holder: Option<ItemId>,
    pub item: ItemId,
    /// For a field: the code only reads its value. It takes a copy, or it
    /// borrows plain data to read, or calls a method on a number or on an
    /// enum's constant; it neither writes the field nor reaches into it. For
    /// a call of an accessor, directly or through forwarders: the code reads
    /// so what it lends.
    pub copies: bool,
    /// For a field: the code reaches it through a local its Go function made
    /// a new value of the field's type for and returns, as a constructor does.
    pub fresh: bool,
    pub test: bool,
}

/// A call in test code that waits for real time to pass or reads the real
/// clock: one of the language's own, outside the workspace, with no fake
/// clock put in its place.
#[derive(Debug)]
pub struct ClockUse {
    pub file: FileId,
    pub line: u32,
    /// The def whose code holds it; `None` outside any.
    pub holder: Option<ItemId>,
    /// What it calls, as its language names it: `std::thread::sleep`,
    /// `time.Sleep`, `Date.now`.
    pub call: &'static str,
}

/// A function that adds nothing of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrapper {
    /// Calls `target` and nothing else, passing its parameters on.
    /// `fields`: the fields of its receiver it calls that function on.
    Forwarder { target: ItemId, fields: Vec<ItemId> },
    /// Hands out or overwrites fields of its receiver, computing nothing:
    /// `lent` are those it lends or overwrites, `copied` those whose values
    /// it only hands out. `to_read`: it takes `&self` and overwrites nothing,
    /// so what it lends can only be read, and code that calls it does with
    /// the fields what it does with the call.
    Accessor {
        lent: Vec<ItemId>,
        copied: Vec<ItemId>,
        to_read: bool,
    },
}

/// Work that one path through a function does twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repetition {
    pub caller: ItemId,
    /// The function that does the work.
    pub work: ItemId,
    /// What it works on both times, as the caller writes it.
    pub inputs: Vec<String>,
    pub first: Route,
    pub again: Route,
}

/// What several functions each write out, though one of their own could say
/// it for all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restatement {
    /// What it is, as one of them writes it.
    pub says: String,
    /// The same with a letter for each local, whatever they call it.
    pub key: String,
    /// The functions that do just that, each with the line it is on.
    pub named: Vec<(ItemId, u32)>,
    /// The others.
    pub written: Vec<(ItemId, u32)>,
}

/// How a function comes to run another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    /// The line of its call.
    pub line: u32,
    /// The function it calls instead, and the line at which that one calls
    /// the other.
    pub through: Option<(ItemId, u32)>,
}

impl FileId {
    pub fn new(index: usize) -> FileId {
        FileId(u32::try_from(index).expect("fewer than 2^32 files"))
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl ItemId {
    pub fn new(index: usize) -> ItemId {
        ItemId(u32::try_from(index).expect("fewer than 2^32 items"))
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Everything the lints read of `workspace`.
pub fn analyze(workspace: &ir::Workspace) -> Program {
    let (mut program, index) = items::build(workspace);
    let code = code::Code::new(workspace, &program, index);
    let (references, accesses) = code.references(&program);
    program.references = references;
    program.wrappers = wrappers::find(&program, &code);
    wrappers::relax(&mut program, &code, &accesses);
    escape::mark(&mut program, &code);
    program.clock_uses = clock::uses(&program, &code);
    program.repetitions = repeat::find(&code);
    program.restatements = restate::find(&program, &code);
    program
}

#[cfg(test)]
pub mod tests;
