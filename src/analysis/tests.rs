//! Small programs for the graph's and the lints' tests, built item by item,
//! tests of the analysis on small hand-built IR, and the IR the producer
//! writes of a small workspace.

use super::*;

/// A program of one crate, `p`, with one file for each module.
pub struct Sample {
    pub program: Program,
}

impl Sample {
    pub fn new() -> Sample {
        let mut tree = Tree::new();
        tree.child(tree.root(), NodeKind::Package, "p");
        Sample {
            program: Program {
                tree,
                ..Program::default()
            },
        }
    }

    /// The module at `path` below the crate, `""` for the crate itself.
    pub fn module(&mut self, path: &str) -> NodeId {
        let tree = &mut self.program.tree;
        let mut node = tree.child(tree.root(), NodeKind::Package, "p");
        for name in path.split("::").filter(|name| !name.is_empty()) {
            node = tree.child(node, NodeKind::Module, name);
        }
        if !self.program.files.iter().any(|file| file.module == node) {
            self.program.files.push(File {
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
        self.program.files.push(File {
            path: path.into(),
            module,
            test: false,
            lines,
        });
    }

    pub fn item(&mut self, owner: NodeId, name: &str, kind: ItemKind) -> ItemId {
        let file = self
            .program
            .files
            .iter()
            .position(|file| file.module == owner);
        self.program.items.push(Item {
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
        ItemId::new(self.program.items.len() - 1)
    }

    /// An item of `parent`'s, written in `owner`.
    pub fn member(&mut self, parent: ItemId, owner: NodeId, name: &str, kind: ItemKind) -> ItemId {
        let id = self.item(owner, name, kind);
        self.program.items[id.index()].parent = Some(parent);
        id
    }

    /// A reference to `item` in `holder`'s code, on a line of its own.
    pub fn refer(&mut self, holder: ItemId, item: ItemId) {
        let from = self.program.items[holder.index()].owner;
        let file = self
            .program
            .files
            .iter()
            .position(|file| file.module == from);
        self.program.references.push(Reference {
            file: FileId::new(file.expect("a module of the sample's")),
            line: u32::try_from(self.program.references.len()).unwrap() + 1,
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
        self.program
            .references
            .last_mut()
            .expect("just added")
            .copies = true;
    }
}

/// The IR of a workspace of `files`, each a path and its text.
pub fn workspace(files: &[(&str, &str)]) -> ir::Workspace {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "deslop-analysis-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("a file is in a directory"))
            .expect("create the directory");
        std::fs::write(path, text).expect("write the file");
    }
    let workspace =
        crate::treesitter::ir(&root, &crate::configuration::Configuration::default(), &[]);
    let _ = std::fs::remove_dir_all(&root);
    workspace.expect("the workspace lowers")
}
