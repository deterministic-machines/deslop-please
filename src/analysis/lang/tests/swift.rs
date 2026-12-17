//! Swift's rules, on what the producer writes of Swift.

use super::*;

fn swift(source: &str) -> Workspace {
    workspace(&[
        (
            "Package.swift",
            "import PackageDescription\nlet package = Package(name: \"Shop\", targets: [.target(name: \"Core\")])\n",
        ),
        ("Sources/Core/Queue.swift", source),
    ])
}

#[test]
fn the_receiver_reads_as_self_and_access_follows_the_syntax() {
    let workspace = swift(
        r#"
public struct Item {}

public final class Queue {
    var items: [Item] = []
    var head: Int = 0

    func assign() { items = [] }
    func compound() { head += 1 }
    func element() { items[0] = Item() }
    func address() { touch(&head) }
    func mutate() { items.append(Item()) }
    func index() -> Item { items[0] }
    func plain() -> Int { head }
}
"#,
    );
    let first = |name: &str| {
        let method = def(&workspace, &format!("Queue::{name}"));
        let mut found = None;
        walk(method.body.as_ref().expect("a body"), &mut |node, above| {
            if found.is_none()
                && node.kind == Kind::Field
                && matches!(node.name(), "items" | "head")
            {
                found = Some(access(Some(Language::Swift), node, above));
            }
        });
        found.unwrap_or_else(|| panic!("no member in `{name}`"))
    };
    use Access::*;
    for (name, expected) in [
        ("assign", Work),
        ("compound", Work),
        ("element", Work),
        ("address", Work),
        ("mutate", Work),
        ("index", Work),
        ("plain", CopyOrRead),
    ] {
        assert_eq!(first(name), expected, "{name}");
    }
    for member in ["items", "head"] {
        for found in uses(&workspace, Language::Swift, member) {
            assert_eq!(
                found.receiver,
                Receiver::SelfValue,
                "implicit `self` materializes as Receiver::SelfValue"
            );
        }
    }
}

#[test]
fn init_is_not_an_accessor_and_computed_setters_and_compound_assignments_work() {
    let workspace = swift(
        r#"
public final class Vault {
    private var count: Int = 0
    private var _items: [Int] = []

    public init(count: Int) {
        self.count = count
    }

    public func add(_ delta: Int) {
        count += delta
    }

    public var items: [Int] {
        get { _items }
        set { _items = newValue }
    }

    public var customItems: [Int] {
        get { _items }
        set(v) { _items = v }
    }
}
"#,
    );
    assert!(
        body_of(&workspace, Language::Swift, "Vault::init")
            .accessor
            .is_none(),
        "`init` has no receiver and must not be an accessor"
    );
    let add = body_of(&workspace, Language::Swift, "Vault::add");
    assert!(add.computes, "compound assignment `+=` computes");
    assert!(add.accessor.is_none());

    for prop in ["Vault::items", "Vault::customItems"] {
        let prop_body = body_of(&workspace, Language::Swift, prop);
        assert!(!prop_body.computes, "{prop}");
        let acc = prop_body
            .accessor
            .unwrap_or_else(|| panic!("{prop} should be an accessor"));
        assert!(acc.ops["_items"].write, "{prop} writes `_items`");
        assert!(acc.ops["_items"].lent, "{prop} lends `_items`");
    }
}

#[test]
fn wrapper_bodies_follow_the_shared_rule() {
    let workspace = swift(
        r#"
func helper(_ x: Any) -> Int { 0 }

public final class Holder {
    var item: [Int] = []
    func forward(_ input: Int) -> Int { return helper(input) }
    func forward_self() -> Int { return helper(self) }
    func get() -> [Int] { let result = item; return result }
    func set(_ input: [Int]) { item = input }
    func reset() { item = [] }
    func peek() -> Int { return item[0] }
    func nested() -> [Int] { let f = { (x: Int) -> Int in x + 1 }; _ = f; return item }
}
"#,
    );
    check_wrapper_bodies(&workspace, Language::Swift, "Holder::");
}
