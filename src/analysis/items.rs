//! The hierarchy, the files and the items, from the defs: one item for each
//! def, in the IR's order, and one tree node for each package and module, by
//! `in`.

use std::collections::HashMap;

use super::lang;
use super::{File, FileId, Item, ItemId, ItemKind, Language, NodeId, NodeKind, Program, Tree};
use crate::ir::{self, DefKind};

/// How the IR's symbols and paths are found among what is built of them.
pub(super) struct Index<'w> {
    /// By [`ItemId`]: the def each item is.
    pub defs: Vec<&'w ir::Def>,
    pub items: HashMap<&'w str, ItemId>,
    pub files: HashMap<&'w str, FileId>,
    /// The tree node of each package and module, by symbol.
    pub modules: HashMap<&'w str, NodeId>,
}

impl<'w> Index<'w> {
    /// The item `symbol` names, when it is a def of the workspace.
    pub fn item(&self, symbol: Option<&str>) -> Option<ItemId> {
        self.items.get(symbol?).copied()
    }

    pub fn def(&self, item: ItemId) -> &'w ir::Def {
        self.defs[item.index()]
    }
}

/// The program with its tree, files and items, and how to find them.
pub(super) fn build(workspace: &ir::Workspace) -> (Program, Index<'_>) {
    let mut tree = Tree::new();
    let modules = modules(workspace, &mut tree);
    let mut index = Index {
        defs: workspace.defs.iter().collect(),
        items: HashMap::new(),
        files: HashMap::new(),
        modules,
    };
    let root = tree.root();
    let files = workspace
        .files
        .iter()
        .enumerate()
        .map(|(at, file)| {
            index.files.insert(&file.path, FileId::new(at));
            File {
                path: file.path.clone(),
                module: index
                    .modules
                    .get(file.module.as_str())
                    .copied()
                    .unwrap_or(root),
                test: file.test,
                lines: file.lines,
            }
        })
        .collect();
    for (at, def) in workspace.defs.iter().enumerate() {
        index.items.insert(&def.symbol, ItemId::new(at));
    }
    let items = workspace
        .defs
        .iter()
        .map(|def| item(def, &index, &tree))
        .collect();
    let program = Program {
        tree,
        files,
        items,
        ..Program::default()
    };
    (program, index)
}

/// A node of `tree` for each package and module def, each under the one it
/// is in, in their order.
fn modules<'w>(workspace: &'w ir::Workspace, tree: &mut Tree) -> HashMap<&'w str, NodeId> {
    let mut nodes: HashMap<&str, NodeId> = HashMap::new();
    let mut pending: Vec<&ir::Def> = workspace
        .defs
        .iter()
        .filter(|def| matches!(def.kind, DefKind::Package | DefKind::Module))
        .collect();
    // A producer writes a module after the one it is in; one that does not
    // waits for it, and one in a module that is nowhere is at the root.
    while !pending.is_empty() {
        let before = pending.len();
        let mut waiting = Vec::new();
        for def in pending {
            let parent = match def.inside.as_deref() {
                None => tree.root(),
                Some(inside) => match nodes.get(inside) {
                    Some(&node) => node,
                    None => {
                        waiting.push(def);
                        continue;
                    }
                },
            };
            nodes.insert(&def.symbol, add_module(tree, parent, def));
        }
        if waiting.len() == before {
            for def in waiting.drain(..) {
                let root = tree.root();
                nodes.insert(&def.symbol, add_module(tree, root, def));
            }
        }
        pending = waiting;
    }
    nodes
}

fn add_module(tree: &mut Tree, parent: NodeId, def: &ir::Def) -> NodeId {
    let kind = match def.kind {
        DefKind::Package => NodeKind::Package,
        _ => NodeKind::Module,
    };
    let language = def.language.as_deref().and_then(Language::parse);
    let node = tree.child_with_lang(parent, kind, &def.name, language);
    tree.node_mut(node).test |= def.test;
    node
}

fn item(def: &ir::Def, index: &Index<'_>, tree: &Tree) -> Item {
    let module = index.modules.get(def.symbol.as_str()).copied();
    let owner = match module {
        Some(node) => tree.parent(node).unwrap_or(tree.root()),
        None => def
            .inside
            .as_deref()
            .and_then(|inside| index.modules.get(inside).copied())
            .unwrap_or(tree.root()),
    };
    let kind = match def.kind {
        DefKind::Package | DefKind::Module => ItemKind::Module,
        DefKind::Type => ItemKind::Type,
        DefKind::Impl => ItemKind::Impl,
        DefKind::Function => ItemKind::Function,
        DefKind::Field => ItemKind::Field,
        DefKind::Variant => ItemKind::Variant,
        DefKind::Constant => ItemKind::Constant,
    };
    let language = tree.node(owner).language;
    Item {
        name: def.name.clone(),
        owner,
        module,
        file: def
            .file
            .as_deref()
            .filter(|_| module.is_none())
            .and_then(|file| index.files.get(file).copied()),
        line: def.line,
        kind,
        parent: index.item(def.of.as_deref()),
        trait_impl: def.implements.is_some(),
        takes_self: def.params.first().is_some_and(|param| param.receiver),
        constructor: def.constructor,
        holds_nothing: kind == ItemKind::Field
            && def
                .ty
                .as_ref()
                .is_some_and(|ty| lang::holds_nothing(language, ty)),
        may_escape: false,
    }
}
