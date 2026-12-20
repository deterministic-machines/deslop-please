//! What binding names, on small workspaces: inline modules, imports through
//! re-exports, globs and namespaces, `impl` blocks, the types of locals,
//! forwarders and accessors, the fields code only reads, and the fields
//! that may escape.

use std::path::Path;

use crate::analysis::{ItemId, ItemKind, Program, Reference, Wrapper};
use crate::configuration::Configuration;
use crate::language::Language;
use crate::tree::NodeId;
use crate::treesitter::lang::go::GoFrontend;
use crate::treesitter::lang::jvm::JvmFrontend;
use crate::treesitter::lang::rust::RustFrontend;
use crate::treesitter::lang::typescript::TypeScriptFrontend;
use crate::treesitter::lang::{LanguageFrontend, TempWorkspace, WorkspaceLayout};

fn write(root: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("a file is in a directory"))
            .expect("create the directory");
        std::fs::write(path, text).expect("write the file");
    }
}

/// What the lints read of a workspace of `files`, read by `frontends`.
fn program_with(files: &[(&str, &str)], frontends: &[&dyn LanguageFrontend]) -> Program {
    let temp = TempWorkspace::new("bind");
    let root = temp.path();
    write(root, files);
    let configuration = Configuration::default();
    let mut layout = WorkspaceLayout::new(root.to_path_buf());
    for frontend in frontends {
        frontend
            .discover(root, &configuration, &mut layout)
            .expect("discovery succeeds");
    }
    let lowered = layout
        .files
        .iter()
        .map(|file| {
            let frontend = frontends
                .iter()
                .find(|frontend| frontend.language() == file.language)
                .expect("a frontend reads the file");
            let source = std::fs::read_to_string(&file.abs_path).expect("read source");
            frontend.lower_file(file, &source, &configuration)
        })
        .collect();
    crate::analysis::analyze(&super::bind(layout, lowered, frontends))
}

/// One crate, `p`, of `files` below its root.
fn rust(files: &[(&str, &str)]) -> Program {
    let mut all = vec![(
        "Cargo.toml",
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
    )];
    all.extend_from_slice(files);
    program_with(&all, &[&RustFrontend])
}

fn item(program: &Program, name: &str) -> ItemId {
    program
        .items
        .iter()
        .position(|item| item.name == name)
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no item `{name}`"))
}

/// The member `name` of the type `parent`.
fn member(program: &Program, parent: &str, name: &str) -> ItemId {
    let parent = program
        .items
        .iter()
        .position(|item| item.name == parent && item.kind == ItemKind::Type)
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no type `{parent}`"));
    program
        .items
        .iter()
        .position(|item| item.parent == Some(parent) && item.name.rsplit("::").next() == Some(name))
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no member `{name}`"))
}

/// The references written in the file at `path`, in the order written.
fn written_in<'p>(program: &'p Program, path: &str) -> Vec<&'p Reference> {
    program
        .references
        .iter()
        .filter(|reference| program.files[reference.file.index()].path == path)
        .collect()
}

/// The references to any of `items`, in the order written.
fn to<'p>(program: &'p Program, items: &[ItemId]) -> Vec<&'p Reference> {
    program
        .references
        .iter()
        .filter(|reference| items.contains(&reference.item))
        .collect()
}

#[test]
fn inline_modules_are_registered_and_test_modules_marked() {
    let program = rust(&[
        ("src/lib.rs", "pub mod outer;\n"),
        (
            "src/outer.rs",
            "pub struct Queue;\nmod tests {\n    mod helpers {\n        pub fn helper() {}\n    }\n}\n",
        ),
    ]);
    let file = program
        .files
        .iter()
        .find(|file| file.path == "src/outer.rs")
        .expect("the file is read");
    assert_eq!(file.lines, 6);
    let outer = file.module;
    let tests = program
        .tree
        .find_child_by_name(outer, "tests")
        .expect("the tests module is registered");
    assert!(
        program.tree.node(tests).test,
        "a `tests` module is test code"
    );
    let helpers = program
        .tree
        .find_child_by_name(tests, "helpers")
        .expect("nested inline modules are registered");
    assert!(program.tree.is_test(helpers), "test code is inherited");
    let modules: Vec<_> = program
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Module)
        .filter_map(|item| item.module)
        .collect();
    assert!(modules.contains(&outer));
    assert!(modules.contains(&tests));
    assert_eq!(
        program.items[item(&program, "helper").index()].owner,
        helpers
    );
}

/// The module of the file at `path`, and whether it is test code.
fn module_of(program: &Program, path: &str) -> (NodeId, bool) {
    let file = program
        .files
        .iter()
        .find(|file| file.path == path)
        .expect("the file is read");
    (file.module, program.tree.is_test(file.module))
}

#[test]
fn a_package_of_test_files_leaves_the_main_packages_beneath_it_main() {
    let kotlin = JvmFrontend::new(Language::Kotlin);
    let program = program_with(
        &[
            ("settings.gradle.kts", "rootProject.name = \"refund\"\n"),
            (
                "src/main/kotlin/p/refund/command/RefundCommand.kt",
                "package p.refund.command\n\nclass RefundCommand\n",
            ),
            (
                "src/test/kotlin/p/refund/RefundTest.kt",
                "package p.refund\n\nclass RefundTest\n",
            ),
            (
                "src/test/kotlin/p/refund/fake/FakeKeys.kt",
                "package p.refund.fake\n\nclass FakeKeys\n",
            ),
        ],
        &[&kotlin],
    );
    let (_, command) = module_of(
        &program,
        "src/main/kotlin/p/refund/command/RefundCommand.kt",
    );
    assert!(
        !command,
        "main code is not test code for its parent's tests"
    );
    let (_, fake) = module_of(&program, "src/test/kotlin/p/refund/fake/FakeKeys.kt");
    assert!(fake, "a package of test files is test code");
    let (_, refund) = module_of(&program, "src/test/kotlin/p/refund/RefundTest.kt");
    assert!(
        !refund,
        "a package with main code beneath it is not test code"
    );
    let refund_test = program
        .files
        .iter()
        .find(|file| file.path == "src/test/kotlin/p/refund/RefundTest.kt")
        .expect("the file is read");
    assert!(refund_test.test, "its test files are still test code");

    let program = program_with(
        &[
            ("go.mod", "module example.com/q\n\ngo 1.22\n"),
            ("queue/queue_test.go", "package queue\n"),
            ("queue/ring/ring.go", "package ring\n"),
        ],
        &[&GoFrontend],
    );
    let (_, ring) = module_of(&program, "queue/ring/ring.go");
    assert!(!ring, "a Go package is not part of the directory above it");
}

