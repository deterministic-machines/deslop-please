//! Swift frontend: `Package.swift` target discovery (with directory fallback
//! for Xcode projects), target-level import resolution, and lowering by
//! Tree-sitter into the IR.
//!
//! Each Swift target is a `Package` node and each subdirectory inside it is a
//! nested `Module` node. Every `.swift` file in a directory shares that
//! directory's module, while all non-private declarations of a target are
//! visible across its subdirectories without explicit `import` statements.

mod discovery;
mod imports;
mod lower;

use std::path::Path;

use crate::Error;
use crate::configuration::Configuration;
use crate::tree::NodeId;
use crate::treesitter::lang::{
    DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout,
};
use crate::treesitter::lowered::{Import, Lowered};

/// Swift frontend.
pub struct SwiftFrontend;

impl LanguageFrontend for SwiftFrontend {
    fn language(&self) -> Language {
        Language::Swift
    }

    fn detect(&self, root: &Path) -> bool {
        discovery::detect(root)
    }

    fn discover(
        &self,
        root: &Path,
        _configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        discovery::discover(root, layout)
    }

    fn lower_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        _configuration: &Configuration,
    ) -> Lowered {
        lower::lower(file, source)
    }

    fn bind_import(
        &self,
        layout: &WorkspaceLayout,
        _from_file: &DiscoveredFile,
        _from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        imports::bind_import(layout, import)
    }
}

