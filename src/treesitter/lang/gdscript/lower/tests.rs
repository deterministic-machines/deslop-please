//! What GDScript's lowering writes of a script: the type the file is, its
//! members, the imports of the global names it uses, and its code, with a
//! member named without `self.` read as one of `self`.

use std::path::PathBuf;

use super::*;
use crate::tree::Tree;

fn project() -> Project {
    let mut project = Project::default();
    for (path, ty) in [
        ("scripts/queue.gd", "RunQueue"),
        ("scripts/ring.gd", "Ring"),
        ("scripts/game.gd", "Game"),
        ("scripts/base.gd", "Base"),
        ("scripts/use.gd", "Use"),
    ] {
        project.types.insert(path.to_owned(), ty.to_owned());
    }
    project
        .globals
        .insert("RunQueue".to_owned(), "scripts/queue.gd".to_owned());
    project
        .globals
        .insert("Game".to_owned(), "scripts/game.gd".to_owned());
    project
}

fn lowered(path: &str, source: &str) -> Lowered {
    let module = Tree::new().root();
    let file = DiscoveredFile {
        abs_path: PathBuf::from("/project").join(path),
        rel_path: path.to_owned(),
        module_id: module,
        package_id: module,
        language: Language::GDScript,
        is_test: false,
    };
    lower(&file, source, &project())
}

fn decl<'a>(lowered: &'a Lowered, name: &str) -> &'a Decl {
    lowered
        .decls
        .iter()
        .find(|decl| decl.name == name)
        .unwrap_or_else(|| panic!("no decl `{name}`"))
}

/// A node as an indented outline: `kind name`, with `?` where it asks for a
/// symbol.
fn outline(node: &ir::Node) -> String {
    fn walk(node: &ir::Node, depth: usize, out: &mut String) {
        out.push_str(&"  ".repeat(depth));
        out.push_str(node.kind.name());
        if !node.name().is_empty() {
            out.push(' ');
            out.push_str(node.name());
        }
        if crate::treesitter::lowered::asks(node.symbol.as_ref()) {
            out.push('?');
        }
        out.push('\n');
        for child in &node.children {
            walk(child, depth + 1, out);
        }
    }
    let mut out = String::new();
    walk(node, 0, &mut out);
    out
}

fn body(lowered: &Lowered, name: &str) -> String {
    outline(decl(lowered, name).def.body.as_ref().expect("a body"))
}

#[test]
fn a_script_is_a_type_holding_its_members() {
    let lowered = lowered(
        "scripts/queue.gd",
        "class_name RunQueue\nextends RefCounted\n\
         signal drained(count: int)\n\
         enum { IDLE, BUSY }\n\
         enum Mode { FIFO, LIFO }\n\
         const LIMIT := 8\n\
         @export var items: Array[int] = []\n\
         var _head := 0\n\
         static var made: int\n\
         func push(task: int) -> void:\n\titems.append(task)\n\
         static func make() -> RunQueue:\n\treturn RunQueue.new()\n\
         class Slot extends RefCounted:\n\tvar task := 0\n",
    );
    let queue = decl(&lowered, "RunQueue");
    assert_eq!(queue.def.kind, DefKind::Type);
    assert_eq!(queue.parent, None);
    assert_eq!(queue.def.line, 1);
    assert_eq!(queue.supertypes[0].name, "RefCounted");
    let own = |name: &str, kind: DefKind, exported: bool| {
        let member = decl(&lowered, name);
        assert_eq!(member.def.kind, kind, "{name}");
        assert_eq!(member.parent, Some(0), "{name} is RunQueue's");
        assert_eq!(member.def.exported, exported, "{name}");
    };
    own("drained", DefKind::Function, true);
    own("IDLE", DefKind::Constant, true);
    own("LIMIT", DefKind::Constant, true);
    own("items", DefKind::Field, true);
    own("_head", DefKind::Field, false);
    own("made", DefKind::Field, true);
    own("push", DefKind::Function, true);
    own("make", DefKind::Function, true);

    let items = decl(&lowered, "items");
    let ty = items.def.ty.as_ref().expect("a type");
    let args: Vec<&str> = ty.args.iter().map(|arg| arg.name.as_str()).collect();
    assert_eq!((ty.name.as_str(), args), ("Array", vec!["int"]));
    assert_eq!(items.def.annotations[0].name(), "export");
    assert_eq!(
        decl(&lowered, "_head")
            .def
            .ty
            .as_ref()
            .map(|ty| ty.name.as_str()),
        Some("int")
    );
    let push = &decl(&lowered, "push").def;
    assert!(push.params[0].receiver && push.params[0].name == "self");
    assert_eq!(push.params[1].name, "task");
    assert!(
        decl(&lowered, "make").def.params.is_empty(),
        "static: no self"
    );

    // A named enum and an inner class are types of the module.
    let mode = decl(&lowered, "Mode");
    assert_eq!((mode.def.kind, mode.parent), (DefKind::Type, None));
    assert_eq!(decl(&lowered, "FIFO").def.kind, DefKind::Variant);
    let slot = lowered
        .decls
        .iter()
        .position(|decl| decl.name == "Slot")
        .expect("Slot");
    assert_eq!(lowered.decls[slot].parent, None);
    assert_eq!(decl(&lowered, "task").parent, Some(slot));
    // Its own name needs no import.
    assert!(lowered.imports.is_empty(), "{:?}", lowered.imports);
}

