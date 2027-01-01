//! What Go's lowering writes of a file: its imports, its types and their
//! fields as written, its methods and their receivers, what a function binds
//! its locals to, and test files.

use std::path::PathBuf;

use super::*;
use crate::ir::Kind;
use crate::tree::Tree;
use crate::treesitter::lowered::{Decl, Init};

fn discovered(rel_path: &str, is_test: bool) -> DiscoveredFile {
    let module = Tree::new().root();
    DiscoveredFile {
        abs_path: PathBuf::from(rel_path),
        rel_path: rel_path.to_owned(),
        module_id: module,
        package_id: module,
        language: Language::Go,
        is_test,
    }
}

fn lowered(source: &str) -> Lowered {
    lower(&discovered("queue/queue.go", false), source)
}

/// The decl of `kind` named `name`, and its index.
fn decl<'a>(lowered: &'a Lowered, name: &str, kind: DefKind) -> (usize, &'a Decl) {
    lowered
        .decls
        .iter()
        .enumerate()
        .find(|(_, decl)| decl.name == name && decl.def.kind == kind)
        .unwrap_or_else(|| panic!("no {kind:?} `{name}`"))
}

fn field_names(lowered: &Lowered, parent: usize) -> Vec<&str> {
    lowered
        .decls
        .iter()
        .filter(|decl| decl.def.kind == DefKind::Field && decl.parent == Some(parent))
        .map(|decl| decl.name.as_str())
        .collect()
}

/// A type as `name[arg, ..]`.
fn written(ty: &ir::Type) -> String {
    if ty.args.is_empty() {
        return ty.name.clone();
    }
    let args: Vec<String> = ty.args.iter().map(written).collect();
    format!("{}[{}]", ty.name, args.join(", "))
}

#[test]
fn a_full_slice_is_an_index_with_each_bound() {
    let lowered =
        lowered("package queue\nfunc slice(x []int, i, j, k int) []int { return x[i:j:k] }");
    let (_, function) = decl(&lowered, "slice", DefKind::Function);
    let body = function.def.body.as_ref().unwrap();
    let index = &body.children[0].children[0];
    assert_eq!((index.kind, index.name()), (Kind::Index, "[:]"));
    let names: Vec<_> = index.children.iter().map(ir::Node::name).collect();
    assert_eq!(names, ["x", "i", "j", "k"]);
}

#[test]
fn imports_bind_the_package_name_an_unaliased_import_uses() {
    let lowered = lowered(
        r#"
package queue

import (
	"fmt"
	"example.com/shop/queue/ring"
	. "example.com/shop/queue/items"
	_ "example.com/shop/queue/side"
	alias "example.com/shop/queue/inner"
	"example.com/shop/queue/v2"
)

func NewQueue() *Queue { return nil }
"#,
    );
    let kinds: Vec<String> = lowered
        .imports
        .iter()
        .map(|import| match &import.kind {
            ImportKind::Namespace { alias } => alias.clone(),
            ImportKind::Glob => ".".to_owned(),
            ImportKind::SideEffect => "_".to_owned(),
            other => panic!("unexpected import kind: {other:?}"),
        })
        .collect();
    assert_eq!(kinds, ["fmt", "ring", ".", "_", "alias", "queue"]);
    assert_eq!(
        lowered.imports[1].specifier.as_deref(),
        Some("example.com/shop/queue/ring")
    );
    assert_eq!(
        lowered.imports[1].path,
        ["example.com", "shop", "queue", "ring"]
    );
}

#[test]
fn a_struct_declares_its_fields_with_their_written_types() {
    let lowered = lowered(
        r#"
package queue

type Item struct {
	ID   int
	Tags []string
}

type Queue struct {
	items []Item
	meta  map[string][]Item
	next  *Item
	tags  [3]string
}

type Store interface {
	Put(item Item) error
	Len() int
}

type Alias = Queue

type Wrapper struct {
	Item
	name string
}
"#,
    );
    let (queue, _) = decl(&lowered, "Queue", DefKind::Type);
    assert_eq!(
        field_names(&lowered, queue),
        ["items", "meta", "next", "tags"]
    );
    let ty = |name: &str| {
        let (_, field) = decl(&lowered, name, DefKind::Field);
        written(field.def.ty.as_ref().expect("a written type"))
    };
    assert_eq!(ty("items"), "[][Item]");
    assert_eq!(ty("meta"), "map[string, [][Item]]");
    assert_eq!(ty("next"), "*[Item]", "`*Item` is a pointer");
    assert_eq!(ty("tags"), "[3][string]");
    let (wrapper, _) = decl(&lowered, "Wrapper", DefKind::Type);
    assert_eq!(
        field_names(&lowered, wrapper),
        ["Item", "name"],
        "an embedded field takes its type's name"
    );
    let (store, _) = decl(&lowered, "Store", DefKind::Type);
    let (_, len) = decl(&lowered, "Len", DefKind::Function);
    assert_eq!(len.parent, Some(store));
    assert!(len.def.params.first().is_some_and(|param| param.receiver));
    assert!(len.def.exported);
    let (_, put) = decl(&lowered, "Put", DefKind::Function);
    let item = put
        .def
        .params
        .iter()
        .find(|param| !param.receiver)
        .expect("a parameter");
    assert_eq!(item.name, "item");
    assert_eq!(item.ty.as_ref().map(written).as_deref(), Some("Item"));
    assert!(decl(&lowered, "Alias", DefKind::Type).1.def.exported);
    assert!(!decl(&lowered, "items", DefKind::Field).1.def.exported);
}

