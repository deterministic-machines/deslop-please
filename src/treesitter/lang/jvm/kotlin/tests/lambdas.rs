//! What a Kotlin lambda's code names: the receiver and parameters its call
//! or its local's type gives it, and the receivers around it.

use super::{build, item, references, write};
use crate::analysis::{ItemId, ItemKind};
use crate::treesitter::lang::TempWorkspace;

#[test]
fn a_scope_function_or_a_function_type_gives_a_lambda_its_receiver_and_parameters() {
    let temp = TempWorkspace::new("kotlin-lambdas");
    let root = temp.path();
    write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
    write(
        root,
        "src/main/kotlin/q/Queue.kt",
        r#"
package q

class Item(val id: Int)

class Queue(private val limit: Int) {
    val items: MutableList<Item> = mutableListOf()
    fun full(): Boolean = items.size >= limit
}

class Holo {
    val stringMap: MutableMap<String, Int> = mutableMapOf()
}

fun build(f: (Holo) -> Unit) = f(Holo())

fun configure(name: String = "", f: Holo.() -> Unit) = Holo().f()
"#,
    );
    write(
        root,
        "src/main/kotlin/app/App.kt",
        r#"
package app

import q.Item
import q.Queue
import q.build
import q.configure

fun viaApply(q: Queue, x: Item) { q.apply { items.add(x) } }
fun viaRun(q: Queue, x: Item) { q.run { items.add(x) } }
fun viaWith(q: Queue, x: Item) { with(q) { items.add(x) } }
fun viaThis(q: Queue, x: Item) { q.apply { this.items.add(x) } }
fun viaLet(q: Queue, x: Item) { q.let { it.items.add(x) } }
fun viaAlso(q: Queue?, x: Item) { q?.also { it.items.add(x) } }
fun viaTakeIf(q: Queue, x: Item) { q.takeIf { it.items.add(x) } }
fun viaTakeUnless(q: Queue, x: Item) { q.takeUnless { it.items.add(x) } }
fun viaNamed(q: Queue, x: Item) { q.let { box -> box.items.add(x) } }
fun viaLocal(q: Queue, x: Item) { q.let { val held = it; held.items.add(x) } }
fun viaParameter() { build { it.stringMap.put("a", 1) } }
fun viaReceiver() { configure { stringMap.put("a", 1) } }
"#,
    );
    let program = build(root);
    let items = item(&program, "Queue::items", ItemKind::Field);
    for name in [
        "viaApply",
        "viaRun",
        "viaWith",
        "viaThis",
        "viaLet",
        "viaAlso",
        "viaTakeIf",
        "viaTakeUnless",
        "viaNamed",
        "viaLocal",
    ] {
        let function = item(&program, name, ItemKind::Function);
        assert_eq!(references(&program, function, items), 1, "{name}");
    }
    let string_map = item(&program, "Holo::stringMap", ItemKind::Field);
    for name in ["viaParameter", "viaReceiver"] {
        let function = item(&program, name, ItemKind::Function);
        assert_eq!(references(&program, function, string_map), 1, "{name}");
    }
    let leaks: Vec<String> = crate::lint::check(&program, None)
        .into_iter()
        .filter(|d| d.lint == crate::lint::Lint::FieldLeak)
        .map(|d| d.key)
        .collect();
    assert!(
        leaks.iter().any(|key| key.ends_with("Queue::items")),
        "{leaks:?}"
    );
}

