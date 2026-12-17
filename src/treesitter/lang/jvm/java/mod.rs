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
}
