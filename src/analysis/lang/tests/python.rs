//! Python's rules, on what the producer writes of Python.

use super::*;

fn python(source: &str) -> Workspace {
    workspace(&[
        ("pyproject.toml", "[project]\nname = \"app\"\n"),
        ("app/__init__.py", ""),
        ("app/queue.py", source),
    ])
}

/// The def written as `name` with `index`, counting from the first.
fn nth<'w>(workspace: &'w Workspace, name: &str, index: usize) -> &'w Def {
    workspace
        .defs
        .iter()
        .filter(|def| def.name == name)
        .nth(index)
        .unwrap_or_else(|| panic!("no def `{name}` number {index}"))
}

#[test]
fn a_method_forwards_reads_or_computes() {
    let workspace = python(
        "class Queue:\n\
         \x20   limit: int = 10\n\
         \x20   def __init__(self, ring: Ring, limit: int):\n\
         \x20       self.ring = ring\n\
         \x20       self.items: list[Item] = []\n\
         \x20       self.limit = limit\n\
         \x20   @property\n\
         \x20   def size(self) -> int:\n\
         \x20       return self.limit\n\
         \x20   @size.setter\n\
         \x20   def size(self, value: int) -> None:\n\
         \x20       self.limit = value\n\
         \x20   def push(self, item: Item) -> None:\n\
         \x20       self.items.append(item)\n\
         \x20   def full(self) -> bool:\n\
         \x20       return self.limit <= len(self.items)\n",
    );
    let push = body_of(&workspace, Language::Python, "push");
    assert!(push.computes);
    let forwarding = push.forwarding.expect("push forwards");
    assert_eq!(
        (forwarding.callee.kind, forwarding.callee.name()),
        (Kind::Field, "append")
    );
    assert_eq!(field_names(&forwarding.fields), ["items"]);

    let getter = nth(&workspace, "size", 0);
    let setter = nth(&workspace, "size", 1);
    let setter = body(Some(Language::Python), setter);
    assert!(setter.accessor.expect("a setter").ops["limit"].write);
    let getter = body(Some(Language::Python), getter);
    assert!(!getter.computes);
    let accessor = getter.accessor.expect("a getter");
    assert_eq!(accessor.ops.len(), 1);
    assert!(!accessor.ops["limit"].write);

    assert!(body_of(&workspace, Language::Python, "full").computes);
}

#[test]
fn a_property_reaches_the_field_it_returns() {
    let workspace = python(
        "class Ring:\n\
         \x20   def __init__(self):\n\
         \x20       self.items: list[int] = []\n\
         \x20   @property\n\
         \x20   def contents(self):\n\
         \x20       return self.items\n",
    );
    let accessor = body_of(&workspace, Language::Python, "contents")
        .accessor
        .expect("a getter");
    assert!(accessor.ops.contains_key("items"));
}

#[test]
fn a_use_writes_calls_or_reads() {
    let workspace = python(
        "def use(q: Queue, ring: Ring):\n\
         \x20   total = q.count\n\
         \x20   q.items = []\n\
         \x20   q.items[0] = 1\n\
         \x20   q.items.append(2)\n\
         \x20   q.ring.push(1)\n\
         \x20   sink = len(q.items)\n",
    );
    use Access::*;
    assert_eq!(
        modes(&workspace, Language::Python, "count", false),
        [CopyOrRead]
    );
    assert_eq!(
        modes(&workspace, Language::Python, "items", false),
        [Work, Work, Work, CopyOrRead],
        "an assignment, an index, a mutating call and a plain read"
    );
    assert_eq!(
        modes(&workspace, Language::Python, "ring", false),
        [MethodCall],
        "push is not a collection mutation"
    );
}

