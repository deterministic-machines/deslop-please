//! What Python's lowering writes of a file: its imports, its classes, their
//! fields and methods, its functions and what they bind their locals to, the
//! types annotations write, and what asks to be bound.

use std::path::PathBuf;

use super::*;
use crate::ir::Kind;
use crate::tree::Tree;

fn discovered(name: &str, is_test: bool) -> DiscoveredFile {
    let module = Tree::new().root();
    DiscoveredFile {
        abs_path: PathBuf::from("/workspace").join(name),
        rel_path: name.to_owned(),
        module_id: module,
        package_id: module,
        language: Language::Python,
        is_test,
    }
}

fn lowered(name: &str, source: &str) -> Lowered {
    lower(&discovered(name, false), source)
}

fn named<'a>(lowered: &'a Lowered, name: &str) -> Vec<(usize, &'a Decl)> {
    lowered
        .decls
        .iter()
        .enumerate()
        .filter(|(_, decl)| decl.name == name)
        .collect()
}

fn decl<'a>(lowered: &'a Lowered, name: &str) -> (usize, &'a Decl) {
    *named(lowered, name).first().unwrap_or_else(|| {
        let names: Vec<&str> = lowered
            .decls
            .iter()
            .map(|decl| decl.name.as_str())
            .collect();
        panic!("no decl `{name}` among {names:?}")
    })
}

/// A type as `name[arg, ..]`.
fn written(ty: &ir::Type) -> String {
    if ty.args.is_empty() {
        return ty.name.clone();
    }
    let args: Vec<String> = ty.args.iter().map(written).collect();
    format!("{}[{}]", ty.name, args.join(", "))
}

fn ty(decl: &Decl) -> Option<String> {
    decl.def.ty.as_ref().map(written)
}

fn param_type(source: &str) -> String {
    let lowered = lowered("app/f.py", source);
    let param = &decl(&lowered, "f").1.def.params[0];
    written(param.ty.as_ref().expect("an annotation"))
}

/// Every node of every decl's code and of the file's body.
fn nodes(lowered: &Lowered) -> Vec<&ir::Node> {
    fn go<'a>(node: &'a ir::Node, out: &mut Vec<&'a ir::Node>) {
        out.push(node);
        for child in &node.children {
            go(child, out);
        }
    }
    let mut out = Vec::new();
    for decl in &lowered.decls {
        for root in decl.def.annotations.iter().chain(&decl.def.body) {
            go(root, &mut out);
        }
        for param in &decl.def.params {
            if let Some(default) = &param.default {
                go(default, &mut out);
            }
        }
    }
    for (_, body) in &lowered.bodies {
        go(body, &mut out);
    }
    out
}

#[test]
fn a_subscript_is_an_index() {
    let lowered = lowered("app/f.py", "def f(x, i):\n    return x[i]\n");
    let lowered_nodes = nodes(&lowered);
    let index = lowered_nodes
        .iter()
        .find(|node| node.kind == Kind::Index)
        .unwrap();
    let names: Vec<_> = index.children.iter().map(ir::Node::name).collect();
    assert_eq!(names, ["x", "i"]);
}

#[test]
fn deletion_and_annotation_only_declarations_are_assignments_without_values() {
    let lowered = lowered("app/f.py", "def f(x):\n    del x.y\n    z: int\n");
    let (_, function) = decl(&lowered, "f");
    let body = function.def.body.as_ref().unwrap();
    let [deletion, declaration] = body.children.as_slice() else {
        panic!("expected two statements in {body:?}");
    };
    assert_eq!((deletion.kind, deletion.name()), (Kind::Assign, "del"));
    let [target] = deletion.children.as_slice() else {
        panic!("expected one place in {deletion:?}");
    };
    assert_eq!(target.kind, Kind::Group);
    assert_eq!(target.children.len(), 1);
    let field = &target.children[0];
    assert_eq!((field.kind, field.name()), (Kind::Field, "y"));
    assert_eq!(field.children[0].name(), "x");

    assert_eq!((declaration.kind, declaration.name()), (Kind::Assign, ""));
    let [target] = declaration.children.as_slice() else {
        panic!("expected one place in {declaration:?}");
    };
    assert_eq!((target.kind, target.name()), (Kind::Local, "z"));
    assert_eq!(declaration.ty.as_ref().unwrap().name, "int");
}