/// Source file names this frontend parses.
fn is_source_file(name: &str) -> bool {
    name.len() > 6 && name.ends_with(".swift") && name != "Package.swift"
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::SwiftFrontend;
    use crate::analysis::{ItemId, ItemKind, NodeKind, Program, Wrapper};
    use crate::configuration::Configuration;
    use crate::lint::{self, Lint};
    use crate::treesitter::lang::{TempWorkspace, program_of};

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write fixture file");
    }

    fn build(root: &Path) -> Program {
        program_of(root, &SwiftFrontend, &Configuration::default())
    }

    fn item(program: &Program, name: &str, kind: ItemKind) -> ItemId {
        program
            .items
            .iter()
            .position(|item| item.name == name && item.kind == kind)
            .map(ItemId::new)
            .unwrap_or_else(|| panic!("no {kind:?} item `{name}`"))
    }

    fn member(program: &Program, parent: ItemId, name: &str) -> ItemId {
        let suffix = format!("::{name}");
        program
            .items
            .iter()
            .position(|item| item.parent == Some(parent) && item.name.ends_with(&suffix))
            .map(ItemId::new)
            .unwrap_or_else(|| panic!("no member `{name}` of item {}", parent.index()))
    }

    #[test]
    fn swift_workspace_resolves_cross_file_extensions_implicit_self_and_wrappers() {
        let temp = TempWorkspace::new("swift-shop");
        let root = temp.path();
        write(
            root,
            "Package.swift",
            r#"
// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Shop",
    targets: [
        .target(name: "Core"),
        .target(name: "App", dependencies: ["Core"]),
        .testTarget(name: "ShopTests", dependencies: ["Core", "App"]),
    ]
)
"#,
        );
        write(
            root,
            "Sources/Core/Storage/Queue.swift",
            r#"
public struct Item {
    public let id: Int
}

public final class Buffer {
    var raw: [Item] = []
}

public final class Queue {
    var items: [Item] = []
    var buffer: Buffer
    private var limit: Int

    public init(limit: Int) {
        self.buffer = Buffer()
        self.limit = limit
    }

    public func isFull() -> Bool {
        items.count >= limit
    }
}
"#,
        );
        // Same directory (`Core/Storage`), separate file: extension uses implicit `self`.
        write(
            root,
            "Sources/Core/Storage/Queue+Ops.swift",
            r#"
extension Queue {
    public func push(_ item: Item) {
        items.append(item)
    }

    public func rawBuffer() -> Buffer {
        return buffer
    }

    public var currentBuffer: Buffer {
        buffer
    }
}
"#,
        );
        // Same target (`Core`), sibling directory (`Core/Sched`): no `import` needed!
        write(
            root,
            "Sources/Core/Sched/Scheduler.swift",
            r#"
public final class Scheduler {
    let queue: Queue

    public init(limit: Int) {
        self.queue = Queue(limit: limit)
    }

    public func push(_ item: Item) {
        queue.push(item)
    }

    public func reset() {
        queue.items = []
    }

    public func leakBuffer() -> Buffer {
        queue.rawBuffer()
    }
}
"#,
        );
        // Separate target (`App`) imports `Core`.
        write(
            root,
            "Sources/App/Runner.swift",
            r#"
import Core

public func run() {
    let q = Queue(limit: 4)
    q.push(Item(id: 1))
    _ = q.currentBuffer
}
"#,
        );
        // Test target uses `@testable import Core` and calls real + zero clocks.
        write(
            root,
            "Tests/ShopTests/QueueTests.swift",
            r#"
import XCTest
@testable import Core

final class QueueTests: XCTestCase {
    func testWaits() async throws {
        let q = Queue(limit: 2)
        q.push(Item(id: 1))
        try await Task.sleep(for: .seconds(1))
    }

    func testYields() async throws {
        try await Task.sleep(for: .zero)
        try await Task.sleep(for: .seconds(0))
    }

    func testFakeClock() async throws {
        let clock = TestClock()
        _ = clock
        try await Task.sleep(for: .seconds(5))
    }
}
"#,
        );

        let program = build(root);

        // Files in the same directory share one `Module` node.
        let module_of = |path: &str| {
            program
                .files
                .iter()
                .find(|f| f.path == path)
                .unwrap_or_else(|| panic!("no file `{path}`"))
                .module
        };
        assert_eq!(
            module_of("Sources/Core/Storage/Queue.swift"),
            module_of("Sources/Core/Storage/Queue+Ops.swift")
        );
        assert_eq!(
            program
                .tree
                .display(module_of("Sources/Core/Storage/Queue.swift")),
            "Core/Storage"
        );
        assert_eq!(
            program
                .tree
                .node(module_of("Sources/Core/Storage/Queue.swift"))
                .kind,
            NodeKind::Module
        );

        // Extension methods attach to `Queue` even when declared in another file.
        let queue = item(&program, "Queue", ItemKind::Type);
        let queue_push = item(&program, "Queue::push", ItemKind::Function);
        assert_eq!(program.items[queue_push.index()].parent, Some(queue));
        assert!(program.items[queue_push.index()].takes_self);

        // `rawBuffer()` and computed property `currentBuffer` are both Accessors lending `Queue::buffer`.
        let buffer_field = member(&program, queue, "buffer");
        for accessor_name in ["Queue::rawBuffer", "Queue::currentBuffer"] {
            match program
                .wrappers
                .get(&item(&program, accessor_name, ItemKind::Function))
            {
                Some(Wrapper::Accessor { lent, copied, .. }) => {
                    assert_eq!(lent, &[buffer_field], "{accessor_name} lends buffer");
                    assert!(copied.is_empty());
                }
                other => panic!("`{accessor_name}` should be an accessor: {other:?}"),
            }
        }

        // `Scheduler::push` forwards via implicit `self.queue.push(item)`.
        let scheduler = item(&program, "Scheduler", ItemKind::Type);
        let sched_queue = member(&program, scheduler, "queue");
        match program
            .wrappers
            .get(&item(&program, "Scheduler::push", ItemKind::Function))
        {
            Some(Wrapper::Forwarder { target, fields }) => {
                assert_eq!(*target, queue_push);
                assert_eq!(fields, &[sched_queue]);
            }
            other => panic!("`Scheduler::push` should be a forwarder: {other:?}"),
        }

        // Cross-target `import Core` in `App/Runner.swift` resolves `Queue::push`.
        let run = item(&program, "run", ItemKind::Function);
        assert!(
            program
                .references
                .iter()
                .any(|r| r.holder == Some(run) && r.item == queue_push),
            "`App/Runner.swift` resolves `q.push(...)` across target import"
        );

        // Lints: `field-leak` on `Queue::items` and `Queue::buffer`, `time-in-test` only on `testWaits`.
        let diagnostics = lint::check(&program, None);
        let keys = |lint: Lint| -> Vec<String> {
            let mut k: Vec<String> = diagnostics
                .iter()
                .filter(|d| d.lint == lint)
                .map(|d| d.key.clone())
                .collect();
            k.sort();
            k
        };
        assert_eq!(
            keys(Lint::FieldLeak),
            ["Core/Storage/Queue::buffer", "Core/Storage/Queue::items"]
        );
        assert!(
            keys(Lint::ModuleCycle).is_empty(),
            "same-directory Queue + Queue+Ops must not trigger module-cycle: {:?}",
            keys(Lint::ModuleCycle)
        );
        assert_eq!(keys(Lint::TimeInTest), ["ShopTests/QueueTests::testWaits"]);
    }

    #[test]
    fn swift_reports_module_cycle_between_sibling_subdirectories() {
        let temp = TempWorkspace::new("swift-cycle");
        let root = temp.path();
        write(
            root,
            "Package.swift",
            r#"
import PackageDescription
let package = Package(name: "Cycle", targets: [.target(name: "Engine")])
"#,
        );
        write(
            root,
            "Sources/Engine/Alpha/Alpha.swift",
            r#"
struct Alpha {
    let beta: Beta
}
"#,
        );
        write(
            root,
            "Sources/Engine/Beta/Beta.swift",
            r#"
struct Beta {
    let alpha: Alpha
}
"#,
        );

        let program = build(root);
        let diagnostics = lint::check(&program, None);
        let cycles: Vec<&str> = diagnostics
            .iter()
            .filter(|d| d.lint == Lint::ModuleCycle)
            .map(|d| d.key.as_str())
            .collect();
        assert_eq!(cycles, ["Engine/Alpha,Engine/Beta"]);
    }
}
