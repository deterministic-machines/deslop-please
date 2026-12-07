//! Java frontend: Maven and Gradle builds as packages, the packages their
//! files declare as modules, and lowering by Tree-sitter into the IR.
//! What Java shares with Kotlin is in [`super::jvm`].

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

/// Java frontend.
#[derive(Default)]
pub struct JavaFrontend {
    imports: jvm::Imports,
}

impl LanguageFrontend for JavaFrontend {
    fn language(&self) -> Language {
        Language::Java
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
        jvm::discover(root, layout, Language::Java, ".java")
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

    use super::JavaFrontend;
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

    fn build(root: &Path) -> Program {
        program_of(root, &JavaFrontend::default(), &Configuration::default())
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
}
