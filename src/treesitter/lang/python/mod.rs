//! Python frontend: project and package discovery, dotted import resolution,
//! and lowering by Tree-sitter into the IR.

mod discovery;
mod imports;
mod lower;

use std::fs;
use std::path::Path;

use crate::Error;
use crate::configuration::Configuration;
use crate::tree::NodeId;
use crate::treesitter::lang::{
    DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout,
};
use crate::treesitter::lowered::{Import, Lowered};

/// Python projects: pyproject/setup metadata, packages, modules and tests.
pub struct PythonFrontend;

impl LanguageFrontend for PythonFrontend {
    fn language(&self) -> Language {
        Language::Python
    }

    fn detect(&self, root: &Path) -> bool {
        ["pyproject.toml", "setup.py", "setup.cfg"]
            .iter()
            .any(|name| root.join(name).is_file())
            || holds_python(root)
            || holds_python(&root.join("src"))
    }

    fn detect_standalone(&self, root: &Path) -> bool {
        discovery::has_standalone_sources(root)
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
        from_file: &DiscoveredFile,
        from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        imports::bind_import(layout, from_file, from_module, import)
    }
}

/// True when the directory directly holds a Python module or package.
fn holds_python(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            path.join("__init__.py").is_file()
        } else {
            path.extension().is_some_and(|extension| extension == "py")
        }
    })
}
#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    use super::PythonFrontend;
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
        let program = program_of(root, &PythonFrontend, &Configuration::default());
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
        // A field is qualified under its owning type (`RunQueue::items`);
        // a method keeps its bare name.
        program
            .items
            .iter()
            .position(|item| {
                item.parent == Some(owner) && (item.name == member || item.name == field)
            })
            .map(ItemId::new)
            .unwrap_or_else(|| panic!("no {type_name}.{member}"))
    }

    fn keys(diagnostics: &[Diagnostic], lint: Lint) -> Vec<&str> {
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.lint == lint)
            .map(|diagnostic| diagnostic.key.as_str())
            .collect()
    }

    const PROJECT: &str = "pyproject.toml";
    const PYPROJECT: &str = "[project]\nname = \"app\"\n";

    fn workspace() -> Vec<(&'static str, &'static str)> {
        vec![
            (PROJECT, PYPROJECT),
            ("src/app/__init__.py", "from .queue import Queue\n"),
            (
                "src/app/queue.py",
                "from .billing import Invoice\n\
                 \n\
                 class Ring:\n\
                 \x20   def __init__(self):\n\
                 \x20       self.count = 0\n\
                 \n\
                 \x20   def push(self, item: int) -> None:\n\
                 \x20       self.count += item\n\
                 \n\
                 class Queue:\n\
                 \x20   def __init__(self, limit: int):\n\
                 \x20       self.items: list[int] = []\n\
                 \x20       self.limit = limit\n\
                 \x20       self.ring = Ring()\n\
                 \x20       self.invoice: Invoice | None = None\n\
                 \n\
                 \x20   def push(self, item: int) -> None:\n\
                 \x20       self.ring.push(item)\n\
                 \n\
                 \x20   @property\n\
                 \x20   def contents(self):\n\
                 \x20       return self.items\n\
                 \n\
                 \x20   def full(self) -> bool:\n\
                 \x20       return self.limit <= len(self.items)\n",
            ),
            (
                "src/app/billing.py",
                "from .queue import Queue\n\
                 \n\
                 class Invoice:\n\
                 \x20   def __init__(self, queue: Queue):\n\
                 \x20       self.queue = queue\n\
                 \n\
                 \x20   def add(self, item: int) -> None:\n\
                 \x20       self.queue.push(item)\n\
                 \n\
                 \x20   def ready(self) -> bool:\n\
                 \x20       full = self.queue.full()\n\
                 \x20       return not full\n",
            ),
            (
                "src/app/report.py",
                "from .queue import Queue\n\
                 \n\
                 def drain(queue: Queue) -> None:\n\
                 \x20   queue.items.append(1)\n\
                 \n\
                 def grow(queue: Queue) -> None:\n\
                 \x20   queue.contents.append(2)\n",
            ),
            (
                "src/app/a.py",
                "from .b import B\n\
                 \n\
                 class A:\n\
                 \x20   def ping(self) -> int:\n\
                 \x20       return 1\n\
                 \n\
                 def use_b(b: B) -> int:\n\
                 \x20   return b.ping()\n",
            ),
            (
                "src/app/b.py",
                "from .a import A\n\
                 \n\
                 class B:\n\
                 \x20   def ping(self) -> int:\n\
                 \x20       return 2\n\
                 \n\
                 def use_a(a: A) -> int:\n\
                 \x20   return a.ping()\n",
            ),
            (
                "src/app/store/__init__.py",
                "from .orders import Order, cancel_order, place_order\n",
            ),
            (
                "src/app/store/orders.py",
                "class Order:\n\
                 \x20   def __init__(self, sku: str):\n\
                 \x20       self.sku = sku\n\
                 \n\
                 \x20   def total(self) -> int:\n\
                 \x20       return 0\n\
                 \n\
                 def place_order(order: Order) -> int:\n\
                 \x20   return order.total() + 1\n\
                 \n\
                 def cancel_order(order: Order) -> int:\n\
                 \x20   return order.total() * 2\n",
            ),
            (
                "src/app/main.py",
                "from .store import Order, cancel_order, place_order\n\
                 \n\
                 def run(order: Order) -> int:\n\
                 \x20   place_order(order)\n\
                 \x20   cancel_order(order)\n\
                 \x20   return order.total()\n",
            ),
            (
                "tests/test_store.py",
                "from app.store import Order, place_order\n\
                 \n\
                 def test_places() -> None:\n\
                 \x20   order = Order(\"sku\")\n\
                 \x20   order.sku = \"other\"\n\
                 \x20   place_order(order)\n",
            ),
        ]
    }

    #[test]
    fn a_python_workspace_resolves_into_a_model_and_reports_its_lints() {
        let temp = TempWorkspace::new("py-mod");
        let root = temp.path();
        for (path, contents) in workspace() {
            write(root, path, contents);
        }
        let (program, diagnostics) = analyze(root);

        // The frontend found the packages, modules, and the test file.
        let queue = item(&program, "Queue", ItemKind::Type);
        let push = member(&program, "Queue", "push");
        assert_eq!(program.items[push.index()].parent, Some(queue));
        let items = member(&program, "Queue", "items");
        assert_eq!(
            program.items[items.index()].kind,
            ItemKind::Field,
            "Queue.items is a field"
        );

        // self.ring.push(item) forwards to Ring.push on the ring field.
        let ring = member(&program, "Queue", "ring");
        match program.wrappers.get(&push) {
            Some(Wrapper::Forwarder { fields, .. }) => assert_eq!(fields, &[ring]),
            other => panic!("Queue.push is no forwarder: {other:?}"),
        }

        // The property getter hands out the list itself, so it lends the field.
        let contents = member(&program, "Queue", "contents");
        match program.wrappers.get(&contents) {
            Some(Wrapper::Accessor { lent, .. }) => assert_eq!(lent, &[items]),
            other => panic!("Queue.contents is no accessor: {other:?}"),
        }

        let cycle = keys(&diagnostics, Lint::ModuleCycle);
        assert!(
            cycle.contains(&"app.a,app.b"),
            "a and b import each other: {cycle:?}"
        );

        let tangles = keys(&diagnostics, Lint::Tangle);
        assert!(
            tangles
                .iter()
                .any(|key| key.contains("app.billing.Invoice") && key.contains("app.queue.Queue")),
            "Invoice and Queue know each other: {tangles:?}"
        );

        let leaks = keys(&diagnostics, Lint::FieldLeak);
        assert!(
            leaks.contains(&"app.queue.Queue::items"),
            "items leaks directly and through the getter: {leaks:?}"
        );
        let leak = diagnostics
            .iter()
            .find(|diagnostic| {
                diagnostic.lint == Lint::FieldLeak && diagnostic.key == "app.queue.Queue::items"
            })
            .expect("the leak of Queue.items");
        assert!(
            leak.notes.iter().any(|note| note.contains(", through ")),
            "the getter hands the field out: {:?}",
            leak.notes
        );

        // Test code is analysed but never counted.
        let files: BTreeSet<&str> = diagnostics
            .iter()
            .filter_map(|diagnostic| diagnostic.location.as_ref())
            .map(|location| location.file.as_str())
            .collect();
        assert!(
            files.iter().all(|file| !file.starts_with("tests/")),
            "test files raise no diagnostics: {files:?}"
        );
        let test_file = program
            .files
            .iter()
            .find(|file| file.path == "tests/test_store.py")
            .expect("the test file is discovered");
        assert!(test_file.test);
    }

    #[test]
    fn an_init_is_no_method_that_makes_a_class_guard_its_fields() {
        let temp = TempWorkspace::new("init-guard");
        let root = temp.path();
        write(root, PROJECT, PYPROJECT);
        write(root, "src/app/__init__.py", "");
        write(
            root,
            "src/app/event.py",
            "class Event:\n\
             \x20   def __init__(self, name: str):\n\
             \x20       self._name = name.lower()\n\
             \x20       self._tags: list[str] = []\n\
             \n\
             \x20   def tags(self) -> list[str]:\n\
             \x20       return self._tags\n\
             \n\
             \x20   def name(self) -> str:\n\
             \x20       return self._name\n\
             \n\
             class Batch:\n\
             \x20   def __init__(self, limit: int):\n\
             \x20       self._limit = limit\n\
             \x20       self._tags: list[str] = []\n\
             \n\
             \x20   def tags(self) -> list[str]:\n\
             \x20       return self._tags\n\
             \n\
             \x20   def full(self) -> bool:\n\
             \x20       return self._limit <= len(self._tags)\n",
        );
        write(
            root,
            "src/app/caller.py",
            "from .event import Batch, Event\n\
             \n\
             def touch(event: Event, batch: Batch) -> None:\n\
             \x20   event.tags().append(\"a\")\n\
             \x20   batch.tags().append(\"b\")\n",
        );
        let (_, diagnostics) = analyze(root);
        let leaks = keys(&diagnostics, Lint::FieldLeak);
        // `__init__` and getters are no method that works on the fields.
        assert!(
            !leaks.iter().any(|key| key.contains("Event")),
            "a class with only `__init__` and getters guards nothing: {leaks:?}"
        );
        // A method of its own that uses them is.
        assert!(
            leaks.contains(&"app.event.Batch::_tags"),
            "a class with a working method guards its fields: {leaks:?}"
        );
    }

    #[test]
    fn local_types_come_from_annotations_calls_and_factories() {
        let temp = TempWorkspace::new("py-mod");
        let root = temp.path();
        write(root, PROJECT, PYPROJECT);
        write(
            root,
            "src/app/__init__.py",
            "from .queue import Queue, make_queue\n",
        );
        write(
            root,
            "src/app/queue.py",
            "class Queue:\n\
             \x20   def __init__(self):\n\
             \x20       self.items: list[int] = []\n\
             \n\
             \x20   def push(self, item: int) -> None:\n\
             \x20       self.items.append(item)\n\
             \n\
             def make_queue() -> Queue:\n\
             \x20   return Queue()\n",
        );
        write(
            root,
            "src/app/use.py",
            "from .queue import Queue, make_queue\n\
             \n\
             def from_annotation(queue: Queue) -> None:\n\
             \x20   queue.push(1)\n\
             \n\
             def from_constructor() -> None:\n\
             \x20   queue = Queue()\n\
             \x20   queue.push(2)\n\
             \n\
             def from_factory() -> None:\n\
             \x20   queue = make_queue()\n\
             \x20   queue.push(3)\n",
        );
        let (program, _) = analyze(root);

        let push = member(&program, "Queue", "push");
        let mut holders: Vec<&str> = program
            .references
            .iter()
            .filter(|reference| reference.item == push)
            .filter_map(|reference| reference.holder)
            .map(|holder| program.items[holder.index()].name.as_str())
            .collect();
        holders.sort();
        holders.dedup();
        assert_eq!(
            holders,
            ["from_annotation", "from_constructor", "from_factory"],
            "every receiver type reaches Queue.push"
        );
        assert!(
            program
                .references
                .iter()
                .any(|reference| reference.item == push && !reference.copies),
            "a method call is not a copy"
        );
    }

    #[test]
    fn python_handles_module_imports_inheritance_untyped_properties_and_docstrings() {
        let temp = TempWorkspace::new("py-edge");
        let root = temp.path();
        write(root, PROJECT, PYPROJECT);
        write(root, "src/app/__init__.py", "");
        write(root, "src/app/queue/__init__.py", "");
        write(
            root,
            "src/app/queue/ring.py",
            "class Inner:\n\
             \x20   def push(self, v):\n\
             \x20       pass\n\
             \n\
             class RunQueue:\n\
             \x20   def __init__(self, limit):\n\
             \x20       self.items = []\n\
             \x20       self.dirty = False\n\
             \x20       self._limit = limit\n\
             \x20       self._inner = Inner()\n\
             \n\
             \x20   def push(self, v):\n\
             \x20       \"\"\"Forward with a docstring.\"\"\"\n\
             \x20       self._inner.push(v)\n\
             \n\
             \x20   def full(self):\n\
             \x20       return len(self.items) >= self._limit\n\
             \n\
             \x20   def first(self):\n\
             \x20       return self.items[0]\n\
             \n\
             \x20   def dirty_contents(self):\n\
             \x20       self.dirty = True\n\
             \x20       return self.items\n\
             \n\
             \x20   @property\n\
             \x20   def contents(self):\n\
             \x20       return self.items\n\
             \n\
             def make_queue(limit):\n\
             \x20   return RunQueue(limit)\n",
        );
        // Exercises:
        // 1. `import app.queue.ring as rmod` -> local initialized via namespace call
        // 2. `from app.queue import ring` -> submodule bound by `from` import
        // 3. `import app.queue.ring` -> multi-dot module chain `app.queue.ring.RunQueue()`
        write(
            root,
            "src/app/consumer.py",
            "import app.queue.ring\n\
             import app.queue.ring as rmod\n\
             from app.queue import ring\n\
             \n\
             def via_alias():\n\
             \x20   q = rmod.RunQueue(1)\n\
             \x20   q.contents.append(1)\n\
             \n\
             def via_from_sub():\n\
             \x20   q = ring.RunQueue(2)\n\
             \x20   q.items.append(2)\n\
             \n\
             def via_dotted():\n\
             \x20   q = app.queue.ring.RunQueue(3)\n\
             \x20   q.items.append(3)\n",
        );
        // Inheritance cycle between `base.py` and `sub.py` via class base list.
        write(
            root,
            "src/app/base.py",
            "from .sub import Child\n\
             \n\
             class Base:\n\
             \x20   def make_child(self):\n\
             \x20       return Child()\n",
        );
        write(
            root,
            "src/app/sub.py",
            "from .base import Base\n\
             \n\
             class Child(Base):\n\
             \x20   pass\n",
        );

        let (program, diagnostics) = analyze(root);

        // Docstring does not prevent forwarding detection.
        let push = member(&program, "RunQueue", "push");
        assert!(
            matches!(program.wrappers.get(&push), Some(Wrapper::Forwarder { .. })),
            "documented forwarder should still be detected"
        );
        // `first` indexes `self.items[0]`, so it computes (not a pure accessor).
        let first = member(&program, "RunQueue", "first");
        assert!(!program.wrappers.contains_key(&first));
        // `dirty_contents` writes a non-param field, so it is not a pure accessor.
        let dirty_contents = member(&program, "RunQueue", "dirty_contents");
        assert!(!program.wrappers.contains_key(&dirty_contents));
        // Untyped `self.items = []` is inferred as `list`, so `@property contents` lends it.
        let contents = member(&program, "RunQueue", "contents");
        let items = member(&program, "RunQueue", "items");
        match program.wrappers.get(&contents) {
            Some(Wrapper::Accessor { lent, to_read, .. }) => {
                assert_eq!(lent, &[items]);
                assert!(!to_read);
            }
            other => panic!("untyped property should lend self.items: {other:?}"),
        }

        // All 3 consumer functions leak `RunQueue::items` (via alias, from-sub, and dotted import).
        let leak = diagnostics
            .iter()
            .find(|d| d.lint == Lint::FieldLeak && d.key == "app.queue.ring.RunQueue::items")
            .expect("RunQueue::items should leak");
        assert!(
            leak.message.contains("3 places in 1 module"),
            "all three import styles should resolve and report: {}",
            leak.message
        );

        // Inheritance creates a module cycle and tangle between `base` and `sub`.
        let cycles = keys(&diagnostics, Lint::ModuleCycle);
        assert!(
            cycles.contains(&"app.base,app.sub"),
            "inheritance cycle should be reported: {cycles:?}"
        );
    }
}
