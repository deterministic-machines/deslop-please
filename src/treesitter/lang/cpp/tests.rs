use std::fs;
use std::path::Path;

use super::CppFrontend;
use crate::configuration::Configuration;
use crate::lint::{self, Lint};
use crate::treesitter::lang::{TempWorkspace, program_of};

fn write(root: &Path, path: &str, source: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

fn keys(root: &Path, lint: Lint) -> Vec<String> {
    let program = program_of(root, &CppFrontend, &Configuration::default());
    lint::check(&program, None)
        .into_iter()
        .filter(|diagnostic| diagnostic.lint == lint)
        .map(|diagnostic| diagnostic.key)
        .collect()
}

#[test]
fn includes_bind_when_two_languages_share_a_package_name() {
    let workspace = TempWorkspace::new("cpp-package-name");
    let root = workspace.path().join("app");
    write(&root, "package.json", r#"{"name":"app (C++)"}"#);
    write(&root, "index.ts", "export const version = 1;");
    write(&root, "api.hpp", "void work();");
    write(&root, "api.cpp", "#include \"api.hpp\"\nvoid work() {}");
    let ir = crate::treesitter::ir(&root, &Configuration::default(), &[]).unwrap();
    let mut defs = ir.defs.iter().filter(|def| def.name == "work");
    assert_eq!(defs.next().unwrap().file.as_deref(), Some("api.cpp"));
    assert!(defs.next().is_none());
}

#[test]
fn clock_calls_in_anonymous_namespaces_and_constructor_initializers_are_reported() {
    let workspace = TempWorkspace::new("cpp-constructor-clock");
    let root = workspace.path();
    write(
        root,
        "clock_test.cpp",
        "namespace { void run() { std::chrono::steady_clock::now(); } }\n\
         struct Sample { long start; Sample() : start{std::chrono::system_clock::now().time_since_epoch().count()} {} };",
    );
    assert_eq!(keys(root, Lint::TimeInTest).len(), 2);
}

#[test]
fn unnamed_namespace_calls_resolve_without_merging_with_the_enclosing_scope() {
    let workspace = TempWorkspace::new("cpp-anonymous-lookup");
    let root = workspace.path();
    write(root, "api.hpp", "void work();");
    write(
        root,
        "main.cpp",
        r#"#include "api.hpp"
namespace { void work(); void work() {} void test() { work(); } void helper() {} }
void run() { helper(); }
"#,
    );
    write(
        root,
        "other.cpp",
        "#include \"api.hpp\"\nvoid elsewhere() { work(); }",
    );
    let program = program_of(root, &CppFrontend, &Configuration::default());
    let mut calls: Vec<_> = program
        .references
        .iter()
        .filter_map(|r| {
            let target = &program.items[r.item.index()];
            let caller = &program.items[r.holder?.index()].name;
            Some((
                caller.as_str(),
                target.name.as_str(),
                program.files[target.file?.index()].path.as_str(),
            ))
        })
        .collect();
    calls.sort();
    assert_eq!(
        calls,
        [
            (
                "(anonymous namespace)::test",
                "(anonymous namespace)::work",
                "main.cpp"
            ),
            ("elsewhere", "work", "api.hpp"),
            ("run", "(anonymous namespace)::helper", "main.cpp"),
        ]
    );
    assert_eq!(
        program
            .items
            .iter()
            .filter(|i| i.name == "(anonymous namespace)::work")
            .count(),
        1
    );
}

#[test]
fn external_pointer_and_reference_writes_leak_fields_but_calling_a_method_keeps_them() {
    let workspace = TempWorkspace::new("cpp-leaks");
    let root = workspace.path();
    write(
        root,
        "core/queue.hpp",
        r#"
class Queue {
    int kept;
public:
    int head;
    int tail;
    void advance() { this->kept += 1; this->head += 1; this->tail += 1; }
};
"#,
    );
    write(
        root,
        "app/use.cpp",
        r#"#include "../core/queue.hpp"
void advance(Queue& first, Queue* second) { first.head++; --second->tail; }
"#,
    );
    let leaks = keys(root, Lint::FieldLeak);
    assert_eq!(leaks.len(), 2, "{leaks:?}");
    assert!(
        leaks.iter().any(|key| key.ends_with("/Queue::head")),
        "{leaks:?}"
    );
    assert!(
        leaks.iter().any(|key| key.ends_with("/Queue::tail")),
        "{leaks:?}"
    );

    write(
        root,
        "app/use.cpp",
        r#"#include "../core/queue.hpp"
void advance(Queue& first, Queue* second) { first.advance(); second->advance(); }
"#,
    );
    assert!(keys(root, Lint::FieldLeak).is_empty());
}

#[test]
fn a_module_is_shallow_when_its_wide_interface_is_used() {
    let workspace = TempWorkspace::new("cpp-shallow");
    let root = workspace.path();
    let mut header = String::from("class Store { int count; public:\n");
    for i in 0..8 {
        header.push_str(&format!("void operation{i}() {{ this->count += {i}; }}\n"));
    }
    header.push_str("};\n");
    write(root, "store/api/store.hpp", &header);
    for used in [7, 8] {
        let mut caller =
            String::from("#include \"../store/api/store.hpp\"\nvoid run(Store& s) {\n");
        for i in 0..used {
            caller.push_str(&format!("s.operation{i}();\n"));
        }
        caller.push_str("}\n");
        write(root, "app/use.cpp", &caller);
        let shallow = keys(root, Lint::ShallowModule);
        if used == 7 {
            assert!(shallow.is_empty(), "{shallow:?}");
        } else {
            assert_eq!(shallow.len(), 1, "{shallow:?}");
            assert!(shallow[0].ends_with("/store"), "{shallow:?}");
        }
    }
}

#[test]
fn layout_checks_count_cpp_files_and_lines() {
    let workspace = TempWorkspace::new("cpp-layout");
    let root = workspace.path();
    for i in 0..15 {
        write(root, &format!("src/part{i}.cpp"), "");
    }
    write(root, "src/part0.cpp", &"\n".repeat(2000));
    assert!(keys(root, Lint::LongFile).is_empty());
    assert!(keys(root, Lint::WideDirectory).is_empty());
    write(root, "src/part15.cpp", &"\n".repeat(2001));
    assert_eq!(keys(root, Lint::LongFile), ["src/part15.cpp"]);
    assert_eq!(keys(root, Lint::WideDirectory), ["src/"]);
}

#[test]
fn increments_and_lambda_bodies_keep_their_receivers_and_mutations() {
    let workspace = TempWorkspace::new("cpp-lambda-writes");
    let root = workspace.path();
    write(
        root,
        "core/counter.hpp",
        "struct First { int count; }; struct Second { int count; };\n",
    );
    write(
        root,
        "app/use.cpp",
        r#"#include "../core/counter.hpp"
void run(First& x, Second& y) {
    auto change = [&alias = x, &y](Second& x) {
        ++alias.count;
        x.count--;
        [&y]() { ++y.count; }();
    };
    --x.count;
}
"#,
    );
    let program = program_of(root, &CppFrontend, &Configuration::default());
    let mut writes: Vec<_> = program
        .references
        .iter()
        .filter_map(|r| {
            let name = &program.items[r.item.index()].name;
            (name.ends_with("::count") && !r.copies).then_some((r.line, name.as_str()))
        })
        .collect();
    writes.sort_unstable();
    assert_eq!(
        writes,
        [
            (4, "First::count"),
            (5, "Second::count"),
            (6, "Second::count"),
            (8, "First::count")
        ]
    );
}

#[test]
fn a_nested_project_starting_with_a_byte_order_mark_is_still_its_own_project() {
    // Editors on Windows start a UTF-8 file with U+FEFF.
    let workspace = TempWorkspace::new("cpp-bom-project");
    let root = workspace.path();
    write(root, "CMakeLists.txt", "project(app LANGUAGES CXX)\n");
    write(root, "app.cpp", "void run() {}\n");
    write(
        root,
        "lib/CMakeLists.txt",
        "\u{feff}project(lib LANGUAGES CXX)\n",
    );
    write(root, "lib/lib.cpp", "void work() {}\n");
    let ir = crate::treesitter::ir(root, &Configuration::default(), &[]).unwrap();
    let files: Vec<_> = ir
        .defs
        .iter()
        .filter_map(|def| def.file.as_deref())
        .collect();
    assert!(files.contains(&"app.cpp"), "{files:?}");
    assert!(
        !files.iter().any(|file| file.starts_with("lib/")),
        "{files:?}"
    );
}