#[test]
fn f_strings_keep_their_expressions_when_concatenated() {
    let lowered = lowered("app/f.py", "def f(x, y):\n    return 'prefix' f'{x}{y}'\n");
    let (_, function) = decl(&lowered, "f");
    let body = function.def.body.as_ref().unwrap();
    let string = &body.children[0].children[0];
    assert_eq!((string.kind, string.name()), (Kind::Lit, "str"));
    let [prefix, interpolated] = string.children.as_slice() else {
        panic!("expected two string parts in {string:?}");
    };
    assert_eq!((prefix.kind, prefix.name()), (Kind::Lit, "'prefix'"));
    assert_eq!(
        (interpolated.kind, interpolated.name()),
        (Kind::Lit, "f'{}{}'")
    );
    let names: Vec<_> = interpolated.children.iter().map(ir::Node::name).collect();
    assert_eq!(names, ["x", "y"]);
}

#[test]
fn every_import_form_is_lowered() {
    let lowered = lowered(
        "app/main.py",
        "import os\n\
         import pkg.sub.mod\n\
         import pkg.sub.mod as alias\n\
         from pkg.sub import Foo, Bar as B\n\
         from . import sibling\n\
         from .sub import Thing\n\
         from ..utils import helper\n\
         from pkg.sub import *\n",
    );
    let specifiers: Vec<&str> = lowered
        .imports
        .iter()
        .map(|import| import.specifier.as_deref().unwrap())
        .collect();
    assert_eq!(
        specifiers,
        [
            "os",
            "pkg.sub.mod",
            "pkg.sub.mod",
            "pkg.sub",
            "pkg.sub",
            ".",
            ".sub",
            "..utils",
            "pkg.sub",
        ]
    );
    assert!(lowered.imports.iter().all(|import| !import.reexport));
    let kinds = &lowered.imports;
    assert!(matches!(&kinds[0].kind, ImportKind::Namespace { alias } if alias == "os"));
    assert!(
        matches!(&kinds[1].kind, ImportKind::Namespace { alias } if alias == "pkg"),
        "import a.b binds a alone"
    );
    assert!(matches!(&kinds[2].kind, ImportKind::Namespace { alias } if alias == "alias"));
    assert!(matches!(&kinds[3].kind, ImportKind::Named { name, alias: None } if name == "Foo"));
    assert!(matches!(
        &kinds[4].kind,
        ImportKind::Named { name, alias: Some(alias) } if name == "Bar" && alias == "B"
    ));
    assert!(matches!(&kinds[5].kind, ImportKind::Named { name, alias: None } if name == "sibling"));
    assert!(
        matches!(&kinds[8].kind, ImportKind::Glob),
        "a wildcard import is global"
    );
}

#[test]
fn a_package_init_reexports_what_it_imports() {
    let lowered = lowered(
        "app/queue/__init__.py",
        "from .ring import RunQueue\nfrom . import helpers\n",
    );
    assert!(lowered.imports.iter().all(|import| import.reexport));
    assert_eq!(lowered.imports[0].specifier.as_deref(), Some(".ring"));
    assert_eq!(lowered.imports[1].specifier.as_deref(), Some("."));
}

#[test]
fn classes_have_fields_and_methods() {
    let lowered = lowered(
        "app/queue.py",
        "class Queue:\n\
         \x20   limit: int = 10\n\
         \x20   def __init__(self, ring: Ring, limit: int):\n\
         \x20       self.ring = ring\n\
         \x20       self.items: list[Item] = []\n\
         \x20       self.limit = limit\n\
         \x20   @property\n\
         \x20   def size(self) -> int:\n\
         \x20       return self.limit\n\
         \x20   @size.setter\n\
         \x20   def size(self, value: int) -> None:\n\
         \x20       self.limit = value\n\
         \x20   def push(self, item: Item) -> None:\n\
         \x20       self.items.append(item)\n\
         \x20   def full(self) -> bool:\n\
         \x20       return self.limit <= len(self.items)\n\
         \x20   @staticmethod\n\
         \x20   def make() -> Queue:\n\
         \x20       return Queue(Ring(), 1)\n",
    );
    let (queue, queue_decl) = decl(&lowered, "Queue");
    assert_eq!(queue_decl.def.kind, DefKind::Type);
    assert!(queue_decl.def.exported);
    assert_eq!(queue_decl.parent, None);
    let field = |name: &str| {
        let (_, found) = decl(&lowered, name);
        assert_eq!(found.def.kind, DefKind::Field, "the field {name}");
        assert_eq!(found.parent, Some(queue));
        ty(found)
    };
    assert_eq!(field("limit").as_deref(), Some("int"));
    assert_eq!(field("ring").as_deref(), Some("Ring"));
    assert_eq!(field("items").as_deref(), Some("list[Item]"));
    assert_eq!(
        named(&lowered, "limit").len(),
        1,
        "a field declared twice is one field"
    );
    let takes_self = |decl: &Decl| decl.def.params.first().is_some_and(|param| param.receiver);
    assert!(takes_self(decl(&lowered, "__init__").1));
    let (_, push) = decl(&lowered, "push");
    assert_eq!(push.parent, Some(queue));
    assert!(takes_self(push));
    let sizes = named(&lowered, "size");
    assert_eq!(sizes.len(), 2, "a getter and a setter");
    let (_, make) = decl(&lowered, "make");
    assert!(!takes_self(make), "a static method takes no receiver");
    assert_eq!(ty(make).as_deref(), Some("Queue"));
}

