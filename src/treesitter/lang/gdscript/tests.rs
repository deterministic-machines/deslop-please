//! A Godot project, discovered, lowered and bound, as the lints read it.

use std::fs;
use std::path::Path;

use super::GDScriptFrontend;
use crate::analysis::{ItemId, ItemKind, Program, Wrapper};
use crate::configuration::Configuration;
use crate::lint::{self, Diagnostic, Lint};
use crate::treesitter::lang::{TempWorkspace, program_of};

fn write(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(&path, contents).expect("write fixture file");
}

fn analyze(root: &Path) -> (Program, Vec<Diagnostic>) {
    let program = program_of(
        root,
        &GDScriptFrontend::default(),
        &Configuration::default(),
    );
    let diagnostics = lint::check(&program, None);
    (program, diagnostics)
}

fn item(program: &Program, name: &str, kind: ItemKind) -> ItemId {
    program
        .items
        .iter()
        .position(|item| item.name == name && item.kind == kind)
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no {kind:?} named {name}"))
}

fn member(program: &Program, type_name: &str, member: &str) -> ItemId {
    let owner = item(program, type_name, ItemKind::Type);
    let field = format!("{type_name}::{member}");
    program
        .items
        .iter()
        .position(|item| item.parent == Some(owner) && (item.name == member || item.name == field))
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no {type_name}.{member}"))
}

/// The names of the functions that hold a reference to `target`.
fn holders(program: &Program, target: ItemId) -> Vec<&str> {
    let mut holders: Vec<&str> = program
        .references
        .iter()
        .filter(|reference| reference.item == target)
        .filter_map(|reference| reference.holder)
        .map(|holder| program.items[holder.index()].name.as_str())
        .collect();
    holders.sort_unstable();
    holders.dedup();
    holders
}

const PROJECT: &str = "config_version=5\n\n[autoload]\n\nLedger=\"*res://core/ledger.gd\"\n";

const QUEUE: &str = "class_name RunQueue\nextends RefCounted\n\
                     var items: Array[int] = []\n\
                     var _limit := 4\n\
                     func full() -> bool:\n\treturn items.size() >= _limit\n\
                     func contents() -> Array[int]:\n\treturn items\n";

#[test]
fn a_getter_hands_a_field_out_and_its_users_leak_it() {
    let temp = TempWorkspace::new("gd-getter");
    let root = temp.path();
    write(root, "project.godot", PROJECT);
    write(root, "core/queue.gd", QUEUE);
    write(
        root,
        "world/use.gd",
        "extends Node\n\
         func grow(queue: RunQueue) -> void:\n\tqueue.contents().append(1)\n",
    );
    let (program, diagnostics) = analyze(root);
    let items = member(&program, "RunQueue", "items");
    let contents = member(&program, "RunQueue", "contents");
    match program.wrappers.get(&contents) {
        Some(Wrapper::Accessor { lent, .. }) => assert_eq!(lent, &[items]),
        other => panic!("RunQueue.contents is no accessor: {other:?}"),
    }
    let leak = diagnostics
        .iter()
        .find(|diagnostic| diagnostic.lint == Lint::FieldLeak)
        .expect("items leaks through its getter");
    assert_eq!(leak.key, "core/queue/RunQueue::items");
    assert!(
        leak.notes.iter().any(|note| note.contains(", through ")),
        "{:?}",
        leak.notes
    );
}

#[test]
fn locals_are_typed_by_annotations_casts_constructors_and_autoloads() {
    let temp = TempWorkspace::new("gd-locals");
    let root = temp.path();
    write(root, "project.godot", PROJECT);
    write(root, "core/queue.gd", QUEUE);
    write(
        root,
        "core/ledger.gd",
        "extends Node\nvar queue := RunQueue.new()\n",
    );
    write(
        root,
        "world/use.gd",
        "extends Node\n\
         func typed(queue: RunQueue) -> bool:\n\treturn queue.full()\n\
         func cast(node: Object) -> bool:\n\tvar queue = node as RunQueue\n\treturn queue.full()\n\
         func made() -> bool:\n\tvar queue := RunQueue.new()\n\treturn queue.full()\n\
         func autoload() -> bool:\n\treturn Ledger.queue.full()\n\
         func unknown(queue) -> bool:\n\treturn queue.full()\n",
    );
    let (program, _) = analyze(root);
    let full = member(&program, "RunQueue", "full");
    assert_eq!(
        holders(&program, full),
        ["autoload", "cast", "made", "typed"]
    );
}

#[test]
fn a_subclass_has_the_members_of_the_script_it_extends() {
    let temp = TempWorkspace::new("gd-extends");
    let root = temp.path();
    write(root, "project.godot", PROJECT);
    write(
        root,
        "world/base_cart.gd",
        "class_name BaseCart\nextends Node3D\nvar load_kg := 0.0\n\
         func add(kg: float) -> void:\n\tload_kg += kg\n",
    );
    write(
        root,
        "world/cart.gd",
        "extends \"res://world/base_cart.gd\"\n\
         func fill() -> void:\n\tadd(1.0)\n\tposition.x = 0.0\n",
    );
    write(
        root,
        "world/truck.gd",
        "extends BaseCart\nfunc empty() -> void:\n\tadd(-load_kg)\n",
    );
    let (program, _) = analyze(root);
    let add = member(&program, "BaseCart", "add");
    assert_eq!(holders(&program, add), ["empty", "fill"]);
    let load = member(&program, "BaseCart", "load_kg");
    assert!(holders(&program, load).contains(&"empty"));
}

#[test]
fn tests_addons_and_ignored_directories_raise_nothing() {
    let temp = TempWorkspace::new("gd-skip");
    let root = temp.path();
    write(root, "project.godot", PROJECT);
    write(root, "core/queue.gd", QUEUE);
    let poke = "extends Node\nfunc poke(queue: RunQueue) -> void:\n\tqueue.items.clear()\n";
    write(root, "tests/test_queue.gd", poke);
    write(root, "addons/tool/poke.gd", poke);
    write(root, "shots/.gdignore", "");
    write(root, "shots/poke.gd", poke);
    let (program, diagnostics) = analyze(root);
    let paths: Vec<&str> = program
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(paths, ["core/queue.gd", "tests/test_queue.gd"]);
    assert!(program.files[1].test);
    assert!(
        diagnostics
            .iter()
            .all(|diagnostic| diagnostic.lint != Lint::FieldLeak),
        "{diagnostics:?}"
    );
}
