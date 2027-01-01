use std::path::PathBuf;

use crate::ir::{DefKind, Form, Kind, Passing, Sharing};
use crate::language::Language;
use crate::tree::Tree;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::lowered::{ImportKind, Lowered, asks};

use super::lower;

fn lower_source(source: &str) -> Lowered {
    let tree = Tree::new();
    let root = tree.root();
    let file = DiscoveredFile {
        abs_path: PathBuf::from("Sources/Core/Queue.swift"),
        rel_path: "Sources/Core/Queue.swift".to_owned(),
        module_id: root,
        package_id: root,
        language: Language::Swift,
        is_test: false,
    };
    lower(&file, source)
}

#[test]
fn lowers_structs_classes_actors_enums_extensions_and_properties() {
    let lowered = lower_source(
        r#"
import Foundation
import struct Core.Item

public struct Queue<T: Equatable>: Sendable {
    var items: [T] = []
    private var limit: Int

    public var count: Int {
        items.count
    }

    public init(limit: Int) {
        self.limit = limit
    }

    public mutating func push(_ item: T) {
        items.append(item)
    }
}

public class Scheduler {
    let queue = Queue<Int>(limit: 8)
    func run() {
        _ = queue.count
    }
}

actor Worker {
    var active: Bool = false
}

enum Status {
    case idle
    case running(Int)
}

extension Queue {
    func isEmpty() -> Bool {
        items.isEmpty
    }
}
"#,
    );

    assert_eq!(lowered.language, Language::Swift);
    // `import Foundation` emits both Glob and Namespace; `import struct Core.Item` emits Named.
    assert!(
        lowered
            .imports
            .iter()
            .any(|i| i.path == ["Foundation"] && i.kind == ImportKind::Glob)
    );
    assert!(lowered.imports.iter().any(|i| {
        i.path == ["Foundation"]
            && matches!(&i.kind, ImportKind::Namespace { alias } if alias == "Foundation")
    }));
    assert!(lowered.imports.iter().any(|i| {
        i.path == ["Core", "Item"]
            && matches!(&i.kind, ImportKind::Named { name, alias: None } if name == "Item")
    }));

    let queue = lowered
        .decls
        .iter()
        .find(|d| d.name == "Queue" && d.def.kind == DefKind::Type)
        .expect("Queue struct");
    assert!(queue.def.exported);
    assert!(queue.package_visible);
    assert_eq!(queue.def.instances, None);

    let items = lowered
        .decls
        .iter()
        .find(|d| d.name == "items" && d.def.kind == DefKind::Field)
        .expect("items field");
    assert_eq!(
        items.def.ty.as_ref().and_then(|t| t.form),
        Some(Form::Array)
    );

    let limit = lowered
        .decls
        .iter()
        .find(|d| d.name == "limit" && d.def.kind == DefKind::Field)
        .expect("limit field");
    assert!(!limit.def.exported);

    let count = lowered
        .decls
        .iter()
        .find(|d| d.name == "count" && d.def.kind == DefKind::Function)
        .expect("computed property count lowered as function");
    assert!(count.def.params.first().is_some_and(|p| p.receiver));
    assert!(!count.def.constructor);

    let init = lowered
        .decls
        .iter()
        .find(|d| d.name == "init" && d.def.kind == DefKind::Function)
        .expect("initializer");
    assert!(init.def.constructor, "an initializer is a constructor");
    assert!(init.def.params.iter().all(|p| !p.receiver));

    let push = lowered
        .decls
        .iter()
        .find(|d| d.name == "push" && d.def.kind == DefKind::Function)
        .expect("push method");
    assert_eq!(push.def.params[0].passing, Some(Passing::MutableBorrow));

    let scheduler = lowered
        .decls
        .iter()
        .find(|d| d.name == "Scheduler" && d.def.kind == DefKind::Type)
        .expect("Scheduler class");
    assert_eq!(scheduler.def.instances, Some(Sharing::Object));

    let worker = lowered
        .decls
        .iter()
        .find(|d| d.name == "Worker" && d.def.kind == DefKind::Type)
        .expect("Worker actor");
    assert_eq!(worker.def.instances, Some(Sharing::Object));

    let variants: Vec<&str> = lowered
        .decls
        .iter()
        .filter(|d| d.def.kind == DefKind::Variant)
        .map(|d| d.name.as_str())
        .collect();
    assert_eq!(variants, ["idle", "running"]);

    let ext = lowered
        .decls
        .iter()
        .find(|d| d.def.kind == DefKind::Impl)
        .expect("extension lowered as Impl");
    assert_eq!(ext.def.ty.as_ref().map(|t| t.name.as_str()), Some("Queue"));
    assert!(asks(ext.def.ty.as_ref().and_then(|t| t.symbol.as_ref())));
}

