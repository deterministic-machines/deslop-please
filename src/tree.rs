//! The hierarchy of a workspace: its packages, each inside the package whose
//! directory holds it, and their modules.

use std::collections::HashMap;

use crate::language::Language;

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
