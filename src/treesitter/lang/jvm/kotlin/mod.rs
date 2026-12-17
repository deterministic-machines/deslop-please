//! Kotlin's lowering, and its tests through [`super::JvmFrontend`], which
//! reads Kotlin as it reads Java.

pub(super) mod lower;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::super::JvmFrontend;
    use crate::analysis::{ItemId, ItemKind, Program, Wrapper};
    use crate::configuration::Configuration;
    use crate::language::Language;
    use crate::treesitter::lang::{TempWorkspace, program_of};

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write fixture file");
    }

    fn build(root: &Path) -> Program {
        program_of(
            root,
            &JvmFrontend::new(Language::Kotlin),
            &Configuration::default(),
        )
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
        let program = build(root);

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
        let program = build(root);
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
        let program = build(root);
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
        let program = build(root);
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
        let program = build(root);
        let capacity = item(&program, "capacity", ItemKind::Function);
        let conflated = item(&program, "Channel::CONFLATED", ItemKind::Constant);
        assert_eq!(references(&program, capacity, conflated), 1);
    }

    #[test]
    fn a_call_names_the_overload_that_takes_as_many_arguments() {
        let temp = TempWorkspace::new("kotlin-overloads");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/p/a/Key.kt",
            r#"
package p.a

class Key {
    fun near(): Int = 0
    fun near(dx: Int, dz: Int = 0): Int = dx + dz
    fun near(name: String, flag: Boolean, step: Int, vararg more: Int): Int = step
    fun each(action: (Int) -> Unit) {}
    fun each(from: Int, action: (Int) -> Unit) {}
    fun mark(x: Int, y: Int = 0) {}
    fun mark(name: String) {}
}

fun make(x: Int): Key = Key()
fun make(x: Int, z: Int): Key = Key()

fun Key.shift(dx: Int): Int = dx
fun Key.shift(dx: Int, dz: Int): Int = dx + dz
"#,
        );
        write(
            root,
            "src/main/kotlin/p/b/User.kt",
            r#"
package p.b

import p.a.make
import p.a.shift

class User {
    fun use() {
        val key = make(1)
        make(1, 2)
        key.near()
        key.near(1)
        key.near(1, 2)
        key.near("a", true, 1)
        key.near("a", true, 1, 2, 3)
        key.each { }
        key.each(1) { }
        key.shift(1)
        key.shift(1, 2)
        key.mark(1, 2)
        key.mark("a")
        val near = key::near
    }
}
"#,
        );
        let program = build(root);
        let overloads = |name: &str| -> Vec<ItemId> {
            (0..program.items.len())
                .map(ItemId::new)
                .filter(|&id| {
                    let item = &program.items[id.index()];
                    item.name == name && item.kind == ItemKind::Function
                })
                .collect()
        };
        let (make, near, each, shift, mark) = (
            overloads("make"),
            overloads("Key::near"),
            overloads("Key::each"),
            overloads("shift"),
            overloads("Key::mark"),
        );
        let used = item(&program, "User::use", ItemKind::Function);
        let named: Vec<(u32, ItemId)> = program
            .references
            .iter()
            .filter(|reference| {
                reference.holder == Some(used)
                    && [&make, &near, &each, &shift, &mark]
                        .iter()
                        .any(|group| group.contains(&reference.item))
            })
            .map(|reference| (reference.line, reference.item))
            .collect();
        assert_eq!(
            named,
            [
                (9, make[0]),
                (10, make[1]),
                (11, near[0]),
                (12, near[1]),
                (13, near[1]),
                (14, near[2]),
                (15, near[2]),
                (16, each[0]),
                (17, each[1]),
                (18, shift[0]),
                (19, shift[1]),
                (20, mark[0]),
            ],
            "a default may be left out, a `vararg` takes any number and a \
             trailing lambda is an argument; `mark(\"a\")` could be either \
             `mark` by count, and `key::near` any `near`, so they name none"
        );
    }

    #[test]
    fn extensions_respect_receiver_types_and_inheritance_chaining_and_ir_validates() {
        let temp = TempWorkspace::new("kotlin-regressions");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"shop\"\n");
        // Named `A_*.kt` so it sorts BEFORE `Z_Base.kt`, verifying two-pass `bind_jvm`.
        write(
            root,
            "src/main/kotlin/app/A_Consumer.kt",
            r#"
package app

import core.Queue
import core.Ring
import core.Store
import core.Sub
import core.SubQueue
import core.Unrelated
import core.format
import core.sleep

val limit = 99

class Config(limit: Int) {
    val cap = limit * 2
    val prop: Int = limit
        get() = field + 1
}

class Consumer(val sub: Sub) {
    val q = sub.makeQueue()

    fun go(queue: Queue, subQueue: SubQueue, ring: Ring, other: Unrelated, text: String) {
        q.push(1)
        sub.queue.push(2)
        sub.getQueue().items = mutableListOf()
        queue.format()
        subQueue.format()
        ring.format()
        other.format()
        text.format()
        when {}
        val anon = object {
            fun stub()
        }
    }
}

fun Store.leakItems() {
    items.add("x")
}
"#,
        );
        write(
            root,
            "src/main/kotlin/core/Z_Base.kt",
            r#"
package core

open class Queue {
    var items: MutableList<String> = mutableListOf()
    fun push(x: Int) {}
}

class SubQueue : Queue()
class Ring
class Unrelated

class Store {
    private var secret = 0
    val items: MutableList<String> = mutableListOf()
    fun touch() { secret += 1 }
}

open class Base {
    private val backing = Queue()
    fun makeQueue(): Queue = backing
    fun getQueue(): Queue = backing
    val queue: Queue
        get() = backing
}

class Sub : Base()

fun Queue.format(): String = "q"
fun Ring.format(): String = "r"
fun Queue.sleep(ms: Long) {}
"#,
        );
        write(
            root,
            "src/test/kotlin/app/SleepTest.kt",
            r#"
package app

import core.sleep

class SleepTest {
    fun sleeps() {
        Thread.sleep(10)
    }
}
"#,
        );

        let workspace = crate::treesitter::ir(root, &Configuration::default(), &[Language::Kotlin])
            .expect("ir builds");
        let problems = crate::ir::validate(&workspace);
        assert!(problems.is_empty(), "invalid IR: {problems:?}");

        let program = crate::analysis::analyze(&workspace);

        // Two-pass untyped field inference + inherited Kotlin getter chaining + call-chain assignment.
        let go = item(&program, "Consumer::go", ItemKind::Function);
        let push = item(&program, "Queue::push", ItemKind::Function);
        let queue_items = item(&program, "Queue::items", ItemKind::Field);
        let get_queue = item(&program, "Base::getQueue", ItemKind::Function);
        assert_eq!(references(&program, go, push), 2);
        assert_eq!(references(&program, go, get_queue), 1);
        assert_eq!(references(&program, go, queue_items), 1);

        // Extension dispatch matches receiver type (and does NOT match unrelated/external receivers).
        let format_fns: Vec<ItemId> = program
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.name == "format" && item.kind == ItemKind::Function)
            .map(|(i, _)| ItemId::new(i))
            .collect();
        assert_eq!(format_fns.len(), 2);
        assert_eq!(
            references(&program, go, format_fns[0]),
            2,
            "Queue.format called on `queue` and `subQueue`, not `ring`, `other`, or `text`"
        );
        assert_eq!(
            references(&program, go, format_fns[1]),
            1,
            "Ring.format called only on `ring`, not `queue`, `other`, or `text`"
        );

        // `Thread.sleep(10)` is not shadowed by `fun Queue.sleep(ms: Long)`.
        assert_eq!(program.clock_uses.len(), 1, "{:?}", program.clock_uses);
        assert_eq!(program.clock_uses[0].call, "Thread.sleep");

        // Primary constructor param `limit` in `Config` initializers stays local, not top-level `limit`.
        let top_limit = item(&program, "limit", ItemKind::Constant);
        let config = item(&program, "Config", ItemKind::Type);
        let cap = item(&program, "Config::cap", ItemKind::Field);
        assert_eq!(references(&program, cap, top_limit), 0);
        assert_eq!(references(&program, config, top_limit), 0);

        // Extension bare mutation `items.add("x")` triggers `field-leak` on `Store::items`.
        let leaks: Vec<_> = crate::lint::check(&program, None)
            .into_iter()
            .filter(|d| d.lint == crate::lint::Lint::FieldLeak)
            .collect();
        assert!(
            leaks.iter().any(|d| d.key.ends_with("Store::items")),
            "expected extension field leak for Store::items, got: {:?}",
            leaks.iter().map(|d| &d.message).collect::<Vec<_>>()
        );
    }
}
