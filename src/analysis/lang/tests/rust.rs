//! Rust's rules, on what the producer writes of Rust.

use super::*;
use crate::analysis::lang::holds_nothing;

fn rust(source: &str) -> Workspace {
    workspace(&[
        (
            "Cargo.toml",
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
        ),
        ("src/lib.rs", source),
    ])
}

fn computes(workspace: &Workspace, name: &str) -> bool {
    body_of(workspace, Language::Rust, name).computes
}

#[test]
fn a_marker_field_holds_nothing() {
    let workspace =
        rust("pub struct Queue { pub items: Vec<u32>, head: usize, marker: PhantomData<fn()> }\n");
    let ty = |name: &str| def(&workspace, name).ty.as_ref().expect("a field's type");
    assert!(holds_nothing(Some(Language::Rust), ty("Queue::marker")));
    assert!(!holds_nothing(Some(Language::Rust), ty("Queue::items")));
}

#[test]
fn a_body_computes_when_it_works_something_out() {
    let workspace = rust(
        r#"
struct Queue { items: Vec<u32>, head: usize }
impl Queue {
fn len(&self) -> usize { self.items.len() }
fn make() -> Queue { Queue { items: Vec::new(), head: 0 } }
}
fn plain(q: &Queue) -> usize { let head = q.head; head }
fn adds(a: usize, b: usize) -> usize { a + b }
fn branches(q: &Queue) -> usize { if q.head > 0 { 0 } else { 1 } }
fn borrow(q: &Queue) -> &[u32] { &q.items }
fn derefs(q: &Queue) -> usize { *&q.head }
fn clones(q: &Queue) -> Queue { q.clone() }
fn makes() -> Queue { Queue::new() }
fn checks(q: &Queue) -> bool { q.items.len() > 1 }
"#,
    );
    for name in ["adds", "branches", "makes", "checks"] {
        assert!(computes(&workspace, name), "{name}");
    }
    for name in ["plain", "borrow", "derefs", "clones"] {
        assert!(!computes(&workspace, name), "{name}");
    }
    assert!(def(&workspace, "Queue::make").params.is_empty());
}

#[test]
fn a_forwarder_passes_its_parameters_to_one_call() {
    let workspace = rust(
        r#"
struct Wrapper { inner: Vec<u32> }
impl Wrapper {
fn push(&self, task: u32) -> bool { self.inner.push(task) }
fn get(&self, key: &u32) -> Option<u32> { self.inner.get(key) }
fn span(&self, raw: u32) -> u32 { helper(self, raw) }
fn bound(&self) -> u32 { self.target(self.inner) }
fn added(&self, x: u32) -> u32 { self.inner.get(x + 1) }
fn twice(&self, x: u32) -> u32 { let y = self.inner.get(x); y }
fn plain(x: u32) -> u32 { helper(x) }
fn unary(&self, x: i32) -> i32 { helper(-x) }
fn associated(&self, x: u32) -> u32 { Self::plain(x) }
fn tail(&self, x: u32) -> u32 { return helper(x); }
fn commented(&self, x: u32) -> u32 {
    // a note
    helper(x)
}
}
"#,
    );
    let forwarding = |name: &str| {
        let body = body_of(&workspace, Language::Rust, &format!("Wrapper::{name}"));
        body.forwarding.map(|forwarding| {
            (
                forwarding.callee.kind,
                forwarding.callee.name().to_owned(),
                field_names(&forwarding.fields),
            )
        })
    };
    assert_eq!(
        forwarding("push"),
        Some((Kind::Field, "push".to_owned(), vec!["inner".to_owned()]))
    );
    assert_eq!(
        forwarding("get"),
        Some((Kind::Field, "get".to_owned(), vec!["inner".to_owned()]))
    );
    assert_eq!(
        forwarding("span"),
        Some((Kind::Name, "helper".to_owned(), vec![]))
    );
    for name in ["bound", "added", "twice", "unary"] {
        assert_eq!(forwarding(name), None, "{name}");
    }
    for name in ["plain", "tail", "associated"] {
        assert!(forwarding(name).is_some(), "{name}");
    }
    assert_eq!(
        forwarding("commented"),
        Some((Kind::Name, "helper".to_owned(), vec![]))
    );
}

