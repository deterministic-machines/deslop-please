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

    mod lambdas;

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
        assert_eq!(
            references(&program, queue, base),
            1,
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
    fn a_zone_held_in_a_name_reads_the_real_clock_and_a_clock_is_injected() {
        let temp = TempWorkspace::new("kotlin-clock-zone");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/com/example/time/Zones.kt",
            r#"
package com.example.time

import java.time.Clock
import java.time.Instant
import java.time.ZoneId
import java.time.ZoneOffset

val MOSCOW: ZoneId = ZoneId.of("Europe/Moscow")
val UTC = ZoneOffset.UTC
val FIXED = Clock.fixed(Instant.EPOCH, ZoneOffset.UTC)

fun zone(): ZoneId = MOSCOW
"#,
        );
        let test = r#"
package com.example.time

import java.time.Clock
import java.time.Instant
import java.time.LocalDate
import java.time.OffsetDateTime
import java.time.ZoneId

class ZonesTest {
    fun zones(param: ZoneId) {
        val local = ZoneId.of("UTC")
        OffsetDateTime.now(MOSCOW) // real
        LocalDate.now(UTC) // real
        LocalDate.now(zone()) // real
        LocalDate.now(local) // real
        LocalDate.now(param) // real
    }

    fun clocks(clock: Clock) {
        val fixed: Clock = Clock.fixed(Instant.EPOCH, MOSCOW)
        Instant.now(clock)
        LocalDate.now(clock)
        LocalDate.now(fixed)
        LocalDate.now(FIXED)
    }

    fun unknown(source: Source) {
        val given = source.next()
        LocalDate.now(given)
        LocalDate.now(source.next())
    }

    fun scopes(zone: Clock, flag: Boolean) {
        if (flag) {
            val zone = ZoneId.of("UTC")
            LocalDate.now(zone) // real
        }
        LocalDate.now(zone)
    }
}
"#;
        write(root, "src/test/kotlin/com/example/time/ZonesTest.kt", test);
        let program = build(root);
        let real: Vec<u32> = (1..)
            .zip(test.lines())
            .filter(|(_, line)| line.ends_with("// real"))
            .map(|(at, _)| at)
            .collect();
        let lines: Vec<u32> = program.clock_uses.iter().map(|used| used.line).collect();
        assert_eq!(lines, real, "{:?}", program.clock_uses);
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
    fn an_enum_constant_or_object_a_property_holds_is_read_not_leaked() {
        let temp = TempWorkspace::new("kotlin-enum-field");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/q/Ev.kt",
            r#"
package q

enum class Kind {
    A,
    B;

    var hits = 0

    fun next(): Kind = if (this == A) B else A

    fun bump() {
        hits++
    }
}

object Registry {
    val names = mutableListOf<String>()

    fun add(name: String) {
        names.add(name)
    }
}

class Ev {
    private var kind: Kind = Kind.A
    private val registry: Registry = Registry
    private var last: Kind = Kind.B
    var state: Kind? = null
    private var hits = 0

    fun kind(): Kind = kind

    fun registry(): Registry = registry

    fun setLast(value: Kind) {
        last = value
    }

    fun hit() {
        hits++
        if (kind == Kind.B) hits--
    }
}
"#,
        );
        write(
            root,
            "src/main/kotlin/app/App.kt",
            r#"
package app

import q.Ev
import q.Kind

class App {
    fun use(e: Ev): Boolean {
        val named = when (e.kind()) {
            Kind.A -> true
            Kind.B -> false
        }
        return named ||
            e.kind() == Kind.A ||
            e.kind().ordinal == 0 ||
            e.kind().next() == Kind.B ||
            e.state?.next() == Kind.A
    }

    fun change(e: Ev) {
        e.setLast(Kind.A)
    }

    // What changes is the constant's or the object's own state, not Ev's.
    fun count(e: Ev) {
        e.kind().bump()
        e.registry().add("x")
    }
}
"#,
        );
        let program = build(root);
        let leaks: Vec<String> = crate::lint::check(&program, None)
            .into_iter()
            .filter(|d| d.lint == crate::lint::Lint::FieldLeak)
            .map(|d| d.key)
            .collect();
        assert_eq!(
            leaks,
            ["x.q.Ev::last"],
            "only writing an enum property leaks it, not calling the constant or the object it holds"
        );
    }

    #[test]
    fn a_simple_name_is_read_through_the_imports_of_its_own_file() {
        let temp = TempWorkspace::new("kotlin-file-imports");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        for (path, text) in [
            (
                "p/h/Config.kt",
                "package p.h\n\nobject Config { fun v() = 1 }\n",
            ),
            (
                "p/i/Config.kt",
                "package p.i\n\nobject Config { fun v() = 2 }\n",
            ),
            (
                "p/k/Profile.kt",
                "package p.k\n\nclass Profile { fun go() {} }\n",
            ),
            (
                "p/g/Profile.kt",
                "package p.g\n\nclass Profile { fun go() {} }\n",
            ),
            (
                "p/g/H.kt",
                "package p.g\n\nimport p.h.Config\n\nfun h() = Config.v()\n",
            ),
            (
                "p/g/I.kt",
                "package p.g\n\nimport p.i.Config\n\nfun i() = Config.v()\n",
            ),
            (
                "p/g/Single.kt",
                "package p.g\n\nimport p.k.Profile\n\nfun single() { Profile().go() }\n",
            ),
            (
                "p/g/Star.kt",
                "package p.g\n\nimport p.k.*\n\nfun star() { Profile().go() }\n",
            ),
            (
                "p/g/Library.kt",
                "package p.g\n\nimport com.lib.Profile\nimport p.k.*\n\nfun library() { Profile().go() }\n",
            ),
            (
                "p/g/Aliased.kt",
                "package p.g\n\nimport p.k.Profile as Remote\n\nfun aliased() { Remote().go() }\nfun unaliased() { Profile().go() }\n",
            ),
        ] {
            write(root, &format!("src/main/kotlin/{path}"), text);
        }
        let program = build(root);
        let declared_in = |path: &str, name: &str, kind: ItemKind| {
            let at = program
                .items
                .iter()
                .position(|item| {
                    item.name == name
                        && item.kind == kind
                        && item.file.is_some_and(|file| {
                            program.files[file.index()].path == format!("src/main/kotlin/{path}")
                        })
                })
                .unwrap_or_else(|| panic!("no {kind:?} `{name}` in {path}"));
            ItemId::new(at)
        };
        let h_v = declared_in("p/h/Config.kt", "Config::v", ItemKind::Function);
        let i_v = declared_in("p/i/Config.kt", "Config::v", ItemKind::Function);
        let k_go = declared_in("p/k/Profile.kt", "Profile::go", ItemKind::Function);
        let g_go = declared_in("p/g/Profile.kt", "Profile::go", ItemKind::Function);
        let h = item(&program, "h", ItemKind::Function);
        let i = item(&program, "i", ItemKind::Function);
        assert_eq!(
            (references(&program, h, h_v), references(&program, h, i_v)),
            (1, 0),
            "another file of the package imports another Config"
        );
        assert_eq!(
            (references(&program, i, i_v), references(&program, i, h_v)),
            (1, 0)
        );
        for (holder, remote, local) in [
            ("single", 1, 0),
            ("star", 0, 1),
            ("aliased", 1, 0),
            ("unaliased", 0, 1),
            ("library", 0, 0),
        ] {
            let holder_id = item(&program, holder, ItemKind::Function);
            assert_eq!(
                (
                    references(&program, holder_id, k_go),
                    references(&program, holder_id, g_go)
                ),
                (remote, local),
                "an explicit import shadows the package's class, found in the workspace or not, and that class shadows a star import: {holder}"
            );
        }
    }

    #[test]
    fn an_extension_of_a_library_type_or_a_companion_is_called_through_its_receiver() {
        let temp = TempWorkspace::new("kotlin-library-extensions");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/p/a/Ext.kt",
            r#"
package p.a

import org.bukkit.entity.Player
import p.b.Box

class Foo {
    companion object {
        fun make(): Foo = Foo()
    }
}

fun Player.sendPrefixed(msg: String) {}
fun String.shout(): String = this
fun Foo.Companion.fromId(id: Int): Foo = make()
fun Box.poke() {}
fun Long.sleep() {}
fun Player.greetAll() {
    this.sendPrefixed("all")
}
"#,
        );
        write(
            root,
            "src/main/kotlin/p/b/Box.kt",
            r#"
package p.b

import org.bukkit.entity.Player
import p.a.*

class Box {
    fun greet(player: Player) {
        player.sendPrefixed("hi")
        "s".shout()
    }

    fun load(): Foo = Foo.fromId(1)

    fun touch() {
        this.poke()
    }
}
"#,
        );
        write(
            root,
            "src/test/kotlin/p/b/NapTest.kt",
            r#"
package p.b

import p.a.sleep

class NapTest {
    fun nap() {
        Thread.sleep(10)
    }
}
"#,
        );
        let program = build(root);
        let send_prefixed = item(&program, "sendPrefixed", ItemKind::Function);
        let greet = item(&program, "Box::greet", ItemKind::Function);
        let greet_all = item(&program, "greetAll", ItemKind::Function);
        assert_eq!(references(&program, greet, send_prefixed), 1);
        assert_eq!(
            references(&program, greet_all, send_prefixed),
            1,
            "an extension of a library type calls another through `this`"
        );
        let shout = item(&program, "shout", ItemKind::Function);
        assert_eq!(references(&program, greet, shout), 1);
        let load = item(&program, "Box::load", ItemKind::Function);
        let from_id = item(&program, "fromId", ItemKind::Function);
        assert_eq!(references(&program, load, from_id), 1);
        let touch = item(&program, "Box::touch", ItemKind::Function);
        let poke = item(&program, "poke", ItemKind::Function);
        assert_eq!(references(&program, touch, poke), 1);

        // `Thread.sleep` reaches a class outside the workspace by name; an
        // extension of another type is not what it calls.
        let nap = item(&program, "NapTest::nap", ItemKind::Function);
        let sleep = item(&program, "sleep", ItemKind::Function);
        assert_eq!(references(&program, nap, sleep), 0);
        assert_eq!(program.clock_uses.len(), 1, "{:?}", program.clock_uses);
        assert_eq!(program.clock_uses[0].call, "Thread.sleep");
    }

    #[test]
    fn a_call_takes_the_extension_of_its_receiver_type_before_one_of_a_library_type() {
        let temp = TempWorkspace::new("kotlin-same-named-extensions");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/p/a/Ext.kt",
            r#"
package p.a

import org.bukkit.entity.Player

class Queue
class Ring

fun Player.describe(): String = "player"
fun Queue.describe(): String = "queue"
fun String.describe(): String = "string"
"#,
        );
        write(
            root,
            "src/main/kotlin/p/b/Use.kt",
            r#"
package p.b

import org.bukkit.entity.Player
import p.a.Queue
import p.a.Ring
import p.a.describe

fun onQueue(queue: Queue) = queue.describe()
fun onPlayer(player: Player) = player.describe()
fun onRing(ring: Ring) = ring.describe()
"#,
        );
        let program = build(root);
        let describe: Vec<ItemId> = program
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.name == "describe" && item.kind == ItemKind::Function)
            .map(|(at, _)| ItemId::new(at))
            .collect();
        let [of_player, of_queue, of_string] = describe[..] else {
            panic!("three `describe` extensions: {describe:?}");
        };
        let on_queue = item(&program, "onQueue", ItemKind::Function);
        assert_eq!(references(&program, on_queue, of_queue), 1);
        assert_eq!(references(&program, on_queue, of_player), 0);
        // `player` is declared a `Player`, which tells its extension from
        // the one of `String`.
        let on_player = item(&program, "onPlayer", ItemKind::Function);
        assert_eq!(references(&program, on_player, of_player), 1);
        assert_eq!(references(&program, on_player, of_queue), 0);
        assert_eq!(references(&program, on_player, of_string), 0);
        // `Ring` extends nothing outside the workspace, so no extension of
        // a library type is called on it.
        let on_ring = item(&program, "onRing", ItemKind::Function);
        assert_eq!(references(&program, on_ring, of_queue), 0);
        assert_eq!(references(&program, on_ring, of_player), 0);
        assert_eq!(references(&program, on_ring, of_string), 0);
    }

    #[test]
    fn a_call_binds_an_extension_of_a_library_type_only_when_one_type_fits_its_receiver() {
        let temp = TempWorkspace::new("kotlin-library-extension-guesses");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/p/a/Ext.kt",
            r#"
package p.a

import org.bukkit.entity.Entity
import org.bukkit.entity.Player

class Widget {
    fun render() {}
}
class Ring
class Panel {
    fun paint() {}
}
class Hero : Player()
class Mob : Entity()

fun Player.render() {}
fun String.render() {}
fun Player.paint() {}
fun Player.only() {}
fun Any.trace() {}
fun Player.greet() {
    this.render()
}
"#,
        );
        write(
            root,
            "src/main/kotlin/p/b/Use.kt",
            r#"
package p.b

import org.bukkit.Bukkit
import org.bukkit.entity.Player
import p.a.*

fun onPlayer(player: Player) = player.render()
fun onText(text: String) = text.render()
fun onUnknown() = Bukkit.getPlayer("a").render()
fun onUnknownOnly() = Bukkit.getPlayer("a").only()
fun onRing(ring: Ring) = ring.only()
fun onRingTrace(ring: Ring) = ring.trace()
fun onPanel(panel: Panel) = panel.paint()
fun onHero(hero: Hero) = hero.only()
fun onMob(mob: Mob) = mob.only()
"#,
        );
        let program = build(root);
        let all = |name: &str| -> Vec<ItemId> {
            program
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.name == name && item.kind == ItemKind::Function)
                .map(|(at, _)| ItemId::new(at))
                .collect()
        };
        let [render_of_player, render_of_string] = all("render")[..] else {
            panic!("two `render` extensions");
        };
        let calls = |caller: &str, target: ItemId| {
            references(&program, item(&program, caller, ItemKind::Function), target)
        };

        // The type a value is declared with tells extensions of library
        // types apart, `this` of an extension included.
        assert_eq!(calls("onPlayer", render_of_player), 1);
        assert_eq!(calls("onPlayer", render_of_string), 0);
        assert_eq!(calls("onText", render_of_string), 1);
        assert_eq!(calls("onText", render_of_player), 0);
        assert_eq!(calls("greet", render_of_player), 1);
        assert_eq!(calls("greet", render_of_string), 0);

        // A value of a type not known may be a `Player`, a `String` or a
        // `Widget`, whose own `render` would win: nothing is bound. With one
        // extension of the name and no member of it, that one is.
        let widget_render = item(&program, "Widget::render", ItemKind::Function);
        for target in [render_of_player, render_of_string, widget_render] {
            assert_eq!(calls("onUnknown", target), 0);
        }
        let only = item(&program, "only", ItemKind::Function);
        assert_eq!(calls("onUnknownOnly", only), 1);

        // A workspace type takes an extension of a library type only when it
        // extends that type, or when the extension is of `Any`.
        assert_eq!(calls("onRing", only), 0);
        let trace = item(&program, "trace", ItemKind::Function);
        assert_eq!(calls("onRingTrace", trace), 1);
        assert_eq!(calls("onHero", only), 1);
        assert_eq!(calls("onMob", only), 0);

        // A member wins over an extension of the same name.
        let panel_paint = item(&program, "Panel::paint", ItemKind::Function);
        let paint = item(&program, "paint", ItemKind::Function);
        assert_eq!(calls("onPanel", panel_paint), 1);
        assert_eq!(calls("onPanel", paint), 0);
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

    #[test]
    fn a_type_uses_the_supertypes_it_names_without_a_call() {
        let temp = TempWorkspace::new("kotlin-supertypes");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/k/a/Api.kt",
            "package k.a\n\ninterface Api {\n    fun call()\n}\n\nopen class Base<T>(n: Int)\n\nclass Item\n",
        );
        write(
            root,
            "src/main/kotlin/k/b/Sub.kt",
            r#"
package k.b

import k.a.Api
import k.a.Base
import k.a.Item

class Sub : Api {
    override fun call() {}
}

class Delegating : Api by Sub()

class Called : Base<Item>(1)

fun anonymous(): Any = object : Api {
    override fun call() {}
}
"#,
        );
        let program = build(root);
        let api = item(&program, "Api", ItemKind::Type);
        let sub = item(&program, "Sub", ItemKind::Type);
        let delegating = item(&program, "Delegating", ItemKind::Type);
        assert_eq!(references(&program, sub, api), 1, "`: Api`");
        assert_eq!(references(&program, delegating, api), 1, "`: Api by`");
        assert_eq!(references(&program, delegating, sub), 1, "`by Sub()`");
        let called = item(&program, "Called", ItemKind::Type);
        let base = item(&program, "Base", ItemKind::Type);
        let element = item(&program, "Item", ItemKind::Type);
        assert_eq!(references(&program, called, base), 1, "`Base<Item>(1)`");
        assert_eq!(references(&program, called, element), 1, "`<Item>`");
        let anonymous = item(&program, "anonymous", ItemKind::Function);
        assert_eq!(references(&program, anonymous, api), 1, "`object : Api`");
    }

    #[test]
    fn constructors_and_initializers_are_no_method_that_makes_a_class_guard_its_fields() {
        let temp = TempWorkspace::new("kotlin-constructor-guard");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/q/Event.kt",
            r#"
package q

class Event(private val name: String) {
    private val tags: MutableList<String> = mutableListOf(name.lowercase())
    private var size: Int = 0

    init {
        tags.add(name.uppercase())
    }

    constructor(name: String, size: Int) : this(name) {
        this.size = size + tags.size
    }

    fun tags(): MutableList<String> = tags
    fun name(): String = name
}
"#,
        );
        write(
            root,
            "src/main/kotlin/q/Batch.kt",
            r#"
package q

class Batch(private val limit: Int) {
    private val tags: MutableList<String> = mutableListOf()

    fun tags(): MutableList<String> = tags
    fun full(): Boolean = tags.size >= limit
}
"#,
        );
        write(
            root,
            "src/main/kotlin/app/Caller.kt",
            r#"
package app

import q.Batch
import q.Event

class Caller {
    fun touch(event: Event, batch: Batch) {
        event.tags().add("a")
        batch.tags().add("b")
    }
}
"#,
        );
        let program = build(root);
        let leaks: Vec<String> = crate::lint::check(&program, None)
            .into_iter()
            .filter(|d| d.lint == crate::lint::Lint::FieldLeak)
            .map(|d| d.key)
            .collect();
        // Its property initializers, `init` block and secondary constructor
        // are no method that works on the fields.
        assert!(
            !leaks.iter().any(|key| key.contains("Event")),
            "a class with only constructors and getters guards nothing: {leaks:?}"
        );
        // A method of its own that uses them is.
        assert!(
            leaks.iter().any(|key| key.ends_with("Batch::tags")),
            "a class with a working method guards its fields: {leaks:?}"
        );
    }

    #[test]
    fn a_method_called_on_an_immutable_value_only_reads_it() {
        let temp = TempWorkspace::new("kotlin-immutable-values");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"shop\"\n");
        write(
            root,
            "src/main/kotlin/p/Run.kt",
            r#"
package p

import java.time.Duration
import java.time.Instant
import java.util.Date

class Run {
    private var hits = 0
    val from: Instant = Instant.EPOCH
    val timeout: Duration = Duration.ZERO
    var limit: Duration = Duration.ZERO
    val seen: Date = Date()

    fun hit() { hits++ }
}
"#,
        );
        write(
            root,
            "src/main/kotlin/q/Report.kt",
            r#"
package q

import java.time.Duration
import p.Run

class Report {
    fun since(run: Run): Long = run.from.toEpochMilli()
    fun longer(run: Run): Duration = run.timeout.plus(Duration.ofSeconds(1))
    fun reset(run: Run) { run.limit = Duration.ZERO }
    fun touch(run: Run) { run.seen.setTime(0L) }
}
"#,
        );
        let program = build(root);
        let mut leaks: Vec<String> = crate::lint::check(&program, None)
            .into_iter()
            .filter(|d| d.lint == crate::lint::Lint::FieldLeak)
            .map(|d| d.key)
            .collect();
        leaks.sort_unstable();
        // Writing a property and calling a method on a mutable `Date` stay leaks.
        assert_eq!(leaks, ["shop.p.Run::limit", "shop.p.Run::seen"]);
    }

    #[test]
    fn an_untyped_property_takes_its_type_from_its_value() {
        let temp = TempWorkspace::new("kotlin-inferred");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/k/Text.kt",
            "package k\n\nfun line(s: String): String = s\n",
        );
        write(
            root,
            "src/main/kotlin/k/Holder.kt",
            r#"
package k

class Item(val id: Int)

class Holder {
    private val label = "a"
    private val template = "a${label}"
    private val count = 1
    private val big = 1L
    private val ratio = 1.5
    private val small = 1.5f
    private val flag = true
    private val letter = 'c'
    private val negative = -1
    private val item = Item(1)
    private val items = mutableListOf<Item>()
    private val names = listOf("a")
    private val index = mutableMapOf<String, Item>()
    private val table = HashMap<String, Item>()
    private val list = ArrayList<Item>()
    private val tags = mutableSetOf<String>()
    private val text = line("x")
    private val made = make()
    private val lazyText by lazy { line("x") }
    private val unknown = compute()
    private val missing = absent()

    fun make(): Item = Item(2)
    fun compute() = 1
}
"#,
        );
        let workspace = crate::treesitter::ir(root, &Configuration::default(), &[Language::Kotlin])
            .expect("ir builds");
        let problems = crate::ir::validate(&workspace);
        assert!(problems.is_empty(), "invalid IR: {problems:?}");
        let written = |ty: &crate::ir::Type| -> String {
            if ty.args.is_empty() {
                return ty.name.clone();
            }
            let args: Vec<String> = ty
                .args
                .iter()
                .map(|arg| {
                    if arg.args.is_empty() {
                        arg.name.clone()
                    } else {
                        format!("{}<..>", arg.name)
                    }
                })
                .collect();
            format!("{}<{}>", ty.name, args.join(", "))
        };
        let ty = |name: &str| {
            let name = format!("Holder::{name}");
            let def = workspace
                .defs
                .iter()
                .find(|def| def.name == name)
                .unwrap_or_else(|| panic!("no def `{name}`"));
            def.ty.as_ref().map(written)
        };
        for (name, expected) in [
            ("label", "String"),
            ("template", "String"),
            ("count", "Int"),
            ("big", "Long"),
            ("ratio", "Double"),
            ("small", "Float"),
            ("flag", "Boolean"),
            ("letter", "Char"),
            ("negative", "Int"),
            ("item", "Item"),
            ("items", "MutableList<Item>"),
            ("names", "List"),
            ("index", "MutableMap<String, Item>"),
            ("table", "HashMap<String, Item>"),
            ("list", "ArrayList<Item>"),
            ("tags", "MutableSet<String>"),
            ("text", "String"),
            ("made", "Item"),
        ] {
            assert_eq!(ty(name).as_deref(), Some(expected), "{name}");
        }
        for name in ["lazyText", "unknown", "missing"] {
            assert_eq!(ty(name), None, "{name} says nothing of its type");
        }
        let item_symbol = |name: &str| {
            let name = format!("Holder::{name}");
            let def = workspace.defs.iter().find(|def| def.name == name)?;
            def.ty.as_ref()?.symbol.clone()
        };
        assert!(
            item_symbol("item").is_some_and(|symbol| symbol.ends_with("Item")),
            "a constructor's type names the workspace type it makes"
        );
        assert_eq!(
            item_symbol("made"),
            None,
            "a type a call returns names nothing its file does not write"
        );
    }

    #[test]
    fn an_untyped_property_takes_no_type_its_call_may_not_return() {
        let temp = TempWorkspace::new("kotlin-uninferred");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/java/k/Text.java",
            "package k;\n\npublic class Text {\n    public static String line(String s) { return s; }\n}\n",
        );
        write(
            root,
            "src/main/kotlin/k/Lib.kt",
            r#"
package k

import kotlin.properties.ReadOnlyProperty

fun <T> first(xs: List<T>): T = xs[0]
fun <T> wrap(x: T): MutableList<T> = mutableListOf(x)
fun over(): String = ""
fun over(x: Int): MutableList<Int> = mutableListOf(x)
fun delegate(): ReadOnlyProperty<Any?, String> = ReadOnlyProperty { _, _ -> "" }
fun Button(): Int = 1
fun Widget(): Widget = Widget()
fun <T> Gadget(): T = TODO()

class Widget
class Box<T>(val v: T) {
    fun get(): T = v
    fun all(): MutableList<T> = mutableListOf(v)
}
"#,
        );
        write(
            root,
            "src/main/kotlin/k/Holder.kt",
            r#"
package k

class Holder {
    private val box = Box(1)
    private val generic = first(listOf("x"))
    private val genericList = wrap(1)
    private val member = box.get()
    private val memberList = box.all()
    private val overloaded = over()
    private val delegated by delegate()
    private val java = Text.line("x")
    private val chosen = if (box.v > 0) "a" else "b"
    private val lambda = { 1 }
    private val button = Button()
    private val widget = Widget()
    private val gadget = Gadget<String>()
}
"#,
        );
        let workspace = crate::treesitter::ir(
            root,
            &Configuration::default(),
            &[Language::Java, Language::Kotlin],
        )
        .expect("ir builds");
        let problems = crate::ir::validate(&workspace);
        assert!(problems.is_empty(), "invalid IR: {problems:?}");
        let ty = |name: &str| {
            let name = format!("Holder::{name}");
            let def = workspace
                .defs
                .iter()
                .find(|def| def.name == name)
                .unwrap_or_else(|| panic!("no def `{name}`"));
            def.ty
                .as_ref()
                .map(|ty| (ty.name.clone(), ty.symbol.clone()))
        };
        for name in [
            "generic",
            "genericList",
            "member",
            "memberList",
            "overloaded",
            "delegated",
            "java",
            "chosen",
            "lambda",
            "gadget",
        ] {
            assert_eq!(ty(name), None, "{name} may hold another type");
        }
        assert_eq!(
            ty("button"),
            Some(("Int".to_owned(), None)),
            "a capitalized function gives what it returns, not itself"
        );
        assert_eq!(
            ty("widget").map(|(name, _)| name).as_deref(),
            Some("Widget")
        );
    }

    #[test]
    fn an_untyped_property_is_read_by_its_value_in_field_leak() {
        let temp = TempWorkspace::new("kotlin-inferred-leak");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/p/q/Queue.kt",
            r#"
package p.q

fun line(s: String): String = s

class Item(val id: Int)

class Queue(private val limit: Int) {
    val label = line("q")
    private val items = mutableListOf<Item>()
    fun full(): Boolean = items.size >= limit
    fun items(): MutableList<Item> = items
}
"#,
        );
        write(
            root,
            "src/main/kotlin/p/app/App.kt",
            r#"
package p.app

import p.q.Item
import p.q.Queue

fun push(q: Queue, x: Item) {
    q.items().add(x)
}

fun shout(q: Queue): String = q.label.uppercase()
"#,
        );
        let program = build(root);
        let leaks: Vec<String> = crate::lint::check(&program, None)
            .into_iter()
            .filter(|d| d.lint == crate::lint::Lint::FieldLeak)
            .map(|d| d.key)
            .collect();
        assert!(
            leaks.iter().any(|key| key.ends_with("Queue::items")),
            "the list a getter hands out is written outside: {leaks:?}"
        );
        assert!(
            !leaks.iter().any(|key| key.ends_with("Queue::label")),
            "a method of a `String` only reads it: {leaks:?}"
        );
    }

    #[test]
    fn a_star_import_gives_the_clock_a_test_calls() {
        let temp = TempWorkspace::new("kotlin-star-clock");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/test/kotlin/p/a/WaitTest.kt",
            r#"
package p.a

import kotlinx.coroutines.*

class WaitTest {
    fun waits() {
        runBlocking { delay(100) }
    }
}
"#,
        );
        write(
            root,
            "src/test/kotlin/p/b/NowTest.kt",
            r#"
package p.b

import java.time.*
import java.util.*

class NowTest {
    fun waits() {
        Instant.now()
    }
}
"#,
        );
        write(
            root,
            "src/main/kotlin/p/c/Ticks.kt",
            "package p.c\n\nfun measureTimeMillis(block: () -> Unit): Long = 0\n",
        );
        write(
            root,
            "src/test/kotlin/p/c/TicksTest.kt",
            r#"
package p.c

import kotlin.system.*

class TicksTest {
    fun waits(block: () -> Unit) {
        measureTimeMillis { block() }
    }
}
"#,
        );
        write(
            root,
            "src/test/kotlin/p/d/VirtualTest.kt",
            r#"
package p.d

import kotlinx.coroutines.*
import kotlinx.coroutines.test.runTest

class VirtualTest {
    fun waits() = runTest { delay(100) }
}
"#,
        );
        let program = build(root);
        let calls: Vec<&str> = program.clock_uses.iter().map(|c| c.call).collect();
        assert_eq!(
            calls,
            ["kotlinx.coroutines.delay", "java.time.Instant.now"],
            "the workspace's `measureTimeMillis` wins over `kotlin.system.*`, \
             and `runTest` fakes the clock"
        );
    }

    #[test]
    fn a_name_no_star_import_of_its_package_gives_is_no_clock() {
        let temp = TempWorkspace::new("kotlin-star-other-clock");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/test/kotlin/p/a/InheritTest.kt",
            r#"
package p.a

import org.example.base.*

class InheritTest : BaseTest() {
    fun waits() {
        delay(100)
        measureTimeMillis { }
    }
}
"#,
        );
        write(
            root,
            "src/test/kotlin/p/b/LocalTest.kt",
            r#"
package p.b

import kotlinx.coroutines.*

class LocalTest {
    fun waits(delay: (Long) -> Unit) {
        delay(100)
    }
}
"#,
        );
        write(
            root,
            "src/test/kotlin/p/c/TwoStarTest.kt",
            r#"
package p.c

import kotlinx.coroutines.*
import org.other.timing.*

class TwoStarTest {
    fun waits() {
        delay("x")
    }
}
"#,
        );
        let program = build(root);
        assert!(
            program.clock_uses.is_empty(),
            "a `delay` of a base class, of a parameter or of either of two star \
             imports is not kotlinx.coroutines'"
        );
    }

    #[test]
    fn a_name_written_with_its_package_names_the_declaration() {
        let temp = TempWorkspace::new("kotlin-qualified");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/q/Queue.kt",
            r#"
package q

const val LIMIT = 8

fun twice(x: Int): Int = 2 * x

object Registry {
    fun size(): Int = 0
}

class Queue {
    fun run() {}
    class Inner
    companion object {
        fun create(): Queue = Queue()
    }
}
"#,
        );
        write(
            root,
            "src/main/kotlin/app/Main.kt",
            r#"
package app

class Main(val held: q.Queue) {
    fun run(inner: q.Queue.Inner): Int {
        q.Queue().run()
        q.Queue.create().run()
        val all: List<q.Queue> = emptyList()
        return q.twice(q.LIMIT) + q.Registry.size()
    }

    fun local(q: Holder): Int = q.Queue.LIMIT
}

class Box(val LIMIT: Int)

class Holder(val Queue: Box)
"#,
        );
        let program = build(root);
        let run = item(&program, "Main::run", ItemKind::Function);
        for (name, kind, count) in [
            ("Queue::run", ItemKind::Function, 2),
            ("Queue::create", ItemKind::Function, 1),
            ("twice", ItemKind::Function, 1),
            ("LIMIT", ItemKind::Constant, 1),
            ("Registry::size", ItemKind::Function, 1),
        ] {
            let target = item(&program, name, kind);
            assert_eq!(references(&program, run, target), count, "{name}");
        }
        let queue = item(&program, "Queue", ItemKind::Type);
        assert!(references(&program, run, queue) >= 2);
        let inner = item(&program, "Queue::Inner", ItemKind::Type);
        assert!(references(&program, run, inner) >= 1);
        let local = item(&program, "Main::local", ItemKind::Function);
        let box_limit = item(&program, "Box::LIMIT", ItemKind::Field);
        let package_limit = item(&program, "LIMIT", ItemKind::Constant);
        assert_eq!(
            references(&program, local, package_limit),
            0,
            "a parameter named like a package hides it"
        );
        assert_eq!(references(&program, local, box_limit), 1);
    }

    #[test]
    fn an_extension_a_file_imports_wins_over_its_package_own_of_that_name() {
        let temp = TempWorkspace::new("kotlin-imported-extension");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        for (path, text) in [
            (
                "p/Box.kt",
                "package p\n\nclass Box\n\nfun Box.size(): Int = 1\n",
            ),
            (
                "q/h/Size.kt",
                "package q.h\n\nimport p.Box\n\nfun Box.size(): Int = 2\n",
            ),
            (
                "p/Imports.kt",
                "package p\n\nimport q.h.size\n\nfun imported(box: Box): Int = box.size()\n",
            ),
            (
                "p/Own.kt",
                "package p\n\nfun own(box: Box): Int = box.size()\n",
            ),
        ] {
            write(root, &format!("src/main/kotlin/{path}"), text);
        }
        let program = build(root);
        let declared_in = |path: &str| {
            let at = program
                .items
                .iter()
                .position(|item| {
                    item.name == "size"
                        && item.kind == ItemKind::Function
                        && item.file.is_some_and(|file| {
                            program.files[file.index()].path == format!("src/main/kotlin/{path}")
                        })
                })
                .unwrap_or_else(|| panic!("no `size` in {path}"));
            ItemId::new(at)
        };
        let package_size = declared_in("p/Box.kt");
        let imported_size = declared_in("q/h/Size.kt");
        let imported = item(&program, "imported", ItemKind::Function);
        let own = item(&program, "own", ItemKind::Function);
        assert_eq!(
            (
                references(&program, imported, imported_size),
                references(&program, imported, package_size)
            ),
            (1, 0),
            "the file's import comes before its package"
        );
        assert_eq!(
            (
                references(&program, own, package_size),
                references(&program, own, imported_size)
            ),
            (1, 0),
            "another file of the package does not see the import"
        );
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
    fn extensions_of_two_library_types_of_one_name_are_no_overloads_of_each_other() {
        let temp = TempWorkspace::new("kotlin-extensions-not-overloads");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/kotlin/p/Ext.kt",
            r#"
package p

fun String.twice(): String = this + this
fun Int.twice(): Int = 2 * this
fun String.pad(): String = this
fun String.pad(width: Int): String = this

fun onText(text: String) = text.twice()
fun onNumber(number: Int) = number.twice()
fun padded(text: String) = text.pad(4)
"#,
        );
        let program = build(root);
        let all = |name: &str| -> Vec<ItemId> {
            program
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.name == name && item.kind == ItemKind::Function)
                .map(|(at, _)| ItemId::new(at))
                .collect()
        };
        let [twice_of_string, twice_of_int] = all("twice")[..] else {
            panic!("two `twice` extensions");
        };
        let [pad, pad_to] = all("pad")[..] else {
            panic!("two `pad` extensions");
        };
        let calls = |caller: &str, target: ItemId| {
            references(&program, item(&program, caller, ItemKind::Function), target)
        };
        assert_eq!(calls("onText", twice_of_string), 1);
        assert_eq!(calls("onText", twice_of_int), 0);
        assert_eq!(calls("onNumber", twice_of_int), 1);
        assert_eq!(calls("onNumber", twice_of_string), 0);
        // Two extensions of one type are overloads, told apart by count.
        assert_eq!(calls("padded", pad_to), 1);
        assert_eq!(calls("padded", pad), 0);
    }
}