#[test]
fn a_bare_name_in_a_lambda_with_a_receiver_is_the_receivers_before_the_classes() {
    let temp = TempWorkspace::new("kotlin-lambda-receivers");
    let root = temp.path();
    write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
    write(
        root,
        "src/main/kotlin/base/Base.kt",
        "package base\n\nopen class Base {\n    val items: MutableList<Int> = mutableListOf()\n}\n",
    );
    write(
        root,
        "src/main/kotlin/h/Holder.kt",
        r#"
package h

import base.Base

class Box {
    val items: MutableList<Int> = mutableListOf()
}

class Ring

class Host {
    private val tag: MutableList<Int> = mutableListOf()
    fun size(): Int = tag.size
}

class Other {
    fun Box.fill() { items.add(0) }
}

class Holder : Base() {
    val own: MutableList<Int> = mutableListOf()
    val box = Box()
    val tag: MutableList<Int> = mutableListOf()

    private fun Box.fill() { items.add(1) }

    fun filled() { Box().apply { fill() } }

    fun hidden(host: Host) { with(host) { tag.add(1) } }

    fun intoBox(y: Int) { Box().apply { items.add(y) } }

    fun intoUnknown(sb: StringBuilder) {
        with(sb) { items.add(1) }
        sb.apply { this.own.add(1) }
    }

    fun outward(y: Int) { Ring().apply { items.add(y); own.add(y); box.items.add(y) } }

    fun plain(y: Int) { listOf(y).forEach { items.add(it) } }

    fun labeled(y: Int) { Box().apply { this@Holder.items.add(y) } }

    fun shadowed(box: Box) { box.let { listOf(1).forEach { it.items.add(1) } } }

    fun stored(box: Box, y: Int) {
        val fill: Box.() -> Unit = { items.add(y) }
        box.fill()
    }

    fun relabeled(box: Box, ring: Ring) { ring.run { box.apply { this@run.items.add(1) } } }
}
"#,
    );
    let program = build(root);
    let base_items = item(&program, "Base::items", ItemKind::Field);
    let box_items = item(&program, "Box::items", ItemKind::Field);
    let own = item(&program, "Holder::own", ItemKind::Field);
    let function = |name: &str| item(&program, &format!("Holder::{name}"), ItemKind::Function);

    let into_box = function("intoBox");
    assert_eq!(references(&program, into_box, box_items), 1);
    assert_eq!(
        references(&program, into_box, base_items),
        0,
        "`items` is the box's, not the inherited one"
    );
    let into_unknown = function("intoUnknown");
    assert_eq!(
        references(&program, into_unknown, base_items),
        0,
        "a receiver of unknown type may have `items` of its own"
    );
    assert_eq!(
        references(&program, into_unknown, own),
        0,
        "`this` is the receiver of unknown type"
    );
    let outward = function("outward");
    assert_eq!(
        references(&program, outward, base_items),
        1,
        "a member the receiver lacks is the class's"
    );
    assert_eq!(references(&program, outward, own), 1);
    assert_eq!(
        references(&program, outward, box_items),
        1,
        "the class's `box` is a `Box`"
    );
    assert_eq!(references(&program, function("plain"), base_items), 1);
    let labeled = function("labeled");
    assert_eq!(references(&program, labeled, base_items), 1);
    assert_eq!(references(&program, labeled, box_items), 0);
    assert_eq!(
        references(&program, function("shadowed"), box_items),
        0,
        "the inner `it` is no box"
    );
    let stored = function("stored");
    assert_eq!(
        references(&program, stored, box_items),
        1,
        "the local's type gives the lambda its receiver"
    );
    assert_eq!(references(&program, stored, base_items), 0);
    assert_eq!(
        references(&program, function("relabeled"), box_items),
        0,
        "`this@run` is the ring, not the innermost receiver"
    );
    let fills = |owner: &str| item(&program, &format!("{owner}::fill"), ItemKind::Function);
    let filled = function("filled");
    assert_eq!(references(&program, filled, fills("Holder")), 1);
    assert_eq!(
        references(&program, filled, fills("Other")),
        0,
        "an extension declared in another class is out of scope"
    );
    let hidden = function("hidden");
    let host_tag = item(&program, "Host::tag", ItemKind::Field);
    let holder_tag = item(&program, "Holder::tag", ItemKind::Field);
    assert_eq!(
        references(&program, hidden, host_tag),
        0,
        "the host's `tag` is private to it"
    );
    assert_eq!(references(&program, hidden, holder_tag), 0);
}

#[test]
fn a_lambda_with_a_receiver_calls_extensions_overloads_and_packages_as_code_around_it() {
    let temp = TempWorkspace::new("kotlin-lambda-receiver-rules");
    let root = temp.path();
    write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
    write(
        root,
        "src/main/kotlin/q/Queue.kt",
        r#"
package q

class Queue {
    fun run() {}
    companion object {
        fun create(): Queue = Queue()
    }
}
"#,
    );
    write(
        root,
        "src/main/kotlin/p/a/Use.kt",
        r#"
package p.a

import org.bukkit.entity.Player

class Hero : Player()
class Counter {
    fun add(x: Int) {}
    fun add(x: Int, y: Int) {}
}

fun Player.tell() {}
fun String.tell() {}

fun Player.greet() {
    this.tell()
    StringBuilder().apply { this.tell() }
}

class Holder(val q: StringBuilder) {
    fun onHero(hero: Hero) { hero.apply { tell() } }
    fun counted(counter: Counter) { counter.apply { add(1) } }
    fun packaged(hero: Hero) {
        hero.run {
            val made = q.Queue.create()
            made.run()
        }
    }
}
"#,
    );
    let program = build(root);
    let functions = |name: &str| -> Vec<ItemId> {
        program
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.name == name && item.kind == ItemKind::Function)
            .map(|(at, _)| ItemId::new(at))
            .collect()
    };
    let calls = |caller: &str, target: ItemId| {
        references(&program, item(&program, caller, ItemKind::Function), target)
    };

    // A lambda's receiver takes an extension of a library type only
    // when its type extends that type, as a value outside a lambda does.
    let [tell_of_player, tell_of_string] = functions("tell")[..] else {
        panic!("two `tell` extensions");
    };
    assert_eq!(calls("Holder::onHero", tell_of_player), 1);
    assert_eq!(calls("Holder::onHero", tell_of_string), 0);

    // In a lambda with a receiver, `this` is that receiver, not the
    // `Player` the extension around it extends: of a type not known, it
    // may take either `tell`, so it takes none.
    assert_eq!(calls("greet", tell_of_player), 1);
    assert_eq!(calls("greet", tell_of_string), 0);

    // A call in a lambda names the overload that takes as many arguments.
    let [add_one, add_two] = functions("Counter::add")[..] else {
        panic!("two `Counter::add` overloads");
    };
    assert_eq!(calls("Holder::counted", add_one), 1);
    assert_eq!(calls("Holder::counted", add_two), 0);

    // A member of the class around a lambda hides the package of its
    // name there too: `q.Queue` is the property `q`, not package `q`.
    let queue_run = item(&program, "Queue::run", ItemKind::Function);
    let create = item(&program, "Queue::create", ItemKind::Function);
    assert_eq!(calls("Holder::packaged", queue_run), 0);
    assert_eq!(calls("Holder::packaged", create), 0);
}