#[test]
fn a_rust_module_of_test_code_holds_its_child_modules_as_test_code() {
    let program = rust(&[
        ("src/lib.rs", "mod support;\n"),
        ("src/support.rs", "#![cfg(test)]\npub mod clock;\n"),
        ("src/support/clock.rs", "pub fn now() {}\n"),
    ]);
    let (support, test) = module_of(&program, "src/support.rs");
    assert!(test && program.tree.node(support).test);
    let (_, clock) = module_of(&program, "src/support/clock.rs");
    assert!(clock, "a child module builds only with its parent");
}

#[test]
fn reexport_chains_reach_the_original_definition() {
    let program = rust(&[
        ("src/lib.rs", "mod a;\nmod b;\nmod c;\n"),
        ("src/a.rs", "pub struct Queue;\n"),
        ("src/b.rs", "pub use crate::a::Queue as Q;\n"),
        ("src/c.rs", "use crate::b::Q;\npub fn take(_q: Q) {}\n"),
    ]);
    let queue = item(&program, "Queue");
    let items: Vec<ItemId> = written_in(&program, "src/c.rs")
        .iter()
        .map(|reference| reference.item)
        .collect();
    assert_eq!(items, [queue], "the re-exported name is the original");
}

#[test]
fn glob_reexports_are_transparent() {
    let program = rust(&[
        ("src/lib.rs", "mod a;\nmod b;\nmod c;\n"),
        ("src/a.rs", "pub struct Queue;\n"),
        ("src/b.rs", "pub use crate::a::*;\n"),
        ("src/c.rs", "use crate::b::*;\npub fn take(_q: Queue) {}\n"),
    ]);
    let items: Vec<ItemId> = written_in(&program, "src/c.rs")
        .iter()
        .map(|reference| reference.item)
        .collect();
    assert_eq!(items, [item(&program, "Queue")]);
}

#[test]
fn namespace_imports_reach_the_exported_item() {
    let program = rust(&[
        ("src/lib.rs", "mod a;\nmod c;\n"),
        ("src/a.rs", "pub struct Queue;\n"),
        (
            "src/c.rs",
            "use crate::a as ns;\npub fn take(_q: ns::Queue, _s: String) {}\n",
        ),
    ]);
    let items: Vec<ItemId> = written_in(&program, "src/c.rs")
        .iter()
        .map(|reference| reference.item)
        .collect();
    assert_eq!(
        items,
        [item(&program, "Queue")],
        "a name outside the workspace names nothing"
    );
}

#[test]
fn rust_import_paths_follow_reexported_modules_and_crate_aliases() {
    let program = program_with(
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"app\", \"facade\", \"store\"]\n",
            ),
            (
                "store/Cargo.toml",
                "[package]\nname = \"store\"\nversion = \"0.1.0\"\n",
            ),
            ("store/src/lib.rs", "pub mod containers;\n"),
            (
                "store/src/containers.rs",
                "pub struct Bag { pub size: usize }\n",
            ),
            (
                "facade/Cargo.toml",
                "[package]\nname = \"facade\"\nversion = \"0.1.0\"\n[dependencies]\nstore = { path = \"../store\" }\n",
            ),
            (
                "facade/src/lib.rs",
                "pub use store as engine;\npub use store::containers as items;\npub use crate::engine::containers as published;\n",
            ),
            (
                "app/Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nfacade = { path = \"../facade\" }\n",
            ),
            (
                "app/src/lib.rs",
                "mod via_crate;\nmod via_module;\nmod via_chain;\n",
            ),
            (
                "app/src/via_crate.rs",
                "use facade::engine::containers::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
            (
                "app/src/via_module.rs",
                "use facade::items::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
            (
                "app/src/via_chain.rs",
                "use facade::published::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
        ],
        &[&RustFrontend],
    );
    let size = member(&program, "Bag", "size");
    for path in [
        "app/src/via_crate.rs",
        "app/src/via_module.rs",
        "app/src/via_chain.rs",
    ] {
        let references = written_in(&program, path);
        assert!(
            references.iter().any(|reference| reference.item == size),
            "{path} should bind the field defined in store::containers"
        );
    }
}

#[test]
fn a_renamed_dependency_names_its_package_only_for_the_depending_crate() {
    let program = program_with(
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"a\", \"b\", \"c\", \"d\"]\nresolver = \"3\"\n\n[workspace.dependencies]\na = { package = \"aa\", path = \"a\" }\n",
            ),
            (
                "a/Cargo.toml",
                "[package]\nname = \"aa\"\nversion = \"0.1.0\"\n",
            ),
            (
                "a/src/lib.rs",
                "pub struct Q { pub items: Vec<u32>, limit: usize }\nimpl Q { pub fn full(&self) -> bool { self.items.len() >= self.limit } }\n",
            ),
            (
                "b/Cargo.toml",
                "[package]\nname = \"b\"\nversion = \"0.1.0\"\n[dependencies]\na = { package = \"aa\", path = \"../a\" }\n",
            ),
            (
                "b/src/lib.rs",
                "pub fn renamed(q: &mut a::Q) { q.items.push(1); }\n",
            ),
            (
                "c/Cargo.toml",
                "[package]\nname = \"c\"\nversion = \"0.1.0\"\n[dependencies]\na = { workspace = true }\n",
            ),
            (
                "c/src/lib.rs",
                "use a::Q;\npub fn inherited(q: &mut Q) { q.items.push(1); }\n",
            ),
            (
                "d/Cargo.toml",
                "[package]\nname = \"d\"\nversion = \"0.1.0\"\n",
            ),
            (
                "d/src/lib.rs",
                "pub fn stranger(q: &mut a::Q) { q.items.push(1); }\n",
            ),
        ],
        &[&RustFrontend],
    );
    let items = member(&program, "Q", "items");
    for path in ["b/src/lib.rs", "c/src/lib.rs"] {
        let references = written_in(&program, path);
        assert!(
            references.iter().any(|reference| reference.item == items),
            "{path} should bind the field through the renamed dependency"
        );
    }
    let references = written_in(&program, "d/src/lib.rs");
    assert!(
        references.iter().all(|reference| reference.item != items),
        "a crate that did not rename the dependency cannot write its name"
    );
}