#[test]
fn a_property_returns_the_type_of_the_field_it_returns() {
    let lowered = lowered(
        "app/ring.py",
        "class Ring:\n\
         \x20   def __init__(self):\n\
         \x20       self.items: list[int] = []\n\
         \x20   @property\n\
         \x20   def contents(self):\n\
         \x20       return self.items\n",
    );
    assert_eq!(
        ty(decl(&lowered, "contents").1).as_deref(),
        Some("list[int]"),
        "a getter hands out its field's type"
    );
}

#[test]
fn self_attributes_become_typed_fields() {
    let lowered = lowered(
        "app/queue.py",
        "class Queue:\n\
         \x20   items: list[int] = []\n\
         \x20   def __init__(self, limit: int):\n\
         \x20       self.limit = limit\n\
         \x20       self.items = []\n\
         \x20       self.ring = Ring()\n",
    );
    let (queue, _) = decl(&lowered, "Queue");
    let fields: Vec<&str> = lowered
        .decls
        .iter()
        .filter(|decl| decl.def.kind == DefKind::Field)
        .map(|decl| decl.name.as_str())
        .collect();
    assert_eq!(
        fields.len(),
        3,
        "items, limit and ring, each once: {fields:?}"
    );
    assert_eq!(
        ty(decl(&lowered, "limit").1).as_deref(),
        Some("int"),
        "a parameter's annotation types the field it fills"
    );
    assert_eq!(
        ty(decl(&lowered, "items").1).as_deref(),
        Some("list[int]"),
        "the class body's declaration keeps its type"
    );
    let (_, ring) = decl(&lowered, "ring");
    assert_eq!(
        ty(ring).as_deref(),
        Some("Ring"),
        "a call of a class types the field it builds"
    );
    assert_eq!(ring.parent, Some(queue));
}

#[test]
fn module_functions_have_signatures_and_locals() {
    let lowered = lowered(
        "app/run.py",
        "LIMIT = 10\n\
         \n\
         def run(q: Queue, items: list[Item] | None = None) -> bool:\n\
         \x20   local: Queue = q\n\
         \x20   created = Queue()\n\
         \x20   made = create_queue()\n\
         \x20   ring = q.ring\n\
         \x20   alias = q\n\
         \x20   return created.full()\n",
    );
    let (_, limit) = decl(&lowered, "LIMIT");
    assert_eq!(limit.def.kind, DefKind::Constant);
    assert!(limit.def.exported);
    assert!(limit.def.ty.is_none());
    let (_, run) = decl(&lowered, "run");
    assert_eq!(run.def.kind, DefKind::Function);
    assert_eq!(run.parent, None);
    assert!(run.def.exported);
    let params = &run.def.params;
    assert_eq!(params[0].name, "q");
    assert_eq!(params[0].ty.as_ref().map(written).as_deref(), Some("Queue"));
    assert_eq!(params[1].name, "items");
    assert_eq!(
        params[1].ty.as_ref().map(written).as_deref(),
        Some("|[list[Item], None]")
    );
    assert_eq!(ty(run).as_deref(), Some("bool"));
    let local = |name: &str| {
        run.bindings
            .iter()
            .find(|binding| binding.name == name)
            .unwrap_or_else(|| panic!("no local {name}"))
    };
    let value = |name: &str| match &local(name).init {
        Some(Init::Value(value)) => value.clone(),
        other => panic!("`{name}` is bound to no value: {other:?}"),
    };
    assert_eq!(
        local("local").declared.as_ref().map(written).as_deref(),
        Some("Queue")
    );
    let created = value("created");
    assert_eq!(
        (created.kind, created.children[0].name()),
        (Kind::Call, "Queue")
    );
    let made = value("made");
    assert_eq!(
        (made.kind, made.children[0].name()),
        (Kind::Call, "create_queue")
    );
    let ring = value("ring");
    assert_eq!((ring.kind, ring.name()), (Kind::Field, "ring"));
    assert_eq!(ring.children[0].name(), "q");
    let alias = value("alias");
    assert_eq!((alias.kind, alias.name()), (Kind::Local, "q"));
}