#[test]
fn an_accessor_lends_writes_or_reads_the_fields_of_its_receiver() {
    let workspace = rust(
        r#"
struct Wrapper { items: Vec<u32>, head: usize }
impl Wrapper {
fn items(&self) -> &Vec<u32> { &self.items }
fn items_mut(&mut self) -> &mut Vec<u32> { &mut self.items }
fn head(&self) -> usize { self.head }
fn set_head(&mut self, head: usize) { self.head = head; }
fn take(self) -> Vec<u32> { self.items }
fn len(&self) -> usize { self.items.len() }
}
struct View<'a> { slice: &'a [u8] }
impl<'a> View<'a> {
fn slice(&self) -> &'a [u8] { self.slice }
}
struct Table { values: Vec<u32> }
impl Table {
fn value(&self, at: usize) -> u32 { self.values[at] }
fn put(&mut self, at: usize, value: u32) { self.values[at] = value; }
fn borrowed(&self, at: usize) -> u32 { (&self.values)[at] }
}
"#,
    );
    let accessor = |name: &str| {
        body_of(&workspace, Language::Rust, name)
            .accessor
            .unwrap_or_else(|| panic!("{name} is an accessor"))
    };
    // (lent, shared borrow, write) of the one field each reaches.
    let op = |name: &str, field: &str| {
        let accessor = accessor(name);
        assert_eq!(accessor.ops.len(), 1, "{name}");
        let op = &accessor.ops[field];
        (op.lent, op.shared_borrow, op.write)
    };
    assert_eq!(op("Wrapper::items", "items"), (false, true, false));
    assert_eq!(op("Wrapper::items_mut", "items"), (true, false, false));
    assert_eq!(op("Wrapper::head", "head"), (false, false, false));
    assert_eq!(op("View::slice", "slice"), (false, false, false));
    assert_eq!(op("Wrapper::set_head", "head"), (true, false, true));
    assert!(!op("Wrapper::take", "items").0);
    assert!(
        body_of(&workspace, Language::Rust, "Wrapper::len")
            .accessor
            .is_none(),
        "len computes"
    );
    for name in ["Table::value", "Table::put", "Table::borrowed"] {
        let body = body_of(&workspace, Language::Rust, name);
        assert!(!body.computes, "{name}");
        assert!(body.accessor.is_none(), "{name} reaches into the field");
    }
}

#[test]
fn an_accessor_lends_to_write_through_interior_mutability_callbacks_and_builders() {
    let workspace = rust(
        r#"
struct State { items: Mutex<Vec<u32>>, head: Cell<usize>, count: usize }
impl State {
    fn lock_items(&self) -> MutexGuard<'_, Vec<u32>> { self.items.lock().unwrap() }
    fn set_head(&self, head: usize) { self.head.set(head); }
    fn with_items<R>(&self, f: impl Fn(&Mutex<Vec<u32>>) -> R) -> R { (f)(&self.items) }
    fn with_count(mut self, count: usize) -> Self { self.count = count; self }
}
"#,
    );
    let accessor = |name: &str| {
        body_of(&workspace, Language::Rust, &format!("State::{name}"))
            .accessor
            .unwrap_or_else(|| panic!("{name} is an accessor"))
    };
    let locked = accessor("lock_items");
    assert!(!locked.lends_to_write);
    assert!(locked.ops["items"].lent);
    let set_head = accessor("set_head");
    assert!(set_head.lends_to_write);
    assert!(set_head.ops["head"].write);
    assert!(accessor("with_items").lends_to_write);
    assert!(accessor("with_count").ops["count"].write);
}