#[test]
fn rust_import_paths_cross_only_the_aliases_rust_lets_them_reach() {
    let program = program_with(
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"app\", \"facade\", \"store\"]\n",
            ),
            (
                "store/Cargo.toml",
                "[package]\nname = \"store\"\nversion = \"0.1.0\"\n",
            ),
            ("store/src/lib.rs", "pub mod containers;\n"),
            (
                "store/src/containers.rs",
                "pub struct Bag { pub size: usize }\n",
            ),
            (
                "facade/Cargo.toml",
                "[package]\nname = \"facade\"\nversion = \"0.1.0\"\n[dependencies]\nstore = { path = \"../store\" }\n",
            ),
            (
                "facade/src/lib.rs",
                concat!(
                    "pub use store as one;\n",
                    "pub use crate::one as two;\n",
                    "pub use crate::two as three;\n",
                    "pub use crate::three::containers as four;\n",
                    "pub mod everything { pub use store::*; }\n",
                    "pub mod ping { pub use crate::pong::back as forth; }\n",
                    "pub mod pong { pub use crate::ping::forth as back; }\n",
                    "mod hidden { use store::containers; }\n",
                    "use store::containers as private;\n",
                    "mod inside;\n",
                ),
            ),
            (
                "facade/src/inside.rs",
                "use crate::private::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
            (
                "app/Cargo.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\nfacade = { path = \"../facade\" }\n",
            ),
            (
                "app/src/lib.rs",
                "mod chain;\nmod glob;\nmod cycle;\nmod hidden;\nmod private;\n",
            ),
            (
                "app/src/chain.rs",
                "use facade::four::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
            (
                "app/src/glob.rs",
                "use facade::everything::containers::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
            (
                "app/src/cycle.rs",
                "use facade::ping::forth::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
            (
                "app/src/hidden.rs",
                "use facade::hidden::containers::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
            (
                "app/src/private.rs",
                "use facade::private::Bag;\npub fn measure(bag: &Bag) -> usize { bag.size }\n",
            ),
        ],
        &[&RustFrontend],
    );
    let size = member(&program, "Bag", "size");
    let binds = |path: &str| {
        written_in(&program, path)
            .iter()
            .any(|reference| reference.item == size)
    };
    for path in [
        "app/src/chain.rs",
        "app/src/glob.rs",
        "facade/src/inside.rs",
    ] {
        assert!(
            binds(path),
            "{path} should bind the field through its aliases"
        );
    }
    // A cycle of aliases reaches nothing, and a private `use` is not a path
    // into its module from another crate.
    for path in [
        "app/src/cycle.rs",
        "app/src/hidden.rs",
        "app/src/private.rs",
    ] {
        assert!(!binds(path), "{path} should bind nothing");
    }
}

#[test]
fn impl_blocks_bind_methods_to_their_target_type() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
use std::fmt::{self, Display};
use std::sync::Arc;
pub struct Queue;
impl Queue {
    pub fn push(&self) {}
}
impl Display for Queue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { Ok(()) }
}
pub fn handle(q: Option<Arc<Queue>>) {
    q.push();
}
"#,
    )]);
    let queue = item(&program, "Queue");
    let block = program
        .items
        .iter()
        .find(|item| item.kind == ItemKind::Impl)
        .expect("the inherent impl block exists");
    assert_eq!(block.parent, Some(queue));
    let push = item(&program, "Queue::push");
    assert_eq!(program.items[push.index()].parent, Some(queue));
    assert!(program.items[push.index()].takes_self);
    let fmt = &program.items[item(&program, "<Queue as Display>::fmt").index()];
    assert_eq!(fmt.parent, Some(queue));
    assert!(fmt.trait_impl);
    let handle = item(&program, "handle");
    assert!(
        to(&program, &[push])
            .iter()
            .any(|reference| reference.holder == Some(handle)),
        "a call on a parameter of a wrapped type names the method"
    );
}

#[test]
fn local_types_follow_params_returns_calls_and_field_chains() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
use std::sync::Arc;
pub struct Queue { inner: Inner, q_items: Vec<u32> }
pub struct Inner { items: Vec<u32> }
fn make() -> Option<Arc<Queue>> { None }
fn handle(q: Option<Arc<Queue>>) {
    let made = make();
    let inner = q.inner;
    q.inner.items.push(1);
    let _ = q.q_items;
    made.q_items.push(2);
    inner.items.push(3);
}
"#,
    )]);
    let inner_items = member(&program, "Inner", "items");
    let queue_items = member(&program, "Queue", "q_items");
    let found: Vec<(ItemId, bool)> = to(&program, &[inner_items, queue_items])
        .iter()
        .map(|reference| (reference.item, reference.copies))
        .collect();
    assert_eq!(
        found,
        [
            (inner_items, false),
            (queue_items, true),
            (queue_items, false),
            (inner_items, false),
        ]
    );
}