#[test]
fn annotations_write_the_types_they_name_and_ask_for_them() {
    let lowered = lowered(
        "app/typed.py",
        "def make(q: Queue, items: list[Item]) -> Ring:\n\
         \x20   return q\n",
    );
    let (_, make) = decl(&lowered, "make");
    let mut asked: Vec<&str> = make
        .def
        .params
        .iter()
        .filter_map(|param| param.ty.as_ref())
        .chain(&make.def.ty)
        .flat_map(ir::Type::walk)
        .filter(|ty| crate::treesitter::lowered::asks(ty.symbol.as_ref()))
        .map(|ty| ty.name.as_str())
        .collect();
    asked.sort_unstable();
    assert_eq!(asked, ["Item", "Queue", "Ring", "list"]);
}

#[test]
fn annotations_become_types() {
    assert_eq!(param_type("def f(q: Queue): pass"), "Queue");
    assert_eq!(param_type("def f(items: list[int]): pass"), "list[int]");
    assert_eq!(
        param_type("def f(q: Optional[Queue]): pass"),
        "Optional[Queue]"
    );
    assert_eq!(param_type("def f(q: Queue | None): pass"), "|[Queue, None]");
    assert_eq!(
        param_type("def f(q: app.queue.Queue): pass"),
        "app.queue.Queue"
    );
    assert_eq!(
        param_type("def f(q: 'Queue'): pass"),
        "Queue",
        "a string that holds a path is that path"
    );
    assert_eq!(
        param_type("def f(items: list[Queue], limit: int): pass"),
        "list[Queue]",
        "every type an annotation mentions is in it"
    );
}

#[test]
fn a_decorated_method_is_its_classs_and_a_nested_def_is_code() {
    let lowered = lowered(
        "app/queue.py",
        "class Queue:\n    @property\n    def size(self):\n        return self.items\n",
    );
    let (queue, _) = decl(&lowered, "Queue");
    let (_, size) = decl(&lowered, "size");
    assert_eq!(size.parent, Some(queue));
    let decorators: Vec<&str> = size.def.annotations.iter().map(ir::Node::name).collect();
    assert_eq!(decorators, ["property"]);

    let lowered = lowered_nested();
    assert!(
        named(&lowered, "inner").is_empty(),
        "a def in a function is code"
    );
    assert!(
        nodes(&lowered)
            .iter()
            .any(|node| node.kind == Kind::Let && node.name() == "inner")
    );
}

fn lowered_nested() -> Lowered {
    lowered(
        "app/outer.py",
        "def outer():\n    def inner():\n        pass\n",
    )
}

#[test]
fn locals_are_bound_to_what_their_initialisers_give_them() {
    let lowered = lowered(
        "app/init.py",
        "def f(q):\n    p = Queue()\n    r = q.ring\n",
    );
    let (_, f) = decl(&lowered, "f");
    let value = |name: &str| match &f
        .bindings
        .iter()
        .find(|binding| binding.name == name)
        .and_then(|binding| binding.init.as_ref())
    {
        Some(Init::Value(value)) => value.clone(),
        other => panic!("`{name}` is bound to no value: {other:?}"),
    };
    let p = value("p");
    assert_eq!((p.kind, p.children[0].name()), (Kind::Call, "Queue"));
    let r = value("r");
    assert_eq!(
        (r.kind, r.name(), r.children[0].name()),
        (Kind::Field, "ring", "q")
    );
}

#[test]
fn test_files_mark_their_declarations() {
    let lowered = lower(
        &discovered("tests/test_queue.py", true),
        "class Queue:\n    pass\n",
    );
    assert!(lowered.test);
    assert!(lowered.decls.iter().all(|decl| decl.def.test));
}

#[test]
fn names_being_bound_ask_for_nothing() {
    let lowered = lowered(
        "app/targets.py",
        "def f(items):\n\
         \x20   a, b = FIRST, SECOND\n\
         \x20   for k, v in items:\n\
         \x20       pass\n\
         \x20   ys = [elem for elem in items]\n\
         \x20   with ctx() as (p, q):\n\
         \x20       pass\n",
    );
    let all = nodes(&lowered);
    let asked: Vec<&str> = all
        .iter()
        .filter(|node| crate::treesitter::lowered::asks(node.symbol.as_ref()))
        .map(|node| node.name())
        .collect();
    for bound in ["a", "b", "k", "v", "ys", "p", "q", "elem"] {
        assert!(
            !asked.contains(&bound),
            "`{bound}` is being bound: {asked:?}"
        );
    }
    for used in ["FIRST", "SECOND", "ctx"] {
        assert!(asked.contains(&used), "`{used}` is used: {asked:?}");
    }
    let reads = |name: &str| {
        all.iter()
            .filter(|node| node.kind == Kind::Local && node.name() == name)
            .count()
    };
    assert_eq!(reads("items"), 2, "the parameter is read twice");
}