#[test]
fn a_member_named_alone_is_one_of_self_and_a_local_hides_it() {
    let lowered = lowered(
        "scripts/use.gd",
        "extends Node\n\
         var items := []\n\
         var count := 0\n\
         func run(count: int) -> void:\n\
         \titems.append(count)\n\
         \tself.items.clear()\n\
         \tvar items2 = items\n\
         \tprint(items2)\n\
         \tposition.x = 1.0\n",
    );
    assert_eq!(
        body(&lowered, "run"),
        "block\n\
         \x20 call\n\
         \x20   field append?\n\
         \x20     field items?\n\
         \x20       local self\n\
         \x20   local count\n\
         \x20 call\n\
         \x20   field clear?\n\
         \x20     field items?\n\
         \x20       local self\n\
         \x20 let items2\n\
         \x20   field items?\n\
         \x20     local self\n\
         \x20 call\n\
         \x20   name print?\n\
         \x20   local items2\n\
         \x20 assign\n\
         \x20   field x?\n\
         \x20     name position?\n\
         \x20   lit 1.0\n"
    );
}

#[test]
fn globals_and_preloads_are_imports_and_new_calls_the_type() {
    let lowered = lowered(
        "scripts/use.gd",
        "extends Node\n\
         const Ring := preload(\"res://scripts/ring.gd\")\n\
         const Scene := preload(\"res://scenes/a.tscn\")\n\
         func run() -> void:\n\
         \tvar ring := Ring.new(3)\n\
         \tGame.money += 1\n\
         \tvar q = RunQueue.new()\n",
    );
    let imports: Vec<(String, &str)> = lowered
        .imports
        .iter()
        .map(|import| match &import.kind {
            ImportKind::Named {
                name,
                alias: Some(alias),
            } => (
                format!("{alias} = {name}"),
                import.specifier.as_deref().unwrap_or(""),
            ),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        imports,
        [
            ("Game = Game".to_owned(), "scripts/game.gd"),
            ("Ring = Ring".to_owned(), "scripts/ring.gd"),
            ("RunQueue = RunQueue".to_owned(), "scripts/queue.gd"),
        ]
    );
    // A preload of a script is no constant; one of a scene is.
    assert!(lowered.decls.iter().all(|decl| decl.name != "Ring"));
    assert_eq!(decl(&lowered, "Scene").def.kind, DefKind::Constant);
    assert_eq!(
        body(&lowered, "run"),
        "block\n\
         \x20 let ring\n\
         \x20   call\n\
         \x20     other new\n\
         \x20       name Ring?\n\
         \x20     lit 3\n\
         \x20 assign\n\
         \x20   field money?\n\
         \x20     name Game?\n\
         \x20   op +=\n\
         \x20     lit 1\n\
         \x20 let q\n\
         \x20   call\n\
         \x20     other new\n\
         \x20       name RunQueue?\n"
    );
    let run = decl(&lowered, "run").def.body.as_ref().expect("a body");
    let game = &run.children[1].children[0].children[0];
    assert_eq!(game.qualifier, Some(ir::Qualifier::Import));
}

#[test]
fn a_script_extended_by_path_gives_its_members_to_names_alone() {
    let lowered = lowered(
        "scripts/use.gd",
        "extends \"res://scripts/base.gd\"\n\
         func run() -> void:\n\
         \tadd(1)\n\
         \tload_kg = 0.0\n\
         \tvar n := len([])\n\
         \tsuper.run()\n",
    );
    assert_eq!(decl(&lowered, "Use").supertypes[0].name, "Base");
    assert_eq!(lowered.imports.len(), 1);
    assert_eq!(
        lowered.imports[0].specifier.as_deref(),
        Some("scripts/base.gd")
    );
    assert_eq!(
        body(&lowered, "run"),
        "block\n\
         \x20 call\n\
         \x20   field add?\n\
         \x20     local self\n\
         \x20   lit 1\n\
         \x20 assign\n\
         \x20   field load_kg?\n\
         \x20     local self\n\
         \x20   lit 0.0\n\
         \x20 let n\n\
         \x20   call\n\
         \x20     name len?\n\
         \x20     other array\n\
         \x20 call\n\
         \x20   field run?\n\
         \x20     name super\n"
    );
}

#[test]
fn locals_take_their_type_from_what_is_written_or_cast() {
    let lowered = lowered(
        "scripts/use.gd",
        "extends Node\n\
         func run(node: Node) -> void:\n\
         \tvar typed: RunQueue = null\n\
         \tvar cast = node as RunQueue\n\
         \tvar made := RunQueue.new()\n\
         \tfor slot: RunQueue in []:\n\
         \t\tpass\n",
    );
    let run = decl(&lowered, "run");
    let bindings: Vec<(&str, Option<&str>, bool)> = run
        .bindings
        .iter()
        .map(|binding| {
            (
                binding.name.as_str(),
                binding.declared.as_ref().map(|ty| ty.name.as_str()),
                binding.init.is_some(),
            )
        })
        .collect();
    assert_eq!(
        bindings,
        [
            ("typed", Some("RunQueue"), true),
            ("cast", Some("RunQueue"), true),
            ("made", None, true),
            ("slot", Some("RunQueue"), false),
        ]
    );
    assert_eq!(
        run.def.params[1].ty.as_ref().map(|ty| ty.name.as_str()),
        Some("Node")
    );
}

#[test]
fn a_setter_runs_in_the_class_and_writes_the_field_of_self() {
    let lowered = lowered(
        "scripts/use.gd",
        "extends Node\n\
         var hp: int:\n\
         \tset(value):\n\
         \t\thp = clampi(value, 0, 9)\n\
         \tget:\n\
         \t\treturn hp\n",
    );
    assert_eq!(
        body(&lowered, "Use"),
        "block\n\
         \x20 closure\n\
         \x20   let value\n\
         \x20   block\n\
         \x20     assign\n\
         \x20       field hp?\n\
         \x20         local self\n\
         \x20       call\n\
         \x20         name clampi?\n\
         \x20         local value\n\
         \x20         lit 0\n\
         \x20         lit 9\n\
         \x20 closure\n\
         \x20   block\n\
         \x20     return\n\
         \x20       field hp?\n\
         \x20         local self\n"
    );
}

#[test]
fn control_flow_lowers_to_branches_loops_and_arms() {
    let lowered = lowered(
        "scripts/use.gd",
        "extends Node\n\
         func run(x: int) -> int:\n\
         \tif x > 1:\n\t\treturn 1\n\
         \telif x is int:\n\t\treturn 2\n\
         \telse:\n\t\treturn 3\n\
         \twhile x:\n\t\tx -= 1\n\
         \tmatch x:\n\t\t1, 2:\n\t\t\tpass\n\t\tvar y when y > 3:\n\t\t\treturn y\n\
         \tvar f = func(a): return a if a else -a\n\
         \tawait f.call(1)\n\
         \treturn 0\n",
    );
    let outline = body(&lowered, "run");
    for part in [
        "  branch\n    op >\n      local x\n      lit 1\n",
        "    branch\n      op is\n",
        "  loop\n    local x\n    block\n      assign\n        local x\n        op -=\n",
        "    other arm\n      lit 1\n      lit 2\n      block\n",
        "    other arm\n      let y\n      op >\n",
        "    closure\n      let a\n      block\n        return\n          branch\n",
        "  await await\n    call\n      field call?\n        local f\n",
    ] {
        assert!(outline.contains(part), "no\n{part}in\n{outline}");
    }
}