#[test]
fn forwarders_resolve_targets_and_guard_cycles() {
    let program = rust(&[(
        "src/lib.rs",
        "pub fn alpha() { beta() }\npub fn beta() { alpha() }\n",
    )]);
    let alpha = item(&program, "alpha");
    let beta = item(&program, "beta");
    assert_eq!(program.wrappers.len(), 1, "a cycle closes exactly once");
    assert_eq!(
        program.wrappers.get(&alpha),
        Some(&Wrapper::Forwarder {
            target: beta,
            fields: Vec::new(),
        })
    );
    assert!(!program.wrappers.contains_key(&beta));
}

#[test]
fn forwarders_record_the_fields_of_self_they_call_on() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
pub struct Inner;
impl Inner { pub fn push(&self) {} }
pub struct Queue { inner: Inner }
impl Queue { pub fn push(&self) { self.inner.push() } }
"#,
    )]);
    assert_eq!(
        program.wrappers.get(&item(&program, "Queue::push")),
        Some(&Wrapper::Forwarder {
            target: item(&program, "Inner::push"),
            fields: vec![member(&program, "Queue", "inner")],
        })
    );
}

#[test]
fn accessors_classify_lent_copied_and_read_only_fields() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
pub struct Item;
pub struct Queue { items: Vec<Item>, count: u32, label: String }
pub trait Counted { fn trait_method(&self) -> u32; }
impl Queue {
    pub fn get_items(&self) -> &[Item] { self.items.as_slice() }
    pub fn set_count(&mut self, value: u32) { self.count = value; }
    pub fn label_copy(&self) -> &str { &self.label }
    pub fn computing(&self) -> u32 { self.items.len() as u32 + 1 }
    pub fn mismatched(&self) -> bool { self.items.as_ref() }
}
impl Counted for Queue {
    fn trait_method(&self) -> u32 { self.count }
}
pub fn outsider(q: Queue) {
    let _ = q.get_items().clone();
    q.get_items()[0];
    let _ = q.label;
}
"#,
    )]);
    let items = member(&program, "Queue", "items");
    let count = member(&program, "Queue", "count");
    let label = member(&program, "Queue", "label");
    let getter = item(&program, "Queue::get_items");
    assert_eq!(
        program.wrappers.get(&getter),
        Some(&Wrapper::Accessor {
            lent: vec![items],
            copied: Vec::new(),
            to_read: true,
        })
    );
    assert_eq!(
        program.wrappers.get(&item(&program, "Queue::set_count")),
        Some(&Wrapper::Accessor {
            lent: vec![count],
            copied: Vec::new(),
            to_read: false,
        })
    );
    assert_eq!(
        program.wrappers.get(&item(&program, "Queue::label_copy")),
        Some(&Wrapper::Accessor {
            lent: Vec::new(),
            copied: vec![label],
            to_read: true,
        })
    );
    // Written for a trait, the same body copies the same field.
    assert_eq!(
        program
            .wrappers
            .get(&item(&program, "<Queue as Counted>::trait_method")),
        Some(&Wrapper::Accessor {
            lent: Vec::new(),
            copied: vec![count],
            to_read: true,
        })
    );
    for rejected in ["Queue::computing", "Queue::mismatched"] {
        assert!(
            !program.wrappers.contains_key(&item(&program, rejected)),
            "`{rejected}` is no accessor"
        );
    }
    let copies: Vec<bool> = to(&program, &[getter, label])
        .iter()
        .filter(|reference| reference.holder == Some(item(&program, "outsider")))
        .map(|reference| reference.copies)
        .collect();
    assert_eq!(
        copies,
        [true, false, true],
        "a read call of a lending getter, a call that works on what it lends, a read of a plain field"
    );
}

#[test]
fn shared_borrows_and_method_calls_copy_only_plain_fields() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
pub struct Inner;
pub struct Queue { count: u32, flag: bool, name: String, bytes: Vec<u8>, items: Vec<Inner>, inner: Inner, maybe: Option<u32> }
pub fn outsider(q: Queue) {
    let _ = &q.count;
    let _ = &q.bytes;
    let _ = &q.items;
    let _ = &q.inner;
    let _ = &q.name;
    let _ = &q.maybe;
    let _ = q.count.pow(2);
    let _ = q.name.len();
    let _ = q.bytes.len();
    let _ = q.items.len();
    let _ = q.flag.then_some(1);
    let _ = q.maybe.is_some();
}
"#,
    )]);
    let fields: Vec<ItemId> = ["count", "flag", "name", "bytes", "items", "inner", "maybe"]
        .iter()
        .map(|name| member(&program, "Queue", name))
        .collect();
    let copies: Vec<bool> = to(&program, &fields)
        .iter()
        .map(|reference| reference.copies)
        .collect();
    assert_eq!(
        copies,
        [
            true, true, false, false, true, true, true, false, false, false, true, false
        ]
    );
}

#[test]
fn accessor_lent_plain_fields_decide_shared_borrow_and_method_call_copies() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
pub struct Item;
pub struct Queue { count: u32, name: String, items: Vec<Item> }
impl Queue {
    pub fn count_ref(&self) -> RwLockReadGuard<'_, u32> { self.count.read() }
    pub fn name_ref(&self) -> RwLockReadGuard<'_, String> { self.name.read() }
    pub fn items_ref(&self) -> &[Item] { self.items.as_ref() }
}
pub fn outsider(q: Queue) {
    let _ = &q.count_ref();
    let _ = q.count_ref().pow(2);
    q.count_ref()[0];
    let _ = &q.name_ref();
    let _ = q.name_ref().len();
    let _ = &q.items_ref();
    let _ = q.items_ref().len();
    let _ = q.items_ref().clone();
}
"#,
    )]);
    let getters: Vec<ItemId> = ["Queue::count_ref", "Queue::name_ref", "Queue::items_ref"]
        .iter()
        .map(|name| item(&program, name))
        .collect();
    for getter in &getters {
        assert!(
            matches!(
                program.wrappers.get(getter),
                Some(Wrapper::Accessor { to_read: true, .. })
            ),
            "`{}` is an accessor that lends to read",
            program.items[getter.index()].name
        );
    }
    let copies: Vec<bool> = to(&program, &getters)
        .iter()
        .map(|reference| reference.copies)
        .collect();
    assert_eq!(copies, [true, true, false, true, false, false, false, true]);
}