#[test]
fn subscript_and_inout_and_optional_chaining_lower_to_expected_ir_kinds() {
    let lowered = lower_source(
        r#"
func inspect(_ q: Queue) -> Int {
    let first = q.items[0]
    let opt = q.maybe?.value
    mutate(&q.items)
    return first
}
"#,
    );
    let inspect = lowered
        .decls
        .iter()
        .find(|d| d.name == "inspect")
        .expect("inspect function");
    let body = inspect.def.body.as_ref().expect("body");

    fn has_kind(node: &crate::ir::Node, kind: Kind) -> bool {
        node.kind == kind || node.children.iter().any(|c| has_kind(c, kind))
    }

    assert!(
        has_kind(body, Kind::Index),
        "subscript lowers to Kind::Index: {body:#?}"
    );
    assert!(
        has_kind(body, Kind::Address),
        "&q.items lowers to Kind::Address: {body:#?}"
    );
    assert!(
        has_kind(body, Kind::Return),
        "return lowers to Kind::Return: {body:#?}"
    );
}

#[test]
fn empty_closures_compound_assign_casts_keypaths_and_patterns_validate_cleanly() {
    let temp = crate::treesitter::lang::TempWorkspace::new("swift-ir-valid");
    let root = temp.path();
    std::fs::write(
        root.join("Package.swift"),
        "import PackageDescription\nlet package = Package(name: \"V\", targets: [.target(name: \"Core\")])\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("Sources/Core")).unwrap();
    std::fs::write(
        root.join("Sources/Core/All.swift"),
        r#"
public protocol Container {
    associatedtype Element: Equatable = Int
}

public enum MyError: Error {
    case empty
    case failed(Int), other(String)
}

public struct Pair {
    var a: Int = 1, b: String = "x"
}

public final class Box {
    private var count: Int = 0
    var items: [Int] = []

    public func exercise(_ raw: Any, _ pair: (Int, String), _ name: String) throws -> String {
        let empty = {}
        let ignored = { _ in }
        let weakSelf = { [weak self] in }
        let typed = { (x: Int, y: String) -> Bool in x > 0 }
        let captured = { [items = self.items] in items.count }
        _ = (empty, ignored, weakSelf, typed, captured)

        count += 1
        let (first, second): (Int, String) = pair
        let x = 1, y = 2
        let up = raw as Any
        let down = raw as? Box
        let force = raw as! Box
        let check = raw is Box
        let kp1 = \Box.items
        let kp2: KeyPath<Box, [Int]> = \.items
        _ = (first, second, x, y, up, down, force, check, kp1, kp2)

        typealias LocalAlias = Pair
        func helper(p: LocalAlias) -> Int { p.a }
        _ = helper(p: Pair())

        for item in items where item > 0 {
            _ = item
        }
        switch MyError.failed(1) {
        case .empty:
            break
        case MyError.failed(let code):
            _ = code
        case is MyError:
            break
        default:
            break
        }
        do {
            if count < 0 {
                throw MyError.empty
            }
        } catch MyError.empty {
            _ = 0
        } catch let err {
            _ = err
        }
        let multi = grid[1, 2, 3, 4]
        _ = multi
        return "count=\(count) \(name)"
    }
}
"#,
    )
    .unwrap();

    let ir_workspace = crate::treesitter::ir(
        root,
        &crate::configuration::Configuration::default(),
        &[Language::Swift],
    )
    .expect("load swift ir");
    let problems = crate::ir::validate(&ir_workspace);
    assert!(problems.is_empty(), "IR validation problems: {problems:#?}");

    // Verify key IR shapes.
    let exercise = ir_workspace
        .defs
        .iter()
        .find(|d| d.name == "Box::exercise")
        .expect("Box::exercise");
    let body = exercise.body.as_ref().expect("body");
    fn find_any<'a>(node: &'a crate::ir::Node, pred: &dyn Fn(&crate::ir::Node) -> bool) -> bool {
        pred(node) || node.children.iter().any(|c| find_any(c, pred))
    }
    assert!(find_any(body, &|n| n.kind == Kind::Lit
        && n.name() == "\"count={} {}\""));
    assert!(find_any(body, &|n| n.kind == Kind::View && n.name() == "as"));
    assert!(find_any(body, &|n| n.kind == Kind::Op && n.name() == "as?"));
    assert!(find_any(body, &|n| n.kind == Kind::Op && n.name() == "is"));
    assert!(find_any(body, &|n| n.kind == Kind::Op && n.name() == "throw"));
    assert!(find_any(body, &|n| n.kind == Kind::Op && n.name() == "do"));
    assert!(find_any(body, &|n| n.kind == Kind::Op && n.name() == "+="));
    assert!(find_any(body, &|n| n.kind == Kind::Bind));
    assert!(find_any(body, &|n| {
        n.kind == Kind::Field && n.symbol.as_deref() == Some("Core::Box::items")
    }));

    // Multi-property `var a: Int = 1, b: String = "x"` pairs each field with its own type.
    let a = ir_workspace
        .defs
        .iter()
        .find(|d| d.name == "Pair::a")
        .expect("Pair::a");
    let b = ir_workspace
        .defs
        .iter()
        .find(|d| d.name == "Pair::b")
        .expect("Pair::b");
    assert_eq!(a.ty.as_ref().map(|t| t.name.as_str()), Some("Int"));
    assert_eq!(b.ty.as_ref().map(|t| t.name.as_str()), Some("String"));

    // Multi-case `case failed(Int), other(String)` pairs each variant with its own payload.
    let failed = ir_workspace
        .defs
        .iter()
        .find(|d| d.name == "MyError::failed")
        .expect("MyError::failed");
    let other = ir_workspace
        .defs
        .iter()
        .find(|d| d.name == "MyError::other")
        .expect("MyError::other");
    assert_eq!(failed.bounds.len(), 1);
    assert_eq!(failed.bounds[0].name, "Int");
    assert_eq!(other.bounds.len(), 1);
    assert_eq!(other.bounds[0].name, "String");

    // `associatedtype Element: Equatable = Int` is captured under `Container`.
    let assoc = ir_workspace
        .defs
        .iter()
        .find(|d| d.name == "Container::Element")
        .expect("Container::Element");
    assert_eq!(assoc.ty.as_ref().map(|t| t.name.as_str()), Some("Int"));
    assert_eq!(assoc.bounds.len(), 1);
    assert_eq!(assoc.bounds[0].name, "Equatable");
}

