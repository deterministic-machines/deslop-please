//! Kotlin frontend: Maven and Gradle builds as packages, the packages their
//! files declare as modules, and lowering by Tree-sitter into the IR.
//! What Kotlin shares with Java is in [`super::jvm`].

mod lower;

use std::path::Path;

use crate::Error;
use crate::configuration::Configuration;
use crate::tree::NodeId;
use crate::treesitter::lang::jvm;
use crate::treesitter::lang::{
    DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout,
};
use crate::treesitter::lowered::{Import, Lowered};

/// Kotlin frontend.
#[derive(Default)]
pub struct KotlinFrontend {
    imports: jvm::Imports,
}

impl LanguageFrontend for KotlinFrontend {
    fn language(&self) -> Language {
        Language::Kotlin
    }

    fn detect(&self, root: &Path) -> bool {
        jvm::detect(root)
    }

    fn discover(
        &self,
        root: &Path,
        _configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        jvm::discover(root, layout, Language::Kotlin, ".kt")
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
        _from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        self.imports.bind(layout, from_file, import)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::KotlinFrontend;
    use crate::analysis::{ItemId, ItemKind, Program, Wrapper};
    use crate::configuration::Configuration;
    use crate::treesitter::lang::{TempWorkspace, program_of};

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write fixture file");
    }

    fn item(program: &Program, name: &str, kind: ItemKind) -> ItemId {
        program
            .items
            .iter()
            .position(|item| item.name == name && item.kind == kind)
            .map(ItemId::new)
            .unwrap_or_else(|| {
                let names: Vec<String> = program
                    .items
                    .iter()
                    .map(|item| format!("{:?} {}", item.kind, item.name))
                    .collect();
                panic!("no {kind:?} item `{name}`: {names:#?}")
            })
    }

    fn references(program: &Program, holder: ItemId, target: ItemId) -> usize {
        program
            .references
            .iter()
            .filter(|reference| reference.holder == Some(holder) && reference.item == target)
            .count()
    }

    #[test]
    fn a_kotlin_build_resolves_into_a_model() {
        let temp = TempWorkspace::new("kotlin-shop");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"shop\"\n");
        write(root, "build.gradle.kts", "plugins { kotlin(\"jvm\") }\n");
        write(
            root,
            "src/main/kotlin/com/example/queue/Queue.kt",
            r#"
package com.example.queue

const val LIMIT = 8

class Queue(private val items: MutableList<Item> = ArrayList(), var head: Int = 0) : Sized {
    val count: Int
        get() = items.size

    val all: List<Item>
        get() = items

    fun push(item: Item) {
        if (items.size < LIMIT) {
            items.add(item)
        }
    }

    fun drain(): List<Item> = items

    override fun size(): Int {
        return items.size
    }

    companion object {
        const val MAX = 3

        fun empty(): Queue = Queue()
    }

    data class Item(val id: Int)
}

interface Sized {
    fun size(): Int
}

fun Queue.pushAll(items: List<Queue.Item>) {
    items.forEach { this.push(it) }
}
"#,
        );
        write(
            root,
            "src/main/kotlin/com/example/app/Scheduler.kt",
            r#"
package com.example.app

import com.example.queue.Queue
import com.example.queue.pushAll

class Scheduler {
    private val queue = Queue.empty()

    fun push(item: Queue.Item) {
        queue.push(item)
    }

    fun drain(): List<Queue.Item> = queue.drain()

    fun run() {
        val local = Queue()
        local.push(Queue.Item(1))
        for (item in local.drain()) {
            push(item)
        }
        local.pushAll(listOf())
    }
}
"#,
        );
        write(
            root,
            "src/test/kotlin/com/example/queue/QueueTest.kt",
            r#"
package com.example.queue

class QueueTest {
    fun pushes() {
        Thread.sleep(10)
        Queue().push(Queue.Item(1))
    }
}
"#,
        );
        let program = program_of(root, &KotlinFrontend::default(), &Configuration::default());