#[test]
fn shared_borrow_accessors_copy_plain_fields_and_lend_non_plain_fields() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
pub struct Item;
pub struct Queue { bytes: Vec<u8>, items: Vec<Item> }
impl Queue {
    pub fn bytes_ref(&self) -> &Vec<u8> { &self.bytes }
    pub fn items_ref(&self) -> &Vec<Item> { &self.items }
}
"#,
    )]);
    assert_eq!(
        program.wrappers.get(&item(&program, "Queue::bytes_ref")),
        Some(&Wrapper::Accessor {
            lent: Vec::new(),
            copied: vec![member(&program, "Queue", "bytes")],
            to_read: true,
        })
    );
    assert_eq!(
        program.wrappers.get(&item(&program, "Queue::items_ref")),
        Some(&Wrapper::Accessor {
            lent: vec![member(&program, "Queue", "items")],
            copied: Vec::new(),
            to_read: true,
        })
    );
}

#[test]
fn each_file_binds_its_imports_as_its_language_does() {
    let program = program_with(
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
            ),
            (
                "src/lib.rs",
                "mod core;\nuse crate::core::Thing;\npub fn f(_t: Thing) {}\n",
            ),
            ("src/core.rs", "pub struct Thing;\n"),
            ("package.json", r#"{"name":"web"}"#),
            (
                "web/a.ts",
                "import { Thing } from './b';\nexport function f(t: Thing) {}\n",
            ),
            ("web/b.ts", "export class Thing {}\n"),
        ],
        &[&RustFrontend, &TypeScriptFrontend::new()],
    );
    let named = |path: &str| -> Vec<String> {
        written_in(&program, path)
            .iter()
            .map(|reference| {
                let item = &program.items[reference.item.index()];
                let file = item
                    .file
                    .map(|file| program.files[file.index()].path.clone());
                format!("{} {}", item.name, file.unwrap_or_default())
            })
            .collect()
    };
    assert_eq!(named("src/lib.rs"), ["Thing src/core.rs"]);
    assert_eq!(named("web/a.ts"), ["Thing web/b.ts"]);
}

#[test]
fn self_return_types_resolve_to_the_enclosing_type() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
pub struct Stack { levels: Vec<u32> }
impl Stack {
    pub fn new() -> Self { todo!() }
    pub fn maybe() -> Option<Self> { None }
    pub fn via_self() { let s = Self::new(); s.levels.push(1); }
}
pub fn user() {
    let s = Stack::new();
    s.levels.push(1);
    let m = Stack::maybe();
    m.levels.push(2);
}
"#,
    )]);
    assert_eq!(
        to(&program, &[member(&program, "Stack", "levels")]).len(),
        3
    );
}

#[test]
fn type_aliases_expand_for_field_and_method_resolution() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
pub struct SchedulingState;
impl SchedulingState { pub fn state_here(&self) {} }
pub type Scheduling = SchedulingState;
pub type Scheduling2 = Scheduling;
pub struct Thread { scheduling: Scheduling2 }
impl Thread { pub fn state(&self) { self.scheduling.state_here() } }
"#,
    )]);
    assert_eq!(
        program.wrappers.get(&item(&program, "Thread::state")),
        Some(&Wrapper::Forwarder {
            target: item(&program, "SchedulingState::state_here"),
            fields: vec![member(&program, "Thread", "scheduling")],
        })
    );
}

#[test]
fn an_impl_for_an_alias_of_a_slice_or_a_vec_is_not_written_for_the_element() {
    for held in ["[Q]", "[Q; 2]", "Vec<Q>"] {
        let program = rust(&[(
            "src/lib.rs",
            &format!(
                r#"
pub trait Sum {{ fn total(&self) -> u32; }}
pub struct Q {{ tag: u32 }}
impl Q {{ pub fn total(&self) -> u32 {{ self.tag }} }}
pub type Qs = {held};
impl Sum for Qs {{ fn total(&self) -> u32 {{ 0 }} }}
pub fn one(q: &Q) -> u32 {{ q.total() }}
pub fn first(qs: &Qs) -> u32 {{ qs[0].tag }}
"#
            ),
        )]);
        let qs = item(&program, "Qs");
        let block = program
            .items
            .iter()
            .find(|item| item.kind == ItemKind::Impl && item.trait_impl)
            .expect("the trait impl block exists");
        assert_eq!(block.parent, Some(qs), "`impl Sum for {held}` is for `Qs`");
        let one = item(&program, "one");
        assert!(
            to(&program, &[item(&program, "Q::total")])
                .iter()
                .any(|reference| reference.holder == Some(one)),
            "a call on a `Q` names `Q`'s own method, with `Qs = {held}`"
        );
        let first = item(&program, "first");
        assert!(
            to(&program, &[member(&program, "Q", "tag")])
                .iter()
                .any(|reference| reference.holder == Some(first)),
            "an element of a `Qs = {held}` is a `Q`"
        );
    }
}