#[test]
fn writes_reads_and_indexing_are_told_apart() {
    use Access::*;
    for (statement, expected) in [
        ("q.items = []", Work),
        ("q.items[0] = 1", Work),
        ("q.items += []", Work),
        ("del q.items", Work),
        ("for q.items in rows: pass", Work),
        ("q.items", CopyOrRead),
        ("len(q.items)", CopyOrRead),
    ] {
        let workspace = python(&format!("def f(q, rows):\n    {statement}\n"));
        assert_eq!(
            modes(&workspace, Language::Python, "items", false),
            [expected],
            "{statement}"
        );
    }
    let workspace = python("def f(q):\n    q.items.append(x)\n    len(q.items)\n");
    let append = uses(&workspace, Language::Python, "append");
    assert!(append[0].called);
    let items = uses(&workspace, Language::Python, "items");
    assert!(!items[1].called);
    assert_eq!(items[1].access, CopyOrRead);
}

#[test]
fn a_member_is_read_from_self_a_local_or_a_class() {
    let workspace = python(
        "class Queue:\n\
         \x20   def size(self):\n\
         \x20       return self.limit\n\
         def f(queue, q):\n\
         \x20   Queue.make()\n\
         \x20   queue.limit\n\
         \x20   q.ring.items\n",
    );
    let limit = uses(&workspace, Language::Python, "limit");
    assert_eq!(limit[0].receiver, Receiver::SelfValue);
    assert_eq!(limit[1].receiver, Receiver::Local("queue"));
    let make = uses(&workspace, Language::Python, "make");
    assert_eq!(make[0].receiver, Receiver::Path);
    let items = uses(&workspace, Language::Python, "items");
    assert!(matches!(
        &items[0].receiver,
        Receiver::FieldChain { base, fields }
            if **base == Receiver::Local("q") && field_names(fields) == ["ring"]
    ));
}

#[test]
fn a_closure_in_a_default_is_not_the_functions_work() {
    let workspace = python(
        "def push(queue, item, key=lambda x: x + 1):\n\
         \x20   queue.append(item)\n",
    );
    let push = body_of(&workspace, Language::Python, "push");
    assert!(
        push.forwarding.is_some(),
        "the closure in the default argument computes nothing for the function"
    );
    assert!(push.computes);
}

#[test]
fn forwarding_can_follow_a_leading_string_expression() {
    let workspace = python("def forward(item):\n    f'{item}'\n    return helper(item)\n");
    let result = body_of(&workspace, Language::Python, "forward");
    assert_eq!(
        result
            .forwarding
            .expect("the function forwards")
            .callee
            .name(),
        "helper"
    );
}

#[test]
fn comprehensions_loops_raises_and_withs_compute() {
    for source in [
        "def f(rows):\n    return [row for row in rows]\n",
        "def f(rows):\n    for row in rows:\n        pass\n",
        "def f(flag):\n    raise ValueError(flag)\n",
        "def f(flag):\n    with open(flag) as handle:\n        pass\n",
        "def f(x):\n    return -x\n",
    ] {
        let workspace = python(source);
        assert!(
            body_of(&workspace, Language::Python, "f").computes,
            "{source}"
        );
    }
}

#[test]
fn wrapper_bodies_follow_the_shared_rule() {
    let workspace = python(
        r#"
class Holder:
    item: list[int]
    def forward(self, input):
        return helper(input)
    def forward_self(self):
        return helper(self)
    def get(self):
        result = self.item
        return result
    def set(self, input):
        self.item = input
    def reset(self):
        self.item = []
    def peek(self):
        return self.item[0]
    def nested(self):
        f = lambda x: x + 1
        return self.item
"#,
    );
    check_wrapper_bodies(&workspace, Language::Python, "");
}

#[test]
fn a_free_parameter_named_self_has_no_receiver_fields() {
    let workspace = python("def f(self, item):\n    self.items.append(item)\n");
    assert!(
        body_of(&workspace, Language::Python, "f")
            .forwarding
            .is_none()
    );
}

#[test]
fn removing_or_declaring_a_field_does_not_store_a_parameter() {
    let workspace = python(
        r#"
class Holder:
    def remove(self):
        del self.item
    def declare(self):
        self.item: int
"#,
    );
    for name in ["remove", "declare"] {
        let body = body_of(&workspace, Language::Python, name);
        assert!(!body.computes);
        assert!(body.accessor.is_none());
    }
}
