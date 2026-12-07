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