#[test]
fn a_slice_or_an_array_is_written_the_same_in_every_language() {
    use super::types::{Written, written};
    use crate::ir::{Form, Type};
    use crate::language::Language;
    let of = |name: &str, form: Form| {
        let mut ty = Type::new(name, 1).formed(form);
        ty.args = vec![Type::new("Q", 1)];
        ty
    };
    let element = Written {
        path: vec!["Q".to_owned()],
        args: Vec::new(),
    };
    let expected = Written {
        path: vec!["[]".to_owned()],
        args: vec![element],
    };
    for (language, ty) in [
        (Language::Rust, of("[]", Form::Slice)),
        (Language::Rust, of("[]", Form::Array)),
        (Language::Go, of("[]", Form::Slice)),
        (Language::Go, of("[4]", Form::Array)),
        (Language::TypeScript, of("[]", Form::Array)),
        (Language::Swift, of("[]", Form::Array)),
        (Language::Java, of("[]", Form::Array)),
        (Language::Kotlin, of("[]", Form::Array)),
    ] {
        assert_eq!(
            written(language, &ty).as_ref(),
            Some(&expected),
            "`{}` in {language:?}",
            ty.name
        );
    }
}

#[test]
fn cross_crate_trait_impls_do_not_attach_to_foreign_types() {
    let program = program_with(
        &[
            (
                "Cargo.toml",
                "[workspace]\nmembers = [\"foreign\", \"local\"]\nresolver = \"3\"\n",
            ),
            (
                "foreign/Cargo.toml",
                "[package]\nname = \"foreign\"\nversion = \"0.1.0\"\n",
            ),
            ("foreign/src/lib.rs", "pub struct Entry;\n"),
            (
                "local/Cargo.toml",
                "[package]\nname = \"local\"\nversion = \"0.1.0\"\n\n[dependencies]\nforeign = { path = \"../foreign\" }\n",
            ),
            (
                "local/src/lib.rs",
                "use foreign::Entry;\nimpl From<u32> for Entry {\n    fn from(_: u32) -> Self { Entry }\n}\n",
            ),
        ],
        &[&RustFrontend],
    );
    let from = program
        .items
        .iter()
        .find(|item| item.kind == ItemKind::Function && item.name.ends_with("from"))
        .expect("the trait's method is an item");
    assert_eq!(from.parent, None);
    assert!(from.trait_impl);
}

#[test]
fn child_module_imports_private_ancestor_types() {
    let program = rust(&[
        ("src/lib.rs", "mod socket;\n"),
        ("src/socket/mod.rs", "mod options;\nstruct Socket;\n"),
        (
            "src/socket/options.rs",
            "use crate::socket::Socket;\nimpl Socket {\n    fn flag(&self) {}\n}\n",
        ),
    ]);
    assert_eq!(
        program.items[item(&program, "Socket::flag").index()].parent,
        Some(item(&program, "Socket"))
    );
}

#[test]
fn a_path_through_a_shared_package_node_sees_only_its_own_crates_imports() {
    // `src/lib.rs` and `src/main.rs` are two crates on one node, and each
    // imports a different `Store` under the same name.
    let program = rust(&[
        (
            "src/lib.rs",
            "pub mod first;\npub mod make;\npub mod second;\nuse crate::first::Store;\n",
        ),
        ("src/first.rs", "pub struct Store;\n"),
        ("src/second.rs", "pub struct Store;\n"),
        ("src/make.rs", "pub fn take(_s: crate::Store) {}\n"),
        (
            "src/main.rs",
            "use p::second::Store;\nmod cli;\nfn main() {}\n",
        ),
        ("src/cli.rs", "pub fn run(_s: crate::Store) {}\n"),
    ]);
    let store_of = |path: &str| -> Vec<&str> {
        written_in(&program, path)
            .iter()
            .filter_map(|reference| program.items[reference.item.index()].file)
            .map(|file| program.files[file.index()].path.as_str())
            .collect()
    };
    assert_eq!(store_of("src/make.rs"), ["src/first.rs"]);
    assert_eq!(store_of("src/cli.rs"), ["src/second.rs"]);
}

#[test]
fn a_crate_root_and_a_test_naming_the_library_each_see_their_own_crates_names() {
    let program = rust(&[
        (
            "src/lib.rs",
            "pub mod first;\npub mod second;\nuse crate::first::Store;\n\
             pub fn take(_a: crate::Store, _b: Store) {}\n",
        ),
        ("src/first.rs", "pub struct Store;\n"),
        ("src/second.rs", "pub struct Store;\n"),
        (
            "src/main.rs",
            "use p::second::Store;\nfn run(_a: crate::Store, _b: Store) {}\nfn main() {}\n",
        ),
        ("tests/it.rs", "fn check(_s: p::second::Store) {}\n"),
    ]);
    let store_of = |path: &str| -> Vec<&str> {
        written_in(&program, path)
            .iter()
            .filter_map(|reference| program.items[reference.item.index()].file)
            .map(|file| program.files[file.index()].path.as_str())
            .collect()
    };
    assert_eq!(store_of("src/lib.rs"), ["src/first.rs", "src/first.rs"]);
    assert_eq!(store_of("src/main.rs"), ["src/second.rs", "src/second.rs"]);
    assert_eq!(store_of("tests/it.rs"), ["src/second.rs"]);
}

#[test]
fn an_import_crosses_only_its_own_crates_private_import_of_a_module() {
    // `parts` is a private alias of a module in both crates of the package:
    // the library's names `first`, the binary's `second`. An import written
    // through it is bound once the alias is, and crosses its own crate's.
    let files = |library_alias: &str| {
        let library = format!("pub mod first;\npub mod make;\npub mod second;\n{library_alias}");
        rust(&[
            ("src/lib.rs", &library),
            ("src/first.rs", "pub struct Store;\n"),
            ("src/second.rs", "pub struct Store;\n"),
            (
                "src/make.rs",
                "use crate::parts::Store;\npub fn take(_s: Store) {}\n",
            ),
            (
                "src/main.rs",
                "use p::second as parts;\nmod cli;\nfn main() {}\n",
            ),
            (
                "src/cli.rs",
                "use crate::parts::Store;\npub fn run(_s: Store) {}\n",
            ),
        ])
    };
    let store_of = |program: &Program, path: &str| -> Vec<String> {
        written_in(program, path)
            .iter()
            .filter_map(|reference| program.items[reference.item.index()].file)
            .map(|file| program.files[file.index()].path.clone())
            .collect()
    };
    let program = files("use crate::first as parts;\n");
    assert_eq!(store_of(&program, "src/make.rs"), ["src/first.rs"]);
    assert_eq!(store_of(&program, "src/cli.rs"), ["src/second.rs"]);
    // Without the library's own alias, its import names nothing: the
    // binary's alias is not the library's.
    let program = files("");
    assert_eq!(store_of(&program, "src/make.rs"), Vec::<String>::new());
    assert_eq!(store_of(&program, "src/cli.rs"), ["src/second.rs"]);
}