#[test]
fn a_member_use_reads_borrows_calls_or_works_on_it() {
    let workspace = rust(
        r#"
struct Queue { items: Vec<u32>, head: usize }
fn work(q: &mut Queue) {
let _ = q.head;
q.head = 1;
q.head += 1;
let _ = &q.items;
let _ = &mut q.items;
let _ = q.items[0];
let _ = q.items.len();
q.items.push(1);
let _ = q.items.clone();
let _ = q.items.get(0);
let _ = q.items.get();
}
"#,
    );
    use Access::*;
    assert_eq!(
        modes(&workspace, Language::Rust, "head", false),
        [CopyOrRead, Work, Work]
    );
    assert_eq!(
        modes(&workspace, Language::Rust, "items", false),
        [
            SharedBorrow,
            Work,
            Work,
            MethodCall,
            Work,
            CopyOrRead,
            MethodCall,
            CopyOrRead
        ]
    );
    assert!(
        uses(&workspace, Language::Rust, "len")
            .iter()
            .all(|found| found.called)
    );
    assert_eq!(
        uses(&workspace, Language::Rust, "items")[3].receiver,
        Receiver::Local("q")
    );
}

#[test]
fn a_method_call_uses_what_it_returns_as_its_caller_does() {
    let workspace = rust(
        r#"
struct Queue { items: Vec<u32>, head: usize }
impl Queue {
fn items(&self) -> &Vec<u32> { &self.items }
fn head(&self) -> usize { self.head }
}
fn uses(q: &Queue) {
let _ = q.items().get(0);
let _ = q.items().clone();
let _ = q.items().len();
let _ = *q.head() + 1;
let _ = q.items();
}
"#,
    );
    let results = |member| {
        uses(&workspace, Language::Rust, member)
            .into_iter()
            .filter(|found| found.called)
            .map(|found| found.result.expect("a call returns a result"))
            .collect::<Vec<_>>()
    };
    use Access::*;
    assert_eq!(
        results("items"),
        [MethodCall, CopyOrRead, MethodCall, SharedBorrow]
    );
    assert_eq!(results("head"), [CopyOrRead]);
}

#[test]
fn a_member_is_read_from_self_a_chain_of_fields_or_a_call() {
    let workspace = rust(
        r#"
struct Inner { buf: Vec<u32> }
struct Wrapper { inner: Inner }
impl Wrapper {
fn first(&self) -> u32 { self.inner.buf[0] + self.inner.buf.len() as u32 }
fn wrap(&self) -> u32 { create().inner.buf.len() as u32 }
}
"#,
    );
    fn chain<'w>(found: &Use<'w>) -> Option<(Receiver<'w>, Vec<String>)> {
        match &found.receiver {
            Receiver::FieldChain { base, fields } => Some(((**base).clone(), field_names(fields))),
            _ => None,
        }
    }
    let buf = uses(&workspace, Language::Rust, "buf");
    assert!(
        buf.iter()
            .any(|found| chain(found) == Some((Receiver::SelfValue, vec!["inner".to_owned()])))
    );
    let len = uses(&workspace, Language::Rust, "len");
    assert!(len.iter().any(|found| found.called
        && chain(found)
            == Some((
                Receiver::SelfValue,
                vec!["inner".to_owned(), "buf".to_owned()]
            ))));
    assert!(len.iter().any(|found| chain(found)
        == Some((
            Receiver::CallResult,
            vec!["inner".to_owned(), "buf".to_owned()]
        ))));
}

#[test]
fn a_struct_literal_reads_into_the_fields_it_builds() {
    let workspace = rust(
        r#"
struct Queue { items: Vec<u32>, head: usize }
fn build(head: usize) -> Queue { Queue { items: Vec::new(), head } }
"#,
    );
    for member in ["items", "head"] {
        let found = uses(&workspace, Language::Rust, member);
        assert_eq!(found.len(), 1, "{member}");
        assert!(!found[0].called);
        assert_eq!(found[0].access, Access::CopyOrRead);
    }
}

