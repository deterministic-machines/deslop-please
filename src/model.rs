//! The plain model the graph is built from: the hierarchy of packages and
//! modules ([`Tree`]), the workspace's files, the items they define and what
//! each is written for, every reference from code to an item outside import
//! declarations, the functions that only wrap others, and the calls by which
//! tests use the real clock.

use std::collections::HashMap;

/// The source language a file is written in: the frontend that reads it and
/// the model it fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    TypeScript,
    Go,
    Python,
}

impl Language {
    /// The language `name` writes: its name, or the alias a flag or a file
    /// extension uses.
    pub fn parse(name: &str) -> Option<Language> {
        match name.to_ascii_lowercase().as_str() {
            "rust" | "rs" => Some(Language::Rust),
            "typescript" | "ts" | "javascript" | "js" => Some(Language::TypeScript),
            "go" | "golang" => Some(Language::Go),
            "python" | "py" => Some(Language::Python),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::TypeScript => "typescript",
            Language::Go => "go",
            Language::Python => "python",
        }
    }

    /// What a module's path puts between its levels: `my_crate::kinds`,
    /// `app/src/queue`, `app.queue`.
    pub fn separator(self) -> &'static str {
        match self {
            Language::Rust => "::",
            Language::TypeScript | Language::Go => "/",
            Language::Python => ".",
        }
    }

    /// Whether values of the language are references to objects, so that
    /// passing one on hands out the object itself. Rust and Go pass structs
    /// by value (Go reference types — pointers, slices, maps, channels — are
    /// handled explicitly).
    pub fn objects_passed_by_ref(self) -> bool {
        match self {
            Language::Rust | Language::Go => false,
            Language::TypeScript | Language::Python => true,
        }
    }
}

/// The hierarchy: the workspace, its packages, each inside the package whose
/// directory holds it, and their modules. A package's node is its crate's root
/// module. A directory that is not a package is not a level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeKind {
    Workspace,
    Package,
    Module,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub name: String,
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub depth: u32,
    /// Test code, and so is everything inside it (`Tree::is_test`).
    pub test: bool,
    /// The language it and its modules are written in. The workspace has
    /// none of its own.
    pub language: Option<Language>,
}

#[derive(Debug, Clone)]
pub struct Tree {
    nodes: Vec<Node>,
    children: HashMap<(NodeId, NodeKind, String), NodeId>,
}

impl Default for Tree {
    fn default() -> Self {
        Tree::new()
    }
}

impl Tree {
    /// A tree with only the workspace.
    pub fn new() -> Tree {
        let root = Node {
            name: String::new(),
            kind: NodeKind::Workspace,
            parent: None,
            depth: 0,
            test: false,
            language: None,
        };
        Tree {
            nodes: vec![root],
            children: HashMap::new(),
        }
    }

    pub fn root(&self) -> NodeId {
        NodeId(0)
    }

    /// The child of `parent` with this kind and name, made if it is new, in
    /// `parent`'s language.
    pub fn child(&mut self, parent: NodeId, kind: NodeKind, name: &str) -> NodeId {
        let language = self.nodes[parent.index()].language;
        self.child_with_lang(parent, kind, name, language)
    }