#[test]
fn production_test_named_methods_and_similar_attributes_are_not_marked_as_tests() {
    let lowered = lower_source(
        r#"
@_exportedFoo import Fake
@_exported import Real

public final class Client {
    public func testConnection() -> Bool { true }
    @Testable public func helper() {}
    @TestHelper public func other() {}
    @Test func realSwiftTest() {}
    @Testing.Test("qualified") func qualifiedTest() {}
}
"#,
    );
    let fake_import = lowered
        .imports
        .iter()
        .find(|i| i.path == ["Fake"])
        .expect("Fake import");
    assert!(!fake_import.reexport, "@_exportedFoo is not @_exported");
    let real_import = lowered
        .imports
        .iter()
        .find(|i| i.path == ["Real"])
        .expect("Real import");
    assert!(real_import.reexport, "@_exported marks reexport");

    let is_test = |name: &str| {
        lowered
            .decls
            .iter()
            .find(|d| d.name == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .def
            .test
    };
    assert!(!is_test("testConnection"));
    assert!(!is_test("helper"));
    assert!(!is_test("other"));
    assert!(is_test("realSwiftTest"));
    assert!(is_test("qualifiedTest"));
}

#[test]
fn scope_shadowing_excludes_initializer_rhs_and_else_branch_and_handles_shorthand_if_let() {
    let lowered = lower_source(
        r#"
struct S {
    var items: [Int]? = nil
    var a: Int? = nil

    func check() {
        if let items = items {
            _ = items
        } else {
            _ = items
        }
        for items in items ?? [] {
            _ = items
        }
        let fn1 = { [items = items] in items }
        _ = fn1
        if let a, let b = makeB() {
            _ = (a, b)
        }
    }
}
"#,
    );
    let check = lowered
        .decls
        .iter()
        .find(|d| d.name == "check")
        .expect("check");
    // In `if let a, let b = makeB()`, `a` must not steal `makeB()`.
    let a_binding = check
        .bindings
        .iter()
        .find(|b| b.name == "a")
        .expect("shorthand a binding");
    match &a_binding.init {
        Some(crate::treesitter::lowered::Init::Value(node)) => {
            assert_eq!(node.kind, Kind::Name);
            assert_eq!(node.name(), "a");
        }
        other => panic!("expected shorthand `a` to bind to Name(\"a\"), got {other:?}"),
    }
    // Count `Kind::Name("items")` vs `Kind::Local("items")` in `check`:
    // - `if let items = items`: RHS `items` is Name, `then` `items` is Local, `else` `items` is Name
    // - `for items in items ?? []`: collection `items` is Name, body `items` is Local
    // - `{ [items = items] in items }`: capture RHS `items` is Name, body `items` is Local
    let mut name_items = 0;
    let mut local_items = 0;
    fn count(node: &crate::ir::Node, names: &mut usize, locals: &mut usize) {
        if node.name() == "items" {
            match node.kind {
                Kind::Name => *names += 1,
                Kind::Local => *locals += 1,
                _ => {}
            }
        }
        for child in &node.children {
            count(child, names, locals);
        }
    }
    count(
        check.def.body.as_ref().unwrap(),
        &mut name_items,
        &mut local_items,
    );
    assert_eq!(
        name_items, 4,
        "RHS of if-let, else branch, for collection, and capture RHS must stay Kind::Name"
    );
    assert!(
        local_items >= 3,
        "bound bodies must see shadowed `items` as Kind::Local"
    );
}
