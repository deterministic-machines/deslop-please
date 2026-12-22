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
            line: 1,
            kind,
            parent: None,
            trait_impl: false,
            takes_self: false,
            constructor: false,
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

#[test]
fn an_unplaced_access_reaches_a_cpp_field_only_from_the_fields_own_package() {
    let workspace = workspace(&[
        ("package.json", r#"{"name":"mixed"}"#),
        (
            "app.ts",
            "export function read(x: any) { return x.count + x.limit; }",
        ),
        (
            "queue.cpp",
            r#"#include <ctime>
class Queue {
    int count, limit, tm_sec;
public:
    int get_limit() { return this->limit; }
};
int read(std::tm* x) { return x->tm_sec; }"#,
        ),
    ]);
    let program = analyze(&workspace);
    let escapes = |name| {
        program
            .items
            .iter()
            .find(|item| item.name == name)
            .unwrap()
            .may_escape
    };
    assert!(!escapes("Queue::count"));
    assert!(!escapes("Queue::limit"));
    assert!(escapes("Queue::tm_sec"));
}

#[test]
fn accessor_signatures_determine_whether_fields_are_lent_or_copied() {
    let workspace = workspace(&[
        (
            "Cargo.toml",
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
        ),
        (
            "src/lib.rs",
            r#"
struct Part;
struct State { count: Mutex<u32>, items: Vec<Part>, label: String }
impl State {
    fn with_count(mut self, count: u32) -> Self { self.count = Mutex::new(count); self }
    fn replace_count(mut self, count: u32) -> Self { self.count.replace(count); self }
    fn count(&self) -> u32 { *self.count.lock().unwrap() }
    fn lock_count(&self) -> MutexGuard<'_, u32> { self.count.lock().unwrap() }
    fn items(&self) -> &[Part] { self.items.as_slice() }
    fn set_items(&mut self, items: Vec<Part>) { self.items = items; }
    fn label(&self) -> &str { self.label.as_str() }
    fn size(&self) -> usize { self.items }
}
"#,
        ),
    ]);
    let program = analyze(&workspace);
    let find = |name: &str| {
        let name = format!("State::{name}");
        let item = program
            .items
            .iter()
            .position(|item| item.kind == ItemKind::Function && item.name == name)?;
        program.wrappers.get(&ItemId::new(item))
    };
    let check = |name, held, copied_out, reads| {
        let Some(Wrapper::Accessor {
            lent,
            copied,
            to_read,
        }) = find(name)
        else {
            panic!("{name} is an accessor");
        };
        let (matching, empty) = if copied_out {
            (copied, lent)
        } else {
            (lent, copied)
        };
        assert!(empty.is_empty(), "{name}");
        let [field] = matching.as_slice() else {
            panic!("{name} accesses one field");
        };
        assert_eq!(program.items[field.index()].name, format!("State::{held}"));
        assert_eq!(*to_read, reads, "{name}");
    };
    check("replace_count", "count", true, false);
    check("count", "count", true, true);
    check("lock_count", "count", false, false);
    check("items", "items", false, true);
    check("set_items", "items", false, false);
    check("label", "label", true, true);
    assert!(find("with_count").is_none(), "a constructor call computes");
    assert!(
        find("size").is_none(),
        "the signature never writes the field type"
    );
}

#[test]
fn accessor_signatures_include_written_receiver_types_and_allow_untyped_methods() {
    let workspace = workspace(&[
        ("go.mod", "module example.com/shared\n"),
        (
            "ring.go",
            r#"
package shared
type Ring struct { next *Ring; items []int }
func (r *Ring) Next() any { return r.next }
func (r Ring) Items() []int { return r.items }
"#,
        ),
        ("pyproject.toml", "[project]\nname = \"app\"\n"),
        ("app/__init__.py", ""),
        (
            "app/ring.py",
            r#"
from typing import Optional
class Ring:
    items: list[int]
    def items_untyped(self):
        result = self.items
        return result
    def items_typed(self, arg: str):
        result = self.items
        return result
class Label:
    text: Optional[str]
    def set_text(self, text: str) -> None:
        self.text = text
"#,
        ),
    ]);
    let program = analyze(&workspace);
    let find = |name| {
        let item = program
            .items
            .iter()
            .position(|item| item.name == name)
            .unwrap();
        program.wrappers.get(&ItemId::new(item))
    };
    for name in ["Ring::Next", "Ring::Items"] {
        let wrapper = find(name);
        assert!(
            matches!(wrapper, Some(Wrapper::Accessor { lent, to_read: false, .. }) if lent.len() == 1),
            "{name}: {wrapper:?}"
        );
    }
    assert!(matches!(
        find("items_untyped"),
        Some(Wrapper::Accessor { .. })
    ));
    assert!(find("items_typed").is_none());
    assert!(
        matches!(find("set_text"), Some(Wrapper::Accessor { .. })),
        "a signature that writes the value's type writes the optional's"
    );
}