    /// The same, in a language of its own: a package a frontend reads, and
    /// every module inside it.
    pub fn child_with_lang(
        &mut self,
        parent: NodeId,
        kind: NodeKind,
        name: &str,
        language: Option<Language>,
    ) -> NodeId {
        let key = (parent, kind, name.to_owned());
        if let Some(&id) = self.children.get(&key) {
            return id;
        }
        let id = NodeId(u32::try_from(self.nodes.len()).expect("fewer than 2^32 modules"));
        let parent_node = &self.nodes[parent.index()];
        self.nodes.push(Node {
            name: name.to_owned(),
            kind,
            parent: Some(parent),
            depth: parent_node.depth + 1,
            test: false,
            language: language.or(parent_node.language),
        });
        self.children.insert(key, id);
        id
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id.index()]
    }

    /// Every node, each after its parent.
    pub fn ids(&self) -> impl Iterator<Item = NodeId> + use<> {
        (0..self.nodes.len()).map(|index| NodeId(index as u32))
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent
    }

    /// `id`, then its parent, up to the root.
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |&id| self.parent(id))
    }

    pub fn common_ancestor(&self, mut a: NodeId, mut b: NodeId) -> NodeId {
        while self.node(a).depth > self.node(b).depth {
            a = self.parent(a).expect("a deeper node has a parent");
        }
        while self.node(b).depth > self.node(a).depth {
            b = self.parent(b).expect("a deeper node has a parent");
        }
        while a != b {
            a = self.parent(a).expect("nodes of one tree meet at its root");
            b = self.parent(b).expect("nodes of one tree meet at its root");
        }
        a
    }

    pub fn is_within(&self, id: NodeId, ancestor: NodeId) -> bool {
        self.ancestors(id).any(|a| a == ancestor)
    }

    /// The package `id` is in: itself, or its closest package ancestor.
    pub fn package_of(&self, id: NodeId) -> Option<NodeId> {
        self.ancestors(id)
            .find(|&a| self.node(a).kind == NodeKind::Package)
    }

    pub fn is_test(&self, id: NodeId) -> bool {
        self.ancestors(id).any(|a| self.node(a).test)
    }

    /// The direct child of `parent` with this name, whatever its kind.
    pub fn find_child_by_name(&self, parent: NodeId, name: &str) -> Option<NodeId> {
        [NodeKind::Module, NodeKind::Package]
            .into_iter()
            .find_map(|kind| self.children.get(&(parent, kind, name.to_owned())).copied())
    }

    /// `my_crate::kinds::epoll` for a Rust module, `app/src/queue` for a
    /// TypeScript one, `.` for the workspace.
    pub fn display(&self, id: NodeId) -> String {
        let node = self.node(id);
        match node.kind {
            NodeKind::Package => node.name.clone(),
            NodeKind::Module => {
                let parent = self.parent(id).expect("a module has a parent");
                let separator = node.language.map_or("::", Language::separator);
                format!("{}{separator}{}", self.display(parent), node.name)
            }
            NodeKind::Workspace => ".".to_owned(),
        }
    }
}

impl NodeId {
    fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Default)]
pub struct Model {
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

#[derive(Debug)]
pub struct Item {
    /// How its module writes it: `Ready`, `Ready::new`, `<u64 as Display>::fmt`.
    pub name: String,
    /// The module it is written in.
    pub owner: NodeId,
    /// The module it is, for a module.
    pub module: Option<NodeId>,
    pub file: Option<FileId>,
    pub kind: ItemKind,
    /// What it is written for: a type, for its fields, variants, associated
    /// items and methods, wherever their `impl` block is; a variant, for its
    /// fields. `None` for a free item, and for what an `impl` block of a type
    /// the crate does not define holds.
    pub parent: Option<ItemId>,
    /// A function of a trait's `impl` block.
    pub trait_impl: bool,
    /// A function with a `self` parameter.
    pub takes_self: bool,
    /// A field of a marker type, `PhantomData` or `PhantomPinned`, which
    /// holds nothing.
    pub holds_nothing: bool,
    /// Set on fields that syntax-only analysis cannot prove are kept inside
    /// their type (exported/public fields in Rust/Go, or fields whose name or
    /// wrapper appears in an unresolved outsider member access in scope). Such
    /// fields can still be reported as leaks, but do not count toward `kept`
    /// in `field-leak`.
    pub may_escape: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Module,
    /// A struct, enum, union, trait, or type alias.
    Type,
    /// An `impl` block, which code names as `Self`.
    Impl,
    Function,
    Field,
    Variant,
    /// A constant or static.
    Constant,
}

#[derive(Debug)]
pub struct Reference {
    pub file: FileId,
    pub line: u32,
    /// The module it is written in.
    pub from: NodeId,
    /// The innermost item whose definition holds it: a function, type, field,
    /// variant or constant. `None` in an `impl` block's header.
    pub holder: Option<ItemId>,
    pub item: ItemId,
    /// For a field: the code only reads its value. It takes a copy, or it
    /// borrows plain data to read, or calls a method on a number; it neither
    /// writes the field nor reaches into it. For a call of an accessor,
    /// directly or through forwarders: the code reads so what it lends.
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
    /// The innermost item whose definition holds it; `None` outside any.
    pub holder: Option<ItemId>,
    /// What it calls, as its language names it: `std::thread::sleep`,
    /// `time.Sleep`, `Date.now`.
    pub call: &'static str,
}

/// A function that adds nothing of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrapper {
    /// Calls `target` and nothing else, passing its parameters on.
    /// `fields`: the fields of `self` it calls that function on.
    Forwarder { target: ItemId, fields: Vec<ItemId> },
    /// Hands out or overwrites fields of `self`, computing nothing: `lent`
    /// are those it lends or overwrites, `copied` those whose values it only
    /// hands out. `to_read`: it takes `&self` and overwrites nothing, so
    /// what it lends can only be read, and code that calls it does with the
    /// fields what it does with the call.
    Accessor {
        lent: Vec<ItemId>,
        copied: Vec<ItemId>,
        to_read: bool,
    },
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

#[cfg(test)]
pub mod tests {
    //! Small models for the graph's and the lints' tests.

