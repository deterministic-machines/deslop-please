//! Java's lowering, and its tests through [`super::JvmFrontend`], which
//! reads Java as it reads Kotlin.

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
            &JvmFrontend::new(Language::Java),
            &Configuration::default(),
        )
    }

    fn item(program: &Program, name: &str, kind: ItemKind) -> ItemId {
        program
            .items
            .iter()
            .position(|item| item.name == name && item.kind == kind)
            .map(ItemId::new)
            .unwrap_or_else(|| panic!("no {kind:?} item `{name}`: {:#?}", names(program)))
    }

    fn names(program: &Program) -> Vec<String> {
        program
            .items
            .iter()
            .map(|item| format!("{:?} {}", item.kind, item.name))
            .collect()
    }

    fn references(program: &Program, holder: ItemId, target: ItemId) -> usize {
        program
            .references
            .iter()
            .filter(|reference| reference.holder == Some(holder) && reference.item == target)
            .count()
    }

    /// A `queue` package with a class that hands out its list, and an `app`
    /// package that forwards to it.
    fn shop() -> TempWorkspace {
        let temp = TempWorkspace::new("java-shop");
        let root = temp.path();
        write(
            root,
            "pom.xml",
            "<project><artifactId>shop</artifactId></project>\n",
        );
        write(
            root,
            "src/main/java/com/example/queue/Queue.java",
            r#"
package com.example.queue;

import java.util.ArrayList;
import java.util.List;

public class Queue implements Sized {
    public static final int LIMIT = 8;
    private final List<Item> items = new ArrayList<>();
    private int head;

    public Queue() {
        this.head = 0;
    }

    public void push(Item item) {
        if (items.size() < LIMIT) {
            items.add(item);
        }
    }

    public List<Item> drain() {
        return items;
    }

    @Override
    public int size() {
        return items.size();
    }

    public static Queue empty() {
        return new Queue();
    }

    public static class Item {
        public int id;
    }
}
"#,
        );
        write(
            root,
            "src/main/java/com/example/queue/Sized.java",
            r#"
package com.example.queue;

public interface Sized {
    int size();
}
"#,
        );
        write(
            root,
            "src/main/java/com/example/app/Scheduler.java",
            r#"
package com.example.app;

import com.example.queue.Queue;

public class Scheduler {
    private final Queue queue = Queue.empty();

    public void push(Queue.Item item) {
        queue.push(item);
    }

    public java.util.List<Queue.Item> drain() {
        return queue.drain();
    }

    public void run() {
        Queue local = new Queue();
        local.push(new Queue.Item());
        for (Queue.Item item : local.drain()) {
            push(item);
        }
        Runnable task = () -> push(null);
        task.run();
    }
}
"#,
        );
        write(
            root,
            "src/test/java/com/example/queue/QueueTest.java",
            r#"
package com.example.queue;

class QueueTest {
    void pushes() throws Exception {
        Thread.sleep(10);
        new Queue().push(new Queue.Item());
    }
}
"#,
        );
        temp
    }

    #[test]
    fn a_java_build_resolves_into_a_model() {
        let temp = shop();
        let program = build(temp.path());

        let module_of = |path: &str| {
            program
                .files
                .iter()
                .find(|file| file.path == path)
                .unwrap_or_else(|| panic!("no file `{path}`"))
                .module
        };
        let queue_file = "src/main/java/com/example/queue/Queue.java";
        assert_eq!(
            program.tree.display(module_of(queue_file)),
            "shop.com.example.queue"
        );
        assert_eq!(
            module_of(queue_file),
            module_of("src/test/java/com/example/queue/QueueTest.java"),
            "a test shares the package it declares"
        );

        let queue = item(&program, "Queue", ItemKind::Type);
        let push = item(&program, "Queue::push", ItemKind::Function);
        let drain = item(&program, "Queue::drain", ItemKind::Function);
        item(&program, "Queue::<init>", ItemKind::Function);
        let size = item(&program, "Queue::size", ItemKind::Function);
        let empty = item(&program, "Queue::empty", ItemKind::Function);
        let items = item(&program, "Queue::items", ItemKind::Field);
        let limit = item(&program, "Queue::LIMIT", ItemKind::Constant);
        let inner = item(&program, "Queue::Item", ItemKind::Type);
        assert_eq!(program.items[push.index()].parent, Some(queue));
        assert_eq!(program.items[inner.index()].parent, Some(queue));
        assert!(program.items[push.index()].takes_self);
        assert!(
            !program.items[empty.index()].takes_self,
            "a static method takes no `this`"
        );

        // `items` and `LIMIT` written alone are the class's.
        assert_eq!(references(&program, push, items), 2);
        assert_eq!(references(&program, push, limit), 1);
        // Its return type and `new Queue()` name the class.
        assert_eq!(references(&program, empty, queue), 2);

        // The getter hands out its list.
        match program.wrappers.get(&drain) {
            Some(Wrapper::Accessor { lent, .. }) => assert_eq!(lent, &[items]),
            other => panic!("`Queue::drain` is no accessor: {other:?}"),
        }
        // An override satisfies its interface and wraps nothing.
        assert!(!program.wrappers.contains_key(&size));

        // The scheduler forwards through its field of the imported class.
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
        assert!(references(&program, run, queue) >= 1);
        assert_eq!(
            references(&program, run, push),
            1,
            "a local's type gives its method"
        );
        assert_eq!(references(&program, run, drain), 1);
        assert_eq!(
            references(&program, run, scheduler_push),
            2,
            "a method written alone is `this`'s"
        );
        assert!(references(&program, run, inner) >= 1);

        // A test reads the clock.
        assert_eq!(program.clock_uses.len(), 1, "{:?}", program.clock_uses);
        let test = program
            .files
            .iter()
            .find(|file| file.path.ends_with("QueueTest.java"))
            .expect("the test is discovered");
        assert!(test.test);
    }

    #[test]
    fn locals_of_loops_patterns_handlers_and_lambdas_have_their_types() {
        let temp = TempWorkspace::new("java-locals");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/j/B.java",
            r#"
package j;

import java.util.List;

public class B {
    public void v() {}

    static class Inner {
        static int CONST = 1;
    }

    int use(List<B> bs, Object o) {
        for (B x : bs) {
            x.v();
        }
        if (o instanceof B bb) {
            bb.v();
        }
        try {
            v();
        } catch (IllegalStateException e) {
            e.getMessage();
        }
        bs.forEach((B y) -> y.v());
        return Inner.CONST;
    }
}
"#,
        );
        let program = build(root);
        let used = item(&program, "B::use", ItemKind::Function);
        let v = item(&program, "B::v", ItemKind::Function);
        let constant = item(&program, "B::Inner::CONST", ItemKind::Field);
        assert_eq!(references(&program, used, v), 4);
        assert_eq!(
            references(&program, used, constant),
            1,
            "`Inner` is `B.Inner`"
        );
    }

    #[test]
    fn a_member_is_found_on_the_type_that_declares_it() {
        let temp = TempWorkspace::new("java-inherited");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/j/Base.java",
            "package j;\n\npublic class Base {\n    int size;\n    void grow() {}\n}\n",
        );
        write(
            root,
            "src/main/java/j/Queue.java",
            "package j;\n\npublic class Queue extends Base implements Comparable<Queue> {\n    void fill() { grow(); }\n}\n",
        );
        write(
            root,
            "src/main/java/j/Box.java",
            "package j;\n\npublic class Box<T extends Base> {}\n",
        );
        write(
            root,
            "src/main/java/j/User.java",
            r#"
package j;

class User {
    int use(Queue queue, Box<Base> box) {
        queue.grow();
        box.grow();
        return queue.size;
    }
}
"#,
        );
        let program = build(root);
        let used = item(&program, "User::use", ItemKind::Function);
        let size = item(&program, "Base::size", ItemKind::Field);
        let grow = item(&program, "Base::grow", ItemKind::Function);
        assert_eq!(references(&program, used, size), 1);
        assert_eq!(
            references(&program, used, grow),
            1,
            "a bound of a type parameter is no supertype, and `Box` holds nothing"
        );
        let fill = item(&program, "Queue::fill", ItemKind::Function);
        assert_eq!(
            references(&program, fill, grow),
            1,
            "`grow()` is `this.grow()`"
        );
    }

    #[test]
    fn a_call_names_the_overload_that_takes_as_many_arguments() {
        let temp = TempWorkspace::new("java-overloads");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/p/a/Key.java",
            r#"
package p.a;

public class Key {
    public static Key of(int x) { return of(x, 0); }
    public static Key of(int x, int z) { return new Key(); }
    public static Key of(String s) { return new Key(); }
    public static Key of(int x, int z, int y, int... more) { return new Key(); }
    public int near() { return 0; }
    public int near(int dx) { return dx; }
}
"#,
        );
        write(
            root,
            "src/main/java/p/b/User.java",
            r#"
package p.b;

import java.util.function.Function;
import p.a.Key;

class User {
    int use(Key key) {
        Key.of(1, 2);
        Key.of("s");
        Key.of(1, 2, 3);
        Key.of(1, 2, 3, 4, 5);
        key.near(1);
        Function<Integer, Key> make = Key::of;
        return key.near();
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
        let of = overloads("Key::of");
        let near = overloads("Key::near");
        let named = |holder: ItemId| -> Vec<(u32, ItemId)> {
            program
                .references
                .iter()
                .filter(|reference| {
                    reference.holder == Some(holder)
                        && (of.contains(&reference.item) || near.contains(&reference.item))
                })
                .map(|reference| (reference.line, reference.item))
                .collect()
        };
        let used = item(&program, "User::use", ItemKind::Function);
        assert_eq!(
            named(used),
            [
                (9, of[1]),
                (11, of[3]),
                (12, of[3]),
                (13, near[1]),
                (15, near[0]),
            ],
            "`of(\"s\")` could be `of(int)` or `of(String)` by count, and \
             `Key::of` any of them, so they name none"
        );
        let key = item(&program, "Key", ItemKind::Type);
        let lines: Vec<u32> = program
            .references
            .iter()
            .filter(|reference| reference.holder == Some(used) && reference.item == key)
            .map(|reference| reference.line)
            .collect();
        assert!(
            lines.contains(&10) && lines.contains(&14),
            "a call that names no overload still uses `Key`: {lines:?}"
        );
        assert_eq!(named(of[0]), [(5, of[1])], "`of(x, 0)` is `Key.of(x, 0)`");
    }

    #[test]
    fn a_static_import_names_the_member_of_the_class() {
        let temp = TempWorkspace::new("java-static-import");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/q/Queue.java",
            "package q;\n\npublic class Queue {\n    public static final int LIMIT = 8;\n    public static int twice(int x) { return 2 * x; }\n    public static class Inner { public static int SIZE = 1; }\n}\n",
        );
        write(
            root,
            "src/main/java/app/Main.java",
            r#"
package app;

import static q.Queue.LIMIT;
import static q.Queue.*;
import q.Queue.Inner;

class Main {
    int run() {
        return twice(LIMIT) + Inner.SIZE;
    }
}
"#,
        );
        let program = build(root);
        let run = item(&program, "Main::run", ItemKind::Function);
        for (name, kind) in [
            ("Queue::LIMIT", ItemKind::Constant),
            ("Queue::twice", ItemKind::Function),
            ("Queue::Inner::SIZE", ItemKind::Field),
        ] {
            let target = item(&program, name, kind);
            assert_eq!(references(&program, run, target), 1, "{name}");
        }
    }

    #[test]
    fn a_simple_name_is_read_through_the_imports_of_its_own_file() {
        let temp = TempWorkspace::new("java-file-imports");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        for (path, text) in [
            (
                "p/h/Config.java",
                "package p.h;\npublic class Config { public static int v() { return 1; } }\n",
            ),
            (
                "p/i/Config.java",
                "package p.i;\npublic class Config { public static int v() { return 2; } }\n",
            ),
            (
                "p/k/Profile.java",
                "package p.k;\npublic class Profile { public void go() {} }\n",
            ),
            (
                "p/g/Profile.java",
                "package p.g;\nclass Profile { void go() {} }\n",
            ),
            (
                "p/g/H.java",
                "package p.g;\nimport p.h.Config;\nclass H { int f() { return Config.v(); } }\n",
            ),
            (
                "p/g/I.java",
                "package p.g;\nimport p.i.Config;\nclass I { int f() { return Config.v(); } }\n",
            ),
            (
                "p/g/Single.java",
                "package p.g;\nimport p.k.Profile;\nclass Single { void f() { new Profile().go(); } }\n",
            ),
            (
                "p/g/OnDemand.java",
                "package p.g;\nimport p.k.*;\nclass OnDemand { void f() { new Profile().go(); } }\n",
            ),
            (
                "p/g/Library.java",
                "package p.g;\nimport com.lib.Profile;\nimport p.k.*;\nclass Library { void f() { new Profile().go(); } }\n",
            ),
            (
                "p/g/Plain.java",
                "package p.g;\nclass Plain { void f() { new Profile().go(); } }\n",
            ),
            (
                "p/k/Holder.java",
                "package p.k;\npublic class Holder { public static class Profile { public void go() {} } }\n",
            ),
            (
                "p/g/Nested.java",
                "package p.g;\nimport p.k.Holder.Profile;\nclass Nested { void f() { new Profile().go(); } }\n",
            ),
        ] {
            write(root, &format!("src/main/java/{path}"), text);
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
                            program.files[file.index()].path == format!("src/main/java/{path}")
                        })
                })
                .unwrap_or_else(|| panic!("no {kind:?} `{name}` in {path}"));
            ItemId::new(at)
        };
        let h_v = declared_in("p/h/Config.java", "Config::v", ItemKind::Function);
        let i_v = declared_in("p/i/Config.java", "Config::v", ItemKind::Function);
        let k_go = declared_in("p/k/Profile.java", "Profile::go", ItemKind::Function);
        let g_go = declared_in("p/g/Profile.java", "Profile::go", ItemKind::Function);
        let nested_go = declared_in("p/k/Holder.java", "Holder::Profile::go", ItemKind::Function);
        let nested = item(&program, "Nested::f", ItemKind::Function);
        assert_eq!(
            (
                references(&program, nested, nested_go),
                references(&program, nested, g_go)
            ),
            (1, 0),
            "an imported nested class shadows the package's class of its name"
        );
        let h = item(&program, "H::f", ItemKind::Function);
        let i = item(&program, "I::f", ItemKind::Function);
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
            ("Single::f", 1, 0),
            ("OnDemand::f", 0, 1),
            ("Plain::f", 0, 1),
            ("Library::f", 0, 0),
        ] {
            let holder_id = item(&program, holder, ItemKind::Function);
            assert_eq!(
                (
                    references(&program, holder_id, k_go),
                    references(&program, holder_id, g_go)
                ),
                (remote, local),
                "a single-type import shadows the package's class, found in the workspace or not, and that class shadows an on-demand import: {holder}"
            );
        }
    }

    #[test]
    fn records_and_lombok_have_the_accessors_no_code_writes() {
        let temp = TempWorkspace::new("java-accessors");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/j/Bag.java",
            r#"
package j;

import java.util.ArrayList;
import java.util.List;
import lombok.Data;

@Data
public class Bag {
    private final List<String> items = new ArrayList<>();
    private int size;
    private boolean empty;
    private static int made;
}
"#,
        );
        write(
            root,
            "src/main/java/j/Point.java",
            "package j;\n\npublic record Point(int x, int y) {\n    public int y() { return y; }\n}\n",
        );
        write(
            root,
            "src/main/java/j/User.java",
            r#"
package j;

class User {
    int use(Bag bag, Point point) {
        bag.getItems().add("a");
        bag.setSize(1);
        return bag.isEmpty() ? point.x() : point.y();
    }
}
"#,
        );
        let program = build(root);
        let used = item(&program, "User::use", ItemKind::Function);
        for name in [
            "Bag::getItems",
            "Bag::setSize",
            "Bag::isEmpty",
            "Point::x",
            "Point::y",
        ] {
            let method = item(&program, name, ItemKind::Function);
            assert_eq!(references(&program, used, method), 1, "{name}");
        }
        let generated = |name: &str| {
            program
                .items
                .iter()
                .filter(|item| item.name == name && item.kind == ItemKind::Function)
                .count()
        };
        assert_eq!(generated("Bag::setItems"), 0, "a final field has no setter");
        assert_eq!(generated("Bag::getMade"), 0, "a static field has no getter");
        assert_eq!(
            generated("Point::y"),
            1,
            "a record's own accessor is its own"
        );
        let get_items = item(&program, "Bag::getItems", ItemKind::Function);
        assert!(matches!(
            program.wrappers.get(&get_items),
            Some(Wrapper::Accessor { .. })
        ));
    }

    #[test]
    fn an_enum_constant_a_field_holds_is_read_not_leaked() {
        let temp = TempWorkspace::new("java-enum-field");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/q/Kind.java",
            r#"
package q;

public enum Kind {
    A, B;

    private Kind next;
    private int uses;

    static {
        A.next = B;
        B.next = A;
    }

    public Kind getNext() { return next; }
    public void use() { uses++; }
}
"#,
        );
        write(
            root,
            "src/main/java/q/Ev.java",
            r#"
package q;

public class Ev {
    private Kind kind = Kind.A;
    private Kind last = Kind.B;
    Kind state = Kind.A;
    private int hits;

    public Kind getKind() { return kind; }
    public void setLast(Kind last) { this.last = last; }
    public void hit() { hits++; if (kind == Kind.B) hits--; }
}
"#,
        );
        write(
            root,
            "src/main/java/q/Peek.java",
            "package q;\n\nclass Peek {\n    int peek(Ev e) { return e.state.ordinal(); }\n}\n",
        );
        write(
            root,
            "src/main/java/app/App.java",
            r#"
package app;

import q.Ev;
import q.Kind;

class App {
    boolean use(Ev e) {
        switch (e.getKind()) {
            case A: return true;
            default: break;
        }
        return e.getKind() == Kind.A
            || e.getKind().ordinal() == 0
            || e.getKind().name().isEmpty()
            || e.getKind().getNext() == Kind.B;
    }

    void change(Ev e) {
        e.setLast(Kind.A);
    }

    // The constant's own state changes, which is the enum's, not Ev's.
    void count(Ev e) {
        e.getKind().use();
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
            "only writing an enum field leaks it"
        );
    }

    #[test]
    fn inherited_field_leaks_chaining_static_methods_method_refs_and_clocks() {
        let temp = TempWorkspace::new("java-regressions");
        let root = temp.path();
        write(
            root,
            "pom.xml",
            "<project><artifactId>shop</artifactId></project>\n",
        );
        write(
            root,
            "src/main/java/q/Queue.java",
            r#"
package q;

public class Queue {
    public void push(int x) {}
    public static <T> void bar(T x) {}
}
"#,
        );
        write(
            root,
            "src/main/java/q/Util.java",
            r#"
package q;

public class Util {
    public static int ping() { return 1; }
}
"#,
        );
        write(
            root,
            "src/main/java/q/Base.java",
            r#"
package q;

import java.util.ArrayList;
import java.util.List;

public class Base {
    private int secret;
    protected final List<String> items = new ArrayList<>();
    protected Queue queue;

    public Queue getQueue() { return queue; }
    public int ping() { return secret; }
    public void work() { secret += 1; }
}
"#,
        );
        write(
            root,
            "src/main/java/app/Sub.java",
            r#"
package app;

import static q.Util.ping;
import q.Base;
import q.Queue;
import java.util.function.Consumer;

public class Sub extends Base {
    public void leak() {
        items.add("x");
    }

    public void chain() {
        queue.push(1);
        getQueue().push(2);
        Consumer<String> ref = Queue::<String>bar;
        ref.accept("a");
    }

    public static int staticCallsImported() {
        return ping();
    }

    class Inner extends Base {
        Inner(Sub outer) {
            outer.super();
        }
    }
}
"#,
        );
        write(
            root,
            "src/main/java/app/Outer.java",
            r#"
package app;

import java.util.ArrayList;
import java.util.List;

public class Outer {
    private final List<String> outerItems = new ArrayList<>();
    public void work() { outerItems.add("a"); }

    public static class PlainNested {
        private int unused;
        public final List<String> data = new ArrayList<>();
    }

    public static class GuardedNested {
        private int kept;
        public final List<String> leaked = new ArrayList<>();
        public void bump() { kept += 1; }
    }
}
"#,
        );
        write(
            root,
            "src/main/java/app/Caller.java",
            r#"
package app;

public class Caller {
    void touch(Outer.PlainNested plain, Outer.GuardedNested guarded) {
        plain.data.add("a");
        guarded.leaked.add("b");
    }
}
"#,
        );
        write(
            root,
            "src/test/java/app/ClockTest.java",
            r#"
package app;

import java.time.Clock;
import java.time.Instant;
import java.time.LocalDate;
import java.time.ZoneOffset;

class ClockTest {
    void injectedClockIsAllowed(Clock fixedClock) {
        Instant.now(fixedClock);
        LocalDate.now(fixedClock);
        Instant.now(Clock.fixed(Instant.EPOCH, ZoneOffset.UTC));
    }

    void realClockIsReported() {
        Instant.now();
        LocalDate.now(ZoneOffset.UTC);
        Clock.systemUTC();
    }
}
"#,
        );

        let workspace = crate::treesitter::ir(root, &Configuration::default(), &[Language::Java])
            .expect("ir builds");
        let problems = crate::ir::validate(&workspace);
        assert!(problems.is_empty(), "invalid IR: {problems:?}");

        let program = crate::analysis::analyze(&workspace);
        let leaks: Vec<_> = crate::lint::check(&program, None)
            .into_iter()
            .filter(|d| d.lint == crate::lint::Lint::FieldLeak)
            .collect();
        let leak_messages: Vec<&str> = leaks.iter().map(|d| d.message.as_str()).collect();

        // Inherited bare `items.add("x")` in `Sub` leaks `Base::items`.
        assert!(
            leaks.iter().any(|d| d.key.ends_with("Base::items")),
            "expected inherited field leak for Base::items, got: {leak_messages:?}"
        );
        // `PlainNested` has no methods working on its own fields -> no false leak.
        assert!(
            !leaks.iter().any(|d| d.key.contains("PlainNested")),
            "unexpected leak on PlainNested without methods: {leak_messages:?}"
        );
        // `GuardedNested` reports `Outer::GuardedNested`, not `Outer`.
        let guarded = leaks
            .iter()
            .find(|d| d.key.ends_with("Outer::GuardedNested::leaked"))
            .unwrap_or_else(|| panic!("expected GuardedNested leak, got: {leak_messages:?}"));
        assert!(
            guarded.message.contains("outside `Outer::GuardedNested`"),
            "wrong owner name in message: {}",
            guarded.message
        );

        // Inherited field and method chaining + generic method reference.
        let chain = item(&program, "Sub::chain", ItemKind::Function);
        let push = item(&program, "Queue::push", ItemKind::Function);
        let bar = item(&program, "Queue::bar", ItemKind::Function);
        assert_eq!(references(&program, chain, push), 2);
        assert_eq!(references(&program, chain, bar), 1);

        // Static method does not get hijacked by inherited instance method `Base::ping`.
        let static_fn = item(&program, "Sub::staticCallsImported", ItemKind::Function);
        let util_ping = item(&program, "Util::ping", ItemKind::Function);
        let base_ping = item(&program, "Base::ping", ItemKind::Function);
        assert_eq!(references(&program, static_fn, util_ping), 1);
        assert_eq!(references(&program, static_fn, base_ping), 0);

        // Clock checks: injected `Clock` calls are clean; real clock calls are reported.
        let clock_calls: Vec<&str> = program.clock_uses.iter().map(|c| c.call).collect();
        assert_eq!(
            clock_calls,
            [
                "java.time.Instant.now",
                "java.time.LocalDate.now",
                "java.time.Clock.systemUTC",
            ],
            "unexpected clock uses: {:?}",
            program.clock_uses
        );
    }

    #[test]
    fn a_constructor_is_no_method_that_makes_a_class_guard_its_fields() {
        let temp = TempWorkspace::new("java-constructor-guard");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/q/Event.java",
            r#"
package q;

import java.util.ArrayList;
import java.util.List;

public class Event {
    private final List<String> tags;
    private final String name;
    private int unused;

    public Event(String name) {
        this.name = name.toLowerCase();
        this.tags = new ArrayList<>();
    }

    public List<String> getTags() { return tags; }
    public String getName() { return name; }
}
"#,
        );
        write(
            root,
            "src/main/java/q/Batch.java",
            r#"
package q;

import java.util.ArrayList;
import java.util.List;

public class Batch {
    private final List<String> tags;
    private int limit;

    public Batch(int limit) {
        this.limit = limit;
        this.tags = new ArrayList<>();
    }

    public List<String> getTags() { return tags; }
    public boolean full() { return tags.size() >= limit; }
}
"#,
        );
        write(
            root,
            "src/main/java/app/Caller.java",
            r#"
package app;

import q.Batch;
import q.Event;

public class Caller {
    void touch(Event event, Batch batch) {
        event.getTags().add("a");
        batch.getTags().add("b");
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
        // A constructor and getters are no method that works on the fields.
        assert!(
            !leaks.iter().any(|key| key.contains("Event")),
            "a class with only a constructor and getters guards nothing: {leaks:?}"
        );
        // A method of its own that uses them is.
        assert!(
            leaks.iter().any(|key| key.ends_with("Batch::tags")),
            "a class with a working method guards its fields: {leaks:?}"
        );
    }

    #[test]
    fn a_type_uses_what_it_extends_and_implements_and_a_method_what_it_throws() {
        let temp = TempWorkspace::new("java-supertypes");
        let root = temp.path();
        write(root, "settings.gradle.kts", "rootProject.name = \"x\"\n");
        write(
            root,
            "src/main/java/com/example/a/Base.java",
            "package com.example.a;\npublic class Base {}\n",
        );
        write(
            root,
            "src/main/java/com/example/a/Api.java",
            "package com.example.a;\npublic interface Api { void call(); }\n",
        );
        write(
            root,
            "src/main/java/com/example/a/Fault.java",
            "package com.example.a;\npublic class Fault extends Exception {}\n",
        );
        write(
            root,
            "src/main/java/com/example/a/Box.java",
            "package com.example.a;\npublic class Box<T> {}\n",
        );
        write(
            root,
            "src/main/java/com/example/b/Sub.java",
            r#"
package com.example.b;

import com.example.a.Api;
import com.example.a.Base;
import com.example.a.Box;
import com.example.a.Fault;

public class Sub extends Base implements Api {
    public void call() {}

    void check() throws Fault {}

    Object anonymous() {
        return new Api() {
            public void call() {}
        };
    }
}

interface Wide extends Api {}

class Boxed extends Box<Fault> {}
"#,
        );
        let program = build(root);
        let sub = item(&program, "Sub", ItemKind::Type);
        let wide = item(&program, "Wide", ItemKind::Type);
        let base = item(&program, "Base", ItemKind::Type);
        let api = item(&program, "Api", ItemKind::Type);
        let fault = item(&program, "Fault", ItemKind::Type);
        let check = item(&program, "Sub::check", ItemKind::Function);
        let anonymous = item(&program, "Sub::anonymous", ItemKind::Function);
        assert_eq!(references(&program, sub, base), 1, "`extends Base`");
        assert_eq!(references(&program, sub, api), 1, "`implements Api`");
        assert_eq!(references(&program, wide, api), 1, "`extends Api`");
        assert_eq!(references(&program, check, fault), 1, "`throws Fault`");
        assert_eq!(references(&program, anonymous, api), 1, "`new Api() {{}}`");
        let boxed = item(&program, "Boxed", ItemKind::Type);
        let boxes = item(&program, "Box", ItemKind::Type);
        assert_eq!(
            references(&program, boxed, boxes),
            1,
            "`extends Box<Fault>`"
        );
        assert_eq!(references(&program, boxed, fault), 1, "`<Fault>`");
    }

    #[test]
    fn a_method_called_on_an_immutable_value_only_reads_it() {
        let temp = TempWorkspace::new("java-immutable-values");
        let root = temp.path();
        write(
            root,
            "pom.xml",
            "<project><artifactId>shop</artifactId></project>\n",
        );
        write(
            root,
            "src/main/java/p/Run.java",
            r#"
package p;

import java.time.Duration;
import java.time.Instant;
import java.time.ZonedDateTime;
import java.util.Date;

public class Run {
    private int hits;
    public final Instant from = Instant.EPOCH;
    public final Duration timeout = Duration.ZERO;
    public final ZonedDateTime at = ZonedDateTime.now();
    public final Path route = new Path();
    public Duration limit = Duration.ZERO;
    public final Date seen = new Date();

    public void hit() { hits++; }
    public Instant getFrom() { return from; }
}
"#,
        );
        write(
            root,
            "src/main/java/q/Report.java",
            r#"
package q;

import java.time.Duration;
import p.Run;

public class Report {
    long since(Run run) { return run.getFrom().toEpochMilli() + run.from.toEpochMilli(); }
    Duration longer(Run run) { return run.timeout.plus(Duration.ofSeconds(1)); }
    int year(Run run) { return run.at.getYear(); }
    void walk(Run run) { run.route.extend("a"); }
    void reset(Run run) { run.limit = Duration.ZERO; }
    void touch(Run run) { run.seen.setTime(0L); }
}
"#,
        );
        // The workspace's own `Path` is not `java.nio.file.Path`: its
        // methods can change it.
        write(
            root,
            "src/main/java/p/Path.java",
            r#"
package p;

import java.util.ArrayList;
import java.util.List;

public class Path {
    private final List<String> steps = new ArrayList<>();
    public void extend(String step) { steps.add(step); }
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
        // Writing a field and calling a method on a mutable `Date` or on the
        // workspace's own `Path` stay leaks.
        assert_eq!(
            leaks,
            ["shop.p.Run::limit", "shop.p.Run::route", "shop.p.Run::seen"]
        );
    }

    #[test]
    fn a_zone_held_in_a_name_reads_the_real_clock_and_a_clock_is_injected() {
        let temp = TempWorkspace::new("java-clock-zone");
        let root = temp.path();
        write(
            root,
            "src/main/java/com/example/time/Zones.java",
            r#"
package com.example.time;

import java.time.Clock;
import java.time.Instant;
import java.time.ZoneId;
import java.time.ZoneOffset;

public final class Zones {
    public static final ZoneId ZONE = ZoneId.of("UTC");
    public static final Clock FIXED = Clock.fixed(Instant.EPOCH, ZoneOffset.UTC);

    public static ZoneOffset offset() { return ZoneOffset.UTC; }
}
"#,
        );
        let test = r#"
package com.example.time;

import java.time.Clock;
import java.time.Instant;
import java.time.LocalDate;
import java.time.LocalDateTime;
import java.time.ZoneId;

class ZonesTest {
    static final ZoneId ZONE = ZoneId.of("Europe/Moscow");

    void zones(ZoneId param) {
        var local = ZoneId.of("UTC");
        LocalDateTime.now(ZONE); // real
        LocalDateTime.now(Zones.ZONE); // real
        LocalDate.now(Zones.offset()); // real
        LocalDate.now(local); // real
        LocalDate.now(param); // real
    }

    void clocks(Clock clock) {
        Clock fixed = Clock.fixed(Instant.EPOCH, ZONE);
        Instant.now(clock);
        LocalDate.now(clock);
        LocalDate.now(fixed);
        LocalDate.now(Zones.FIXED);
    }

    void unknown(Source source, Object any) {
        var given = source.next();
        LocalDate.now(given);
        LocalDate.now(source.next());
        LocalDate.now((Clock) any);
        LocalDate.now((ZoneId) any); // real
    }
}
"#;
        write(root, "src/test/java/com/example/time/ZonesTest.java", test);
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
    fn a_star_import_gives_the_clock_a_test_calls() {
        let temp = TempWorkspace::new("java-star-clock");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/p/a/LocalDate.java",
            "package p.a;\n\npublic class LocalDate {\n    public static LocalDate now() { return new LocalDate(); }\n}\n",
        );
        write(
            root,
            "src/test/java/p/a/WaitTest.java",
            r#"
package p.a;

import java.time.*;
import java.util.*;
import java.util.concurrent.*;

class WaitTest {
    void waits() throws Exception {
        TimeUnit.SECONDS.sleep(1);
        Instant.now();
        LocalDate.now();
    }
}
"#,
        );
        let program = build(root);
        let calls: Vec<&str> = program.clock_uses.iter().map(|c| c.call).collect();
        assert_eq!(
            calls,
            [
                "java.util.concurrent.TimeUnit.SECONDS.sleep",
                "java.time.Instant.now",
            ],
            "the workspace's `LocalDate` wins over `java.time.*`"
        );
    }

    #[test]
    fn a_star_import_of_another_library_gives_no_clock_of_java_time() {
        let temp = TempWorkspace::new("java-star-other-clock");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/test/java/p/a/JodaTest.java",
            r#"
package p.a;

import org.joda.time.*;

class JodaTest {
    void waits() {
        Instant.now();
        LocalDate.now();
    }
}
"#,
        );
        write(
            root,
            "src/test/java/p/b/StaticTest.java",
            r#"
package p.b;

import static java.util.concurrent.TimeUnit.*;

class StaticTest {
    void waits() throws Exception {
        SECONDS.sleep(1);
    }
}
"#,
        );
        let program = build(root);
        let calls: Vec<&str> = program.clock_uses.iter().map(|c| c.call).collect();
        assert_eq!(
            calls,
            ["java.util.concurrent.TimeUnit.SECONDS.sleep"],
            "Joda's `Instant` is not `java.time.Instant`"
        );
    }

    #[test]
    fn a_class_named_like_a_package_hides_the_package_even_without_the_member() {
        let temp = TempWorkspace::new("java-type-obscures");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/p/a/A.java",
            "package p.a;\n\npublic class A {\n    public static int N = 1;\n}\n",
        );
        // `p` is a class of the same package, its supertype outside the
        // workspace: `p.a` is a member of that class, never the package.
        write(
            root,
            "src/main/java/app/p.java",
            "package app;\n\npublic class p extends java.util.ArrayList<String> {}\n",
        );
        write(
            root,
            "src/main/java/app/Use.java",
            r#"
package app;

class Use {
    p.a.A field;

    int read() {
        return p.a.A.N;
    }
}
"#,
        );
        let program = build(root);
        let n = item(&program, "A::N", ItemKind::Field);
        let a = item(&program, "A", ItemKind::Type);
        let read = item(&program, "Use::read", ItemKind::Function);
        let field = item(&program, "Use::field", ItemKind::Field);
        assert_eq!(references(&program, read, n), 0);
        assert_eq!(references(&program, read, a), 0);
        assert_eq!(references(&program, field, a), 0);
    }

    #[test]
    fn a_local_or_a_field_named_like_a_package_hides_the_package() {
        let temp = TempWorkspace::new("java-obscured");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/q/Queue.java",
            "package q;\n\npublic class Queue {\n    public static final int LIMIT = 8;\n}\n",
        );
        write(
            root,
            "src/main/java/app/Box.java",
            "package app;\n\nclass Box {\n    int LIMIT;\n}\n",
        );
        write(
            root,
            "src/main/java/app/Holder.java",
            "package app;\n\nclass Holder {\n    Box Queue;\n}\n",
        );
        write(
            root,
            "src/main/java/app/Shadow.java",
            r#"
package app;

class Shadow {
    Holder q;

    int local(Holder q) {
        return q.Queue.LIMIT;
    }

    int field() {
        return q.Queue.LIMIT;
    }
}
"#,
        );
        let program = build(root);
        let package_limit = item(&program, "Queue::LIMIT", ItemKind::Constant);
        let box_limit = item(&program, "Box::LIMIT", ItemKind::Field);
        for name in ["Shadow::local", "Shadow::field"] {
            let holder = item(&program, name, ItemKind::Function);
            assert_eq!(references(&program, holder, package_limit), 0, "{name}");
            assert_eq!(references(&program, holder, box_limit), 1, "{name}");
        }
    }

    #[test]
    fn a_name_a_file_imports_alone_from_outside_the_workspace_hides_the_package() {
        let temp = TempWorkspace::new("java-import-obscures");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/p/a/A.java",
            "package p.a;\n\npublic class A {\n    public static int N = 1;\n}\n",
        );
        write(
            root,
            "src/main/java/app/Hidden.java",
            r#"
package app;

import com.lib.p;

class Hidden {
    int read() {
        return p.a.A.N;
    }
}
"#,
        );
        write(
            root,
            "src/main/java/app/Seen.java",
            r#"
package app;

class Seen {
    int read() {
        return p.a.A.N;
    }
}
"#,
        );
        let program = build(root);
        let n = item(&program, "A::N", ItemKind::Field);
        let hidden = item(&program, "Hidden::read", ItemKind::Function);
        let seen = item(&program, "Seen::read", ItemKind::Function);
        assert_eq!(references(&program, hidden, n), 0);
        assert_eq!(references(&program, seen, n), 1);
    }

    #[test]
    fn a_name_written_with_its_package_names_the_class_of_any_build() {
        let temp = TempWorkspace::new("java-qualified");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(root, "core/build.gradle", "");
        write(
            root,
            "core/src/main/java/p/q/Queue.java",
            r#"
package p.q;

public class Queue {
    public static final int LIMIT = 8;
    public static int twice(int x) { return 2 * x; }
    public static Queue create() { return new Queue(); }
    public void run() {}
    public static class Inner { public static int SIZE = 1; }
}
"#,
        );
        write(root, "app/build.gradle", "");
        write(
            root,
            "app/src/main/java/p/app/Main.java",
            r#"
package p.app;

class Main {
    p.q.Queue held;

    int run(p.q.Queue.Inner inner) {
        p.q.Queue made = new p.q.Queue();
        made.run();
        new p.q.Queue().run();
        p.q.Queue.create().run();
        Object cast = (p.q.Queue) null;
        java.util.List<p.q.Queue> all = null;
        return p.q.Queue.twice(p.q.Queue.LIMIT) + p.q.Queue.Inner.SIZE;
    }
}
"#,
        );
        let program = build(root);
        let run = item(&program, "Main::run", ItemKind::Function);
        for (name, kind, count) in [
            ("Queue::run", ItemKind::Function, 3),
            ("Queue::create", ItemKind::Function, 1),
            ("Queue::twice", ItemKind::Function, 1),
            ("Queue::LIMIT", ItemKind::Constant, 1),
            ("Queue::Inner::SIZE", ItemKind::Field, 1),
        ] {
            let target = item(&program, name, kind);
            assert_eq!(references(&program, run, target), count, "{name}");
        }
        let queue = item(&program, "Queue", ItemKind::Type);
        assert!(
            references(&program, run, queue) >= 5,
            "constructors, casts and generics"
        );
        let inner = item(&program, "Queue::Inner", ItemKind::Type);
        assert!(references(&program, run, inner) >= 1);
        let held = item(&program, "Main::held", ItemKind::Field);
        assert_eq!(references(&program, held, queue), 1);
    }

    #[test]
    fn a_package_outside_the_workspace_names_nothing() {
        let temp = TempWorkspace::new("java-foreign-package");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        write(
            root,
            "src/main/java/java/Local.java",
            "package java;\n\npublic class Local {}\n",
        );
        write(
            root,
            "src/main/java/com/mine/Thing.java",
            "package com.mine;\n\npublic class Thing {\n    public static Thing make() { return null; }\n}\n",
        );
        write(
            root,
            "src/main/java/app/Use.java",
            r#"
package app;

class Use {
    Object run() {
        java.util.List<String> all = new java.util.ArrayList<>();
        return com.vendor.Thing.make();
    }
}
"#,
        );
        let program = build(root);
        let run = item(&program, "Use::run", ItemKind::Function);
        let thing = item(&program, "Thing", ItemKind::Type);
        let make = item(&program, "Thing::make", ItemKind::Function);
        let local = item(&program, "Local", ItemKind::Type);
        assert_eq!(references(&program, run, thing), 0);
        assert_eq!(references(&program, run, make), 0);
        assert_eq!(references(&program, run, local), 0);
    }

    #[test]
    fn a_package_two_other_builds_declare_the_class_of_names_nothing() {
        let temp = TempWorkspace::new("java-qualified-two-builds");
        let root = temp.path();
        write(root, "settings.gradle", "rootProject.name = 'x'\n");
        for build in ["one", "two"] {
            write(root, &format!("{build}/build.gradle"), "");
            write(
                root,
                &format!("{build}/src/main/java/p/q/Queue.java"),
                "package p.q;\n\npublic class Queue {\n    public static final int LIMIT = 8;\n}\n",
            );
        }
        write(
            root,
            "one/src/main/java/p/one/Own.java",
            r#"
package p.one;

class Own {
    int read() {
        return p.q.Queue.LIMIT;
    }
}
"#,
        );
        write(root, "app/build.gradle", "");
        write(
            root,
            "app/src/main/java/p/app/Main.java",
            r#"
package p.app;

class Main {
    int read() {
        return p.q.Queue.LIMIT;
    }
}
"#,
        );
        let program = build(root);
        let limits: Vec<ItemId> = program
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.name == "Queue::LIMIT")
            .map(|(index, _)| ItemId::new(index))
            .collect();
        assert_eq!(limits.len(), 2);
        let main = item(&program, "Main::read", ItemKind::Function);
        for &limit in &limits {
            assert_eq!(references(&program, main, limit), 0);
        }
        let own = item(&program, "Own::read", ItemKind::Function);
        let bound: usize = limits
            .iter()
            .map(|&limit| references(&program, own, limit))
            .sum();
        assert_eq!(bound, 1, "the importing file's own build wins");
    }
}