#[test]
fn another_crate_roots_declaration_does_not_hide_a_module_of_the_library() {
    // The bench's `fn server` lands on the package node beside the library's
    // `mod server`, and the bench's own `use p::server` is not the library's.
    let program = rust(&[
        ("src/lib.rs", "pub mod client;\npub mod server;\n"),
        ("src/server.rs", "pub struct Peer;\n"),
        ("src/client.rs", "pub fn take(_p: crate::server::Peer) {}\n"),
        (
            "benches/main.rs",
            "use p::server;\nfn server() {}\nfn main() {\n    server();\n}\n",
        ),
    ]);
    let items: Vec<ItemId> = written_in(&program, "src/client.rs")
        .iter()
        .map(|reference| reference.item)
        .collect();
    assert_eq!(items, [item(&program, "Peer")]);
}

#[test]
fn a_crate_sees_its_own_declaration_on_a_shared_node_under_another_roots_of_the_same_name() {
    // The library's private `fn dump_err` and the integration test's share
    // the package node and the name.
    let program = rust(&[
        ("src/lib.rs", "mod generic;\nfn dump_err() {}\n"),
        (
            "src/generic.rs",
            "pub fn run() {\n    super::dump_err();\n}\n",
        ),
        (
            "tests/it.rs",
            "fn dump_err() {}\n#[test]\nfn runs() {\n    dump_err();\n}\n",
        ),
    ]);
    let files: Vec<&str> = written_in(&program, "src/generic.rs")
        .iter()
        .filter_map(|reference| program.items[reference.item.index()].file)
        .map(|file| program.files[file.index()].path.as_str())
        .collect();
    assert_eq!(files, ["src/lib.rs"]);
}

#[test]
fn transparent_methods_preserve_the_peeled_receiver_type() {
    let program = rust(&[(
        "src/lib.rs",
        r#"
pub struct Ends { top: u32 }
pub struct Walk { ends: Option<Ends> }
impl Walk {
    pub fn next(&mut self) {
        let e = self.ends.as_mut();
        let _ = e.top;
    }
}
"#,
    )]);
    assert_eq!(to(&program, &[member(&program, "Ends", "top")]).len(), 1);
}

#[test]
fn escaping_fields_are_public_ones_and_ones_unplaced_code_may_reach() {
    let program = rust(&[
        ("src/lib.rs", "mod ring;\nmod other;\n"),
        (
            "src/ring.rs",
            r#"
pub struct Queue { pub pub_f: u32, extent: u32, limit: u32, owners: u32 }
impl Queue {
    pub fn get_owners(&self) -> u32 { self.owners }
}
fn outsider_same(unknown: Thing) {
    let _ = unknown.extent;
}
"#,
        ),
        (
            "src/other.rs",
            r#"
fn outsider_other(unknown: Thing) {
    let _ = unknown.limit;
    unknown.get_owners();
}
"#,
        ),
    ]);
    let escapes = |name: &str| program.items[member(&program, "Queue", name).index()].may_escape;
    assert!(escapes("pub_f"), "a public field");
    assert!(
        escapes("extent"),
        "named by an access no def answers in its module"
    );
    assert!(!escapes("limit"), "named so only in another module");
    assert!(escapes("owners"), "lent by a getter an unplaced call names");
}

#[test]
fn cpp_binds_only_unique_names_visible_through_the_files_own_includes() {
    let program = program_with(
        &[
            (
                "api.hpp",
                "namespace api { int count(); int read(int); int read(double); }",
            ),
            ("public.hpp", "#include \"api.hpp\"\n"),
            (
                "impl.cpp",
                "#include \"api.hpp\"\nnamespace api { int count() { return 1; } }",
            ),
            (
                "client.cpp",
                "#include \"public.hpp\"\nint run() { return api::count() + api::read(1); }",
            ),
            (
                "helper.cpp",
                "static int count() { return 3; }\nint here() { return count(); }",
            ),
            (
                "other.cpp",
                "static int count() { return 2; }\nint local() { return count(); }",
            ),
        ],
        &[&crate::treesitter::lang::cpp::CppFrontend],
    );
    let count = item(&program, "api::count");
    assert_eq!(
        program
            .items
            .iter()
            .filter(|i| i.name == "api::count")
            .count(),
        1
    );
    assert_eq!(
        program.files[program.items[count.index()].file.unwrap().index()].path,
        "impl.cpp"
    );
    let calls: Vec<_> = written_in(&program, "client.cpp")
        .into_iter()
        .filter(|r| program.items[r.item.index()].kind == ItemKind::Function)
        .map(|r| r.item)
        .collect();
    assert_eq!(calls, [count]);
    for path in ["helper.cpp", "other.cpp"] {
        let calls = written_in(&program, path);
        assert_eq!(calls.len(), 1);
        let target = &program.items[calls[0].item.index()];
        assert_eq!(target.name, "count");
        assert_eq!(program.files[target.file.unwrap().index()].path, path);
    }
}

#[test]
fn cpp_call_returns_the_function_result_and_never_the_callable_object() {
    let program = program_with(
        &[(
            "shop.cpp",
            r#"
struct Result { int size(); };
struct Factory { Result operator()(); int size(); };
Result make();
int known() { return make().size(); }
int uncertain(Factory f) { return f().size(); }
"#,
        )],
        &[&crate::treesitter::lang::cpp::CppFrontend],
    );
    let size = member(&program, "Result", "size");
    let known = item(&program, "known");
    assert!(
        to(&program, &[size])
            .iter()
            .any(|r| r.holder == Some(known))
    );
    assert!(to(&program, &[member(&program, "Factory", "size")]).is_empty());
}

