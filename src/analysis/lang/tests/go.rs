//! Go's rules, on what the producer writes of Go.

use super::*;

fn go(source: &str) -> Workspace {
    workspace(&[
        ("go.mod", "module example.com/shop\n\ngo 1.22\n"),
        ("queue/queue.go", source),
    ])
}

#[test]
fn the_receiver_reads_as_self_and_access_follows_the_syntax() {
    let workspace = go(r#"
package queue

type Queue struct {
	items []Item
	head  int
	meta  map[string]int
}

func (q *Queue) Assign() { q.items = nil }
func (q *Queue) Element() { q.items[0] = nil }
func (q *Queue) Increment() { q.head++ }
func (q *Queue) Address() { _ = &q.head }
func (q *Queue) Read() { _ = len(q.items) }
func (q *Queue) Append() { _ = append(q.items, nil) }
func (q *Queue) Remove() { delete(q.meta, "a") }
func (q *Queue) Index() { _ = q.items[0] }
func (q *Queue) Method() { q.items.Len() }
func (q *Queue) Plain() { _ = q.head }
"#);
    let first = |name: &str| {
        let method = def(&workspace, &format!("Queue::{name}"));
        let mut found = None;
        walk(method.body.as_ref().expect("a body"), &mut |node, above| {
            if found.is_none() && node.kind == Kind::Field {
                found = Some(access(Some(Language::Go), node, above));
            }
        });
        found.unwrap_or_else(|| panic!("no member in `{name}`"))
    };
    use Access::*;
    for (name, expected) in [
        ("Assign", Work),
        ("Element", Work),
        ("Increment", Work),
        ("Address", Work),
        ("Read", CopyOrRead),
        ("Append", Work),
        ("Remove", Work),
        ("Index", Work),
        ("Plain", CopyOrRead),
    ] {
        assert_eq!(first(name), expected, "{name}");
    }
    let len = uses(&workspace, Language::Go, "Len");
    assert_eq!(len.len(), 1);
    assert!(len[0].called);
    assert_eq!(len[0].access, MethodCall);
    assert!(matches!(
        &len[0].receiver,
        Receiver::FieldChain { base, .. } if **base == Receiver::SelfValue
    ));
    for member in ["items", "head", "meta"] {
        for found in uses(&workspace, Language::Go, member) {
            assert_eq!(
                found.receiver,
                Receiver::SelfValue,
                "`q` reads as the receiver everywhere in a method"
            );
        }
    }
}

#[test]
fn forwarders_and_accessors_read_the_receiver_as_self() {
    let workspace = go(r#"
package queue

type Queue struct {
	items []Item
	size  int
	ring  *Ring
}

func (q *Queue) Push(item Item) {
	q.ring.Push(item)
}

func (q *Queue) Items() []Item {
	return q.items
}

func (q *Queue) SetItems(items []Item) {
	q.items = items
}

func (q *Queue) Length() int {
	return q.size + 1
}

func (q *Queue) Run() {
	work := func() {
		q.items = nil
	}
}
"#);
    let push = body_of(&workspace, Language::Go, "Queue::Push");
    assert!(push.computes, "Push does work");
    let forwarding = push.forwarding.expect("`Push` forwards");
    assert_eq!(
        (forwarding.callee.kind, forwarding.callee.name()),
        (Kind::Field, "Push")
    );
    assert_eq!(field_names(&forwarding.fields), ["ring"]);

    let items = body_of(&workspace, Language::Go, "Queue::Items");
    assert!(!items.computes);
    let accessor = items.accessor.expect("`Items` is an accessor");
    assert_eq!(accessor.ops.len(), 1);
    assert!(!accessor.ops["items"].write);

    let set = body_of(&workspace, Language::Go, "Queue::SetItems")
        .accessor
        .expect("`SetItems` writes");
    assert!(set.ops["items"].write);
    assert!(set.ops["items"].lent);

    let length = body_of(&workspace, Language::Go, "Queue::Length");
    assert!(length.computes);
    assert!(length.accessor.is_none());

    assert!(
        body_of(&workspace, Language::Go, "Queue::Run")
            .accessor
            .is_none(),
        "a constant write inside a function literal still disqualifies the method"
    );
}

#[test]
fn test_files_hold_test_code() {
    let workspace = workspace(&[
        ("go.mod", "module example.com/shop\n\ngo 1.22\n"),
        (
            "queue/queue.go",
            "package queue\n\nfunc NewQueue() *Queue { return nil }\n",
        ),
        (
            "queue/queue_test.go",
            "package queue\n\nimport \"testing\"\n\nfunc TestPush(t *testing.T) {\n\tq := NewQueue()\n\tq.Push(Item{})\n}\n",
        ),
    ]);
    let program = analyze(&workspace);
    let file = program
        .files
        .iter()
        .find(|file| file.path == "queue/queue_test.go")
        .expect("the test file is read");
    assert!(file.test);
    assert!(def(&workspace, "TestPush").test);
    for reference in &program.references {
        if program.files[reference.file.index()].path == "queue/queue_test.go" {
            assert!(reference.test);
        }
    }
}

#[test]
fn wrapper_bodies_follow_the_shared_rule() {
    let workspace = go(r#"
package example

type Holder struct { item []int }
func (h *Holder) forward(input int) int { return helper(input) }
func (h *Holder) forward_self() int { return helper(h) }
func (h *Holder) get() []int { result := h.item; return result }
func (h *Holder) set(input []int) { h.item = input }
func (h *Holder) reset() { h.item = nil }
func (h *Holder) peek() int { return h.item[0] }
func (h *Holder) nested() []int { f := func(x int) int { return x + 1 }; return h.item }
"#);
    check_wrapper_bodies(&workspace, Language::Go, "Holder::");
}

#[test]
fn a_group_of_parameters_can_be_stored() {
    let workspace = go(r#"
package example

type Pair struct { a, b int }
func (p *Pair) set(a, b int) { p.a, p.b = a, b }
func (p *Pair) reset(a int) { p.a, p.b = a, 1 }
"#);
    let set = body_of(&workspace, Language::Go, "Pair::set")
        .accessor
        .unwrap();
    assert!(set.ops["a"].write && set.ops["b"].write);
    assert!(
        body_of(&workspace, Language::Go, "Pair::reset")
            .accessor
            .is_none()
    );
}