#[test]
fn macro_arguments_are_read_as_code() {
    let workspace = rust(
        "struct Flags { names: Vec<String>, target: String }\nimpl Flags {\n    fn describe(&self) -> String {\n        format!(\"{}: {}\", self.target, self.names.join(\",\"))\n    }\n    fn empty(&self) -> Vec<String> {\n        vec![]\n    }\n}\nfn report(flags: &Flags) {\n    println!(\"{}\", flags.names.len());\n}\n",
    );
    assert_eq!(
        modes(&workspace, Language::Rust, "target", false),
        [Access::CopyOrRead]
    );
    assert!(!computes(&workspace, "Flags::empty"));
}

#[test]
fn a_typed_self_receiver_still_forwards() {
    let workspace = rust(
        r#"
struct Cache;
struct Insert<'a>(&'a Cache);
impl<'a> Insert<'a> {
    fn new(cache: &'a Cache) -> Self { Self(cache) }
}
impl Cache {
    fn insert<'a>(self: &'a Arc<Self>) -> Insert<'a> {
        Insert::new(self)
    }
}
"#,
    );
    let insert = def(&workspace, "Cache::insert");
    let receiver = insert.params.first().expect("a receiver");
    assert!(receiver.receiver);
    assert_eq!(receiver.ty.as_ref().map(|ty| ty.name.as_str()), Some("&"));
    assert!(
        body_of(&workspace, Language::Rust, "Cache::insert")
            .forwarding
            .is_some(),
        "a typed self receiver still forwards"
    );
}

#[test]
fn wrapper_bodies_follow_the_shared_rule() {
    let workspace = rust(
        r#"
struct Holder { item: Vec<u32> }
impl Holder {
    fn forward(&self, input: u32) -> u32 { return helper(input); }
    fn forward_self(&self) -> u32 { return helper(self); }
    fn get(&self) -> Vec<u32> { let result = self.item; result }
    fn set(&mut self, input: Vec<u32>) { self.item = input; }
    fn reset(&mut self) { self.item = []; }
    fn peek(&self) -> u32 { self.item[0] }
    fn nested(&self) -> Vec<u32> { let f = |x| x + 1; self.item }
}
"#,
    );
    check_wrapper_bodies(&workspace, Language::Rust, "Holder::");
}

#[test]
fn storing_parameters_through_pass_through_calls() {
    let workspace = rust(
        r#"
struct Holder { item: Option<Vec<u32>>, slot: Cell<Vec<u32>> }
impl Holder {
    fn store(&mut self, item: Vec<u32>) { self.item = Some(item.clone()); }
    fn put(&self, item: Vec<u32>) { self.slot.set(item.clone()); }
    fn take(&self) -> Vec<u32> { self.slot.take() }
    fn put_constant(&self) { self.slot.set([]); }
    fn callback(&self, clone: impl Fn(&Option<Vec<u32>>)) { (clone)(&self.item); }
    fn path_call(&self, f: impl Fn(&Option<Vec<u32>>)) { f(&self.item); }
    fn method(&self, other: Other, update: u32) { other.update(update); }
}
"#,
    );
    let find = |name| body_of(&workspace, Language::Rust, &format!("Holder::{name}"));
    assert!(find("store").accessor.unwrap().ops["item"].write);
    for name in ["put", "take"] {
        let accessor = find(name).accessor.unwrap();
        assert!(accessor.ops["slot"].write);
        assert!(accessor.lends_to_write);
    }
    assert!(find("put_constant").accessor.is_none());
    for name in ["callback", "path_call"] {
        let found = find(name);
        assert!(!found.computes, "{name}: calling a parameter passes on");
        assert!(found.accessor.unwrap().lends_to_write, "{name}");
    }
    assert!(find("method").computes);
}