#[test]
fn a_method_is_written_in_an_impl_of_its_receivers_type() {
    let lowered = lowered(
        r#"
package queue

type Queue struct {
	items []Item
}

func (q *Queue) Push(item Item) {
	q.items = append(q.items, item)
}

func (q Queue) Len() int {
	return len(q.items)
}

func (Queue) Zero() int {
	return 0
}
"#,
    );
    let receiver = |name: &str| {
        let (_, method) = decl(&lowered, name, DefKind::Function);
        let receiver = method.def.params.first().expect("a receiver");
        assert!(receiver.receiver, "{name}");
        receiver.ty.as_ref().map(written)
    };
    assert_eq!(
        receiver("Push").as_deref(),
        Some("*[Queue]"),
        "a pointer receiver can write"
    );
    let (_, push) = decl(&lowered, "Push", DefKind::Function);
    let block = &lowered.decls[push.parent.expect("an impl block")];
    assert_eq!(block.def.kind, DefKind::Impl);
    assert_eq!(
        block.def.ty.as_ref().map(written).as_deref(),
        Some("*[Queue]"),
        "the block is named by the receiver's type as written"
    );
    assert_eq!(
        receiver("Len").as_deref(),
        Some("Queue"),
        "a value receiver reads a copy"
    );
    receiver("Zero");
    let (_, zero) = decl(&lowered, "Zero", DefKind::Function);
    assert!(
        zero.def.body.is_some(),
        "an unnamed receiver still declares the method"
    );
    let (_, len) = decl(&lowered, "Len", DefKind::Function);
    assert_eq!(len.def.ty.as_ref().map(written).as_deref(), Some("int"));
}

#[test]
fn locals_are_bound_to_what_their_initializers_give_them() {
    let lowered = lowered(
        r#"
package queue

func Build() {
	q := NewQueue()
	r := &Queue{}
	var x Queue
	var y, z Queue
	w := q.items
	q2, err := NewQueue()
	_, _, _, _, _, _, _ = q, r, x, y, z, w, q2
	_ = err
}
"#,
    );
    let (_, build) = decl(&lowered, "Build", DefKind::Function);
    let local = |name: &str| {
        build
            .bindings
            .iter()
            .find(|binding| binding.name == name)
            .unwrap_or_else(|| panic!("no local `{name}`"))
    };
    let value = |name: &str| match &local(name).init {
        Some(Init::Value(value)) => value.clone(),
        other => panic!("`{name}` is bound to no value: {other:?}"),
    };
    let q = value("q");
    assert_eq!(q.kind, Kind::Call);
    assert_eq!(q.children[0].name(), "NewQueue");
    let r = value("r");
    assert_eq!((r.kind, r.children[0].kind), (Kind::Address, Kind::New));
    assert_eq!(r.children[0].name(), "Queue");
    assert!(local("r").declared.is_none());
    assert_eq!(
        local("x").declared.as_ref().map(written).as_deref(),
        Some("Queue")
    );
    assert!(local("y").init.is_none());
    assert_eq!(
        local("z").declared.as_ref().map(written).as_deref(),
        Some("Queue")
    );
    let w = value("w");
    assert_eq!((w.kind, w.name()), (Kind::Field, "items"));
    assert_eq!(w.children[0].name(), "q");
    assert_eq!(value("q2").kind, Kind::Call);
    assert!(local("err").init.is_none(), "a second name gets no value");
}

#[test]
fn a_function_returns_all_its_results_as_one_tuple() {
    let lowered = lowered(
        r#"
package queue

func NewQueue() (*Queue, error) {
	return &Queue{}, nil
}

func Count() (int, error) {
	return 0, nil
}
"#,
    );
    let returns = |name: &str| {
        let (_, function) = decl(&lowered, name, DefKind::Function);
        function.def.ty.as_ref().map(written)
    };
    assert_eq!(returns("NewQueue").as_deref(), Some("()[*[Queue], error]"));
    assert_eq!(returns("Count").as_deref(), Some("()[int, error]"));
}

#[test]
fn test_files_mark_their_declarations() {
    let lowered = lower(
        &discovered("queue/queue_test.go", true),
        r#"
package queue

import "testing"

func TestPush(t *testing.T) {
	q := NewQueue()
	q.Push(Item{})
}
"#,
    );
    assert!(lowered.test);
    assert!(lowered.decls.iter().all(|decl| decl.def.test));
}