        let module_of = |path: &str| {
            program
                .files
                .iter()
                .find(|file| file.path == path)
                .unwrap_or_else(|| panic!("no file `{path}`"))
                .module
        };
        assert_eq!(
            program
                .tree
                .display(module_of("src/main/kotlin/com/example/queue/Queue.kt")),
            "shop.com.example.queue"
        );

        let queue = item(&program, "Queue", ItemKind::Type);
        let push = item(&program, "Queue::push", ItemKind::Function);
        let drain = item(&program, "Queue::drain", ItemKind::Function);
        let size = item(&program, "Queue::size", ItemKind::Function);
        let count = item(&program, "Queue::count", ItemKind::Function);
        let all = item(&program, "Queue::all", ItemKind::Function);
        let empty = item(&program, "Queue::empty", ItemKind::Function);
        let items = item(&program, "Queue::items", ItemKind::Field);
        item(&program, "Queue::head", ItemKind::Field);
        item(&program, "Queue::MAX", ItemKind::Constant);
        let limit = item(&program, "LIMIT", ItemKind::Constant);
        let inner = item(&program, "Queue::Item", ItemKind::Type);
        let push_all = item(&program, "pushAll", ItemKind::Function);
        assert_eq!(program.items[push.index()].parent, Some(queue));
        assert_eq!(program.items[inner.index()].parent, Some(queue));
        assert!(program.items[push.index()].takes_self);
        assert!(
            !program.items[empty.index()].takes_self,
            "a companion's function takes no `this`"
        );
        assert!(
            program.items[count.index()].takes_self,
            "a getter takes `this`"
        );

        assert_eq!(references(&program, push, items), 2);
        assert_eq!(references(&program, push, limit), 1);
        assert!(references(&program, empty, queue) >= 1);

        for getter in [drain, all] {
            match program.wrappers.get(&getter) {
                Some(Wrapper::Accessor { lent, .. }) => assert_eq!(lent, &[items]),
                other => panic!(
                    "`{}` is no accessor: {other:?}",
                    program.items[getter.index()].name
                ),
            }
        }
        assert!(!program.wrappers.contains_key(&size));
        assert_eq!(
            references(&program, push_all, push),
            1,
            "an extension calls through `this`"
        );

        let scheduler = item(&program, "Scheduler", ItemKind::Type);
        let scheduler_queue = item(&program, "Scheduler::queue", ItemKind::Field);
        assert_eq!(
            program.items[scheduler_queue.index()].parent,
            Some(scheduler)
        );
        let scheduler_push = item(&program, "Scheduler::push", ItemKind::Function);
        match program.wrappers.get(&scheduler_push) {
            Some(Wrapper::Forwarder { target, fields }) => {
                assert_eq!(*target, push);
                assert_eq!(fields, &[scheduler_queue]);
            }
            other => panic!("`Scheduler::push` is no forwarder: {other:?}"),
        }
        let run = item(&program, "Scheduler::run", ItemKind::Function);
        assert_eq!(
            references(&program, run, push),
            1,
            "a local's type gives its method"
        );
        assert_eq!(references(&program, run, drain), 1);
        assert_eq!(references(&program, run, scheduler_push), 1);
        assert_eq!(references(&program, run, push_all), 1);
        assert!(references(&program, run, inner) >= 1);