    use super::*;

    /// A model of one crate, `p`, with one file for each module.
    pub struct Sample {
        pub model: Model,
    }

    impl Sample {
        pub fn new() -> Sample {
            let mut tree = Tree::new();
            tree.child(tree.root(), NodeKind::Package, "p");
            Sample {
                model: Model {
                    tree,
                    ..Model::default()
                },
            }
        }

        /// The module at `path` below the crate, `""` for the crate itself.
        pub fn module(&mut self, path: &str) -> NodeId {
            let tree = &mut self.model.tree;
            let mut node = tree.child(tree.root(), NodeKind::Package, "p");
            for name in path.split("::").filter(|name| !name.is_empty()) {
                node = tree.child(node, NodeKind::Module, name);
            }
            if !self.model.files.iter().any(|file| file.module == node) {
                self.model.files.push(File {
                    path: format!("src/{}.rs", path.replace("::", "/")),
                    module: node,
                    test: false,
                    lines: 1,
                });
            }
            node
        }

        /// A file of `module`'s at `path`, of `lines` lines.
        pub fn file(&mut self, module: NodeId, path: &str, lines: usize) {
            self.model.files.push(File {
                path: path.into(),
                module,
                test: false,
                lines,
            });
        }

        pub fn item(&mut self, owner: NodeId, name: &str, kind: ItemKind) -> ItemId {
            let file = self
                .model
                .files
                .iter()
                .position(|file| file.module == owner);
            self.model.items.push(Item {
                name: name.into(),
                owner,
                module: None,
                file: file.map(FileId::new),
                kind,
                parent: None,
                trait_impl: false,
                takes_self: false,
                holds_nothing: false,
                may_escape: false,
            });
            ItemId::new(self.model.items.len() - 1)
        }

        /// An item of `parent`'s, written in `owner`.
        pub fn member(
            &mut self,
            parent: ItemId,
            owner: NodeId,
            name: &str,
            kind: ItemKind,
        ) -> ItemId {
            let id = self.item(owner, name, kind);
            self.model.items[id.index()].parent = Some(parent);
            id
        }

        /// A reference to `item` in `holder`'s code, on a line of its own.
        pub fn refer(&mut self, holder: ItemId, item: ItemId) {
            let from = self.model.items[holder.index()].owner;
            let file = self.model.files.iter().position(|file| file.module == from);
            self.model.references.push(Reference {
                file: FileId::new(file.expect("a module of the sample's")),
                line: u32::try_from(self.model.references.len()).unwrap() + 1,
                from,
                holder: Some(holder),
                item,
                copies: false,
                fresh: false,
                test: false,
            });
        }

        /// The same, where the code only takes a copy of `item`'s value.
        pub fn read(&mut self, holder: ItemId, item: ItemId) {
            self.refer(holder, item);
            self.model.references.last_mut().expect("just added").copies = true;
        }
    }
}