#[test]
fn cpp_arrow_resolves_raw_pointers_and_leaves_overloaded_arrows_unbound() {
    let program = program_with(
        &[(
            "queue.cpp",
            r#"
struct Queue { int size(); int count() { return this->size(); } };
struct Handle { Queue* operator->(); int size(); };
int raw(Queue* q) { return q->size(); }
int reference(Queue& q) { return q.size(); }
int object(Handle h) { return h.size(); }
int overloaded(Handle h) { return h->size(); }
"#,
        )],
        &[&crate::treesitter::lang::cpp::CppFrontend],
    );
    for (owner, callers) in [
        ("Queue", vec!["Queue::count", "raw", "reference"]),
        ("Handle", vec!["object"]),
    ] {
        let refs = to(&program, &[member(&program, owner, "size")]);
        assert_eq!(refs.len(), callers.len());
        for caller in callers {
            assert!(
                refs.iter()
                    .any(|r| r.holder == Some(item(&program, caller))),
                "{caller}"
            );
        }
    }
}

#[test]
fn cpp_lambda_bindings_shadow_only_inside_their_lexical_scope() {
    let program = program_with(
        &[(
            "calls.cpp",
            r#"struct Left { void hit(); };
struct Right { void hit(); };
void run(Left item, Right right) {
    auto task = [item = right, keep = item](Right arg) {
        item.hit();
        keep.hit();
        { Left arg; arg.hit(); }
        [&] { arg.hit(); }();
    };
    item.hit();
}
"#,
        )],
        &[&crate::treesitter::lang::cpp::CppFrontend],
    );
    for (class, lines) in [("Left", vec![6, 7, 10]), ("Right", vec![5, 8])] {
        let mut found: Vec<_> = to(&program, &[member(&program, class, "hit")])
            .into_iter()
            .map(|r| r.line)
            .collect();
        found.sort();
        assert_eq!(found, lines, "{class}::hit");
    }
}

#[test]
fn cpp_namespace_lookup_observes_declaration_and_include_order() {
    let program = program_with(
        &[
            ("api.hpp", "namespace n { void included(); }"),
            ("public.hpp", "#include \"api.hpp\""),
            (
                "main.cpp",
                r#"void target(); void included();
namespace n { void early() { target(); included(); } void target() {} }
#include "public.hpp"
namespace n { void late() { target(); included(); } }"#,
            ),
        ],
        &[&crate::treesitter::lang::cpp::CppFrontend],
    );
    for (caller, targets) in [
        ("n::early", ["target", "included"]),
        ("n::late", ["n::target", "n::included"]),
    ] {
        let holder = Some(item(&program, caller));
        for target in targets {
            assert!(
                to(&program, &[item(&program, target)])
                    .iter()
                    .any(|r| r.holder == holder),
                "{caller} -> {target}"
            );
        }
    }
}

#[test]
fn cpp_constructor_does_not_hide_receiver_type_or_later_fields() {
    let program = program_with(
        &[(
            "box.cpp",
            "struct Box { Box(); int get() { return this->value; } int value; };",
        )],
        &[&crate::treesitter::lang::cpp::CppFrontend],
    );
    let field = member(&program, "Box", "value");
    assert!(
        to(&program, &[field])
            .iter()
            .any(|r| r.holder == Some(member(&program, "Box", "get")))
    );
}

#[test]
fn cpp_loop_catch_and_structured_binding_names_are_locals_and_not_members() {
    let program = program_with(
        &[(
            "point.cpp",
            r#"
#include <vector>
struct Point {
    int x, y, z;
    int sum(const std::vector<int>& xs) const;
};
int Point::sum(const std::vector<int>& xs) const {
    int total = 0;
    for (int x : xs) { total += x; }
    for (auto& [y, z] : pairs()) { total += y + z; }
    try { total += 1; } catch (const int& y) { total += y; }
    auto [z, w] = pair();
    return total + z;
}
"#,
        )],
        &[&crate::treesitter::lang::cpp::CppFrontend],
    );
    for field in ["x", "y", "z"] {
        assert!(
            to(&program, &[member(&program, "Point", field)]).is_empty(),
            "{field}"
        );
    }
}

#[test]
fn cpp_a_name_a_derived_class_does_not_declare_binds_to_nothing_outside_it() {
    let program = program_with(
        &[(
            "tick.cpp",
            r#"
void tick() {}
struct Base { void tick() {} };
struct Derived : Base { void run() { tick(); } };
struct Alone { void run() { tick(); } };
"#,
        )],
        &[&crate::treesitter::lang::cpp::CppFrontend],
    );
    let callers: Vec<_> = to(&program, &[item(&program, "tick")])
        .iter()
        .filter_map(|r| r.holder)
        .collect();
    assert_eq!(callers, [item(&program, "Alone::run")]);
}

#[test]
fn cpp_a_qualified_definition_has_this_only_when_its_qualifier_is_a_class() {
    let workspace = crate::analysis::tests::workspace(&[
        ("CMakeLists.txt", "project(q)\n"),
        (
            "queue.cpp",
            "struct Queue { void push(); };\nvoid ns::free_fn() {}\nvoid Queue::push() {}\n",
        ),
    ]);
    let receivers: Vec<_> = workspace
        .defs
        .iter()
        .filter(|def| def.kind == crate::ir::DefKind::Function)
        .map(|def| {
            let receiver = def.params.first().is_some_and(|param| param.receiver);
            (def.name.as_str(), receiver, def.of.is_some())
        })
        .collect();
    assert_eq!(
        receivers,
        [("ns::free_fn", false, false), ("Queue::push", true, true)]
    );
}