        assert_eq!(program.clock_uses.len(), 1, "{:?}", program.clock_uses);
    }

    #[test]
    fn accessors_nested_objects_supertypes_and_internal_members() {
        let temp = TempWorkspace::new("kotlin-members");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/k/Queue.kt",
            r#"
package k

open class Base(val n: Int)

class Queue : Base(1) {
    var size: Int = 0
        get() = field + 1
        private set(value) {
            field = value
        }

    fun go() = Inner.hi()

    object Inner {
        fun hi() = 1
    }
}

internal class Hidden(val tag: String)
"#,
        );
        let program = program_of(root, &KotlinFrontend::default(), &Configuration::default());
        let queue = item(&program, "Queue", ItemKind::Type);
        let base = item(&program, "Base", ItemKind::Type);
        let go = item(&program, "Queue::go", ItemKind::Function);
        let hi = item(&program, "Queue::Inner::hi", ItemKind::Function);
        item(&program, "Queue::size", ItemKind::Function);
        assert_eq!(references(&program, go, hi), 1, "`Inner` is `Queue.Inner`");
        assert!(
            references(&program, queue, base) >= 1,
            "`: Base(1)` calls `Base`"
        );
        let tag = item(&program, "Hidden::tag", ItemKind::Field);
        assert!(
            !program.items[tag.index()].may_escape,
            "a member of an `internal` class stays in its build"
        );
    }

    #[test]
    fn current_kotlin_syntax_is_read_to_the_end_of_the_file() {
        let temp = TempWorkspace::new("kotlin-syntax");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/k/Syntax.kt",
            r#"
package k

object Defaults { val size = listOf<Int>().size }

class Store {
    val items: List<String>
        field = mutableListOf()

    fun kind(x: Any): Int = when (x) {
        is String if x.isEmpty() -> 0
        else -> 1
    }

    fun put(data: MutableMap<String, Int>, k: String) {
        data[k] = 1
    }
}

context(store: Store)
fun first(): Int = store.kind("")

fun Store.second(): Int = kind("") + items.size
"#,
        );
        let program = program_of(root, &KotlinFrontend::default(), &Configuration::default());
        item(&program, "Store::items", ItemKind::Field);
        item(&program, "Store::put", ItemKind::Function);
        let kind = item(&program, "Store::kind", ItemKind::Function);
        let first = item(&program, "first", ItemKind::Function);
        assert_eq!(references(&program, first, kind), 1);
        let second = item(&program, "second", ItemKind::Function);
        let items = item(&program, "Store::items", ItemKind::Field);
        assert_eq!(references(&program, second, kind), 1);
        assert_eq!(
            references(&program, second, items),
            1,
            "`items` is `this.items`"
        );
    }

    #[test]
    fn an_expect_declaration_gives_way_to_its_actual_one() {
        let temp = TempWorkspace::new("kotlin-expect");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/commonMain/kotlin/k/Clock.kt",
            "package k\n\nexpect fun now(): Long\n\nexpect class Ticker { fun tick() }\n\nfun later(): Long = now() + 1\n",
        );
        write(
            root,
            "src/jvmMain/kotlin/k/Clock.jvm.kt",
            "package k\n\nactual fun now(): Long = 0\n\nactual class Ticker { actual fun tick() {} }\n",
        );
        let program = program_of(root, &KotlinFrontend::default(), &Configuration::default());
        let count = |name: &str| {
            program
                .items
                .iter()
                .filter(|item| item.name == name)
                .count()
        };
        assert_eq!(count("now"), 1);
        assert_eq!(count("Ticker::tick"), 1);
        let later = item(&program, "later", ItemKind::Function);
        let now = item(&program, "now", ItemKind::Function);
        assert_eq!(references(&program, later, now), 1);
    }

    #[test]
    fn a_member_of_a_named_companion_is_imported_through_its_class() {
        let temp = TempWorkspace::new("kotlin-companion");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/c/Channel.kt",
            "package c\n\nclass Channel {\n    companion object Factory {\n        const val CONFLATED = -1\n    }\n}\n",
        );
        write(
            root,
            "src/main/kotlin/app/Main.kt",
            "package app\n\nimport c.Channel.Factory.CONFLATED\n\nfun capacity(): Int = CONFLATED\n",
        );
        let program = program_of(root, &KotlinFrontend::default(), &Configuration::default());
        let capacity = item(&program, "capacity", ItemKind::Function);
        let conflated = item(&program, "Channel::CONFLATED", ItemKind::Constant);
        assert_eq!(references(&program, capacity, conflated), 1);
    }
}
