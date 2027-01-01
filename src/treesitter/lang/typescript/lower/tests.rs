//! What TypeScript's lowering writes of a file: its imports and re-exports,
//! its declarations, what each is `of` and whether it is exported, the types
//! its signatures write, what its functions bind their locals to, and what
//! asks to be bound.

use std::path::PathBuf;

use super::*;
use crate::tree::Tree;
use crate::treesitter::lowered::{ImportKind, asks};

fn discovered(name: &str) -> DiscoveredFile {
    let module = Tree::new().root();
    DiscoveredFile {
        abs_path: PathBuf::from("/workspace").join(name),
        rel_path: name.to_owned(),
        module_id: module,
        package_id: module,
        language: Language::TypeScript,
        is_test: false,
    }
}

fn lowered(name: &str, source: &str) -> Lowered {
    let tsx = name.ends_with(".tsx");
    lower(&discovered(name), source, tsx)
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

/// Every type the decls write, and each type inside one, that asks for a
/// symbol: their names.
fn asked_types(lowered: &Lowered) -> Vec<String> {
    let mut asked = Vec::new();
    for decl in &lowered.decls {
        let def = &decl.def;
        let types = def
            .ty
            .iter()
            .chain(&def.bounds)
            .chain(def.params.iter().filter_map(|param| param.ty.as_ref()));
        for ty in types {
            for inner in ty.walk() {
                if asks(inner.symbol.as_ref()) {
                    asked.push(inner.name.clone());
                }
            }
        }
    }
    asked
}

#[test]
fn every_import_and_reexport_form_is_lowered() {
    let lowered = lowered(
        "src/imports.ts",
        r#"
import { A, B as C } from './x';
import Foo from './foo';
import * as ns from './ns';
import './side';
export { A, B as C } from './y';
export * from './z';
export * as all from './all';
const { a, b: bee } = require('./cjs');
const r2 = require('./r2');
"#,
    );
    let imports = &lowered.imports;
    let specifiers: Vec<&str> = imports
        .iter()
        .map(|import| import.specifier.as_deref().unwrap())
        .collect();
    assert_eq!(
        specifiers,
        [
            "./x", "./x", "./foo", "./ns", "./side", "./y", "./y", "./z", "./all", "./cjs",
            "./cjs", "./r2",
        ]
    );
    let named: Vec<_> = imports
        .iter()
        .filter(|import| matches!(import.kind, ImportKind::Named { .. }))
        .collect();
    assert_eq!(named.len(), 6);
    assert!(matches!(&named[0].kind, ImportKind::Named { name, alias: None } if name == "A"));
    assert!(matches!(
        &named[1].kind,
        ImportKind::Named { name, alias: Some(alias) } if name == "B" && alias == "C"
    ));
    assert!(!named[0].reexport);
    assert!(named[2].reexport && named[3].reexport);
    assert!(
        !named[4].reexport && !named[5].reexport,
        "CommonJS requires are imports"
    );
    assert!(matches!(&imports[2].kind, ImportKind::Default { alias } if alias == "Foo"));
    assert!(matches!(&imports[3].kind, ImportKind::Namespace { alias } if alias == "ns"));
    assert!(matches!(&imports[4].kind, ImportKind::SideEffect));
    assert!(matches!(&imports[7].kind, ImportKind::Glob));
    assert!(imports[7].reexport);
    assert!(matches!(&imports[8].kind, ImportKind::Namespace { alias } if alias == "all"));
    assert!(matches!(&imports[9].kind, ImportKind::Named { name, .. } if name == "a"));
    assert!(matches!(
        &imports[10].kind,
        ImportKind::Named { name, alias: Some(alias) } if name == "b" && alias == "bee"
    ));
    assert!(matches!(&imports[11].kind, ImportKind::Default { alias } if alias == "r2"));
}

#[test]
fn only_a_class_constructor_is_a_constructor() {
    let lowered = lowered(
        "src/queue.ts",
        r#"
export class Queue {
  constructor(private limit: number) {}
}
export class Ring {
  "constructor"() {}
}
export class Factory {
  static constructor(): void {}
}
export class Table {
  ["constructor"](): void {}
}
"#,
    );
    let constructors: Vec<(&str, bool)> = named(&lowered, "constructor")
        .into_iter()
        .map(|(_, decl)| {
            let parent = decl.parent.map_or("", |parent| &lowered.decls[parent].name);
            (parent, decl.def.constructor)
        })
        .collect();
    assert_eq!(
        constructors,
        [("Queue", true), ("Ring", true), ("Factory", false),]
    );
    let (table, _) = decl(&lowered, "Table");
    assert!(
        lowered
            .decls
            .iter()
            .filter(|decl| decl.parent == Some(table))
            .all(|decl| !decl.def.constructor),
        "a computed `constructor` is a method"
    );
}

#[test]
fn a_class_writes_fields_constructor_fields_accessors_and_methods() {
    let lowered = lowered(
        "src/queue.ts",
        r#"
export class Queue<T> {
  private items: Item[] = [];
  public head: number = 0;
  static count = 0;
  constructor(private ring: Ring, public name: string) {}
  get size(): number { return this.items.length; }
  set size(v: number) { this.head = v; }
  push(item: Item): void { this.items.push(item); }
  peek(): Item | undefined { return this.items[0]; }
  static make(): Queue<Item> { return new Queue(); }
}
"#,
    );
    let (queue, queue_decl) = decl(&lowered, "Queue");
    assert_eq!(queue_decl.def.kind, DefKind::Type);
    assert!(queue_decl.def.exported);
    assert_eq!(queue_decl.parent, None);

    let field = |name: &str| {
        let (_, found) = decl(&lowered, name);
        assert_eq!(found.def.kind, DefKind::Field, "`{name}` is a field");
        assert_eq!(found.parent, Some(queue), "`{name}` is of the class");
        found.def.ty.as_ref().map(written)
    };
    assert_eq!(field("items").as_deref(), Some("[][Item]"));
    assert_eq!(field("head").as_deref(), Some("number"));
    assert_eq!(field("count"), None);
    assert_eq!(
        field("ring").as_deref(),
        Some("Ring"),
        "a constructor field"
    );
    assert_eq!(field("name").as_deref(), Some("string"));

    let (_, push) = decl(&lowered, "push");
    assert_eq!(push.def.kind, DefKind::Function);
    assert_eq!(push.parent, Some(queue));
    assert!(push.def.params[0].receiver, "a method takes `this`");
    assert_eq!(push.def.params[1].name, "item");

    let (_, make) = decl(&lowered, "make");
    assert!(
        make.def.params.iter().all(|param| !param.receiver),
        "a static method takes no receiver"
    );

    let sizes = named(&lowered, "size");
    assert_eq!(sizes.len(), 2, "a getter and a setter");
    assert!(sizes.iter().all(|(_, size)| size.def.params[0].receiver));

    let (_, peek) = decl(&lowered, "peek");
    assert_eq!(
        peek.def.ty.as_ref().map(written).as_deref(),
        Some("|[Item, undefined]")
    );
}

#[test]
fn delete_wraps_an_assignment_without_a_value() {
    let lowered = lowered("src/f.ts", "function f(x) { return delete x.y; }");
    let (_, function) = decl(&lowered, "f");
    let body = function.def.body.as_ref().unwrap();
    let result = &body.children[0].children[0];
    assert_eq!((result.kind, result.name()), (Kind::Op, "delete"));
    let [assignment] = result.children.as_slice() else {
        panic!("expected the effect of {result:?}");
    };
    assert_eq!(
        (assignment.kind, assignment.name()),
        (Kind::Assign, "delete")
    );
    let [target] = assignment.children.as_slice() else {
        panic!("expected one place in {assignment:?}");
    };
    assert_eq!((target.kind, target.name()), (Kind::Field, "y"));
    assert_eq!(target.children[0].name(), "x");
}

#[test]
fn a_template_literal_holds_its_expressions() {
    let lowered = lowered("src/f.ts", "function f(x, y) { return `${x} ${y}`; }");
    let (_, function) = decl(&lowered, "f");
    let body = function.def.body.as_ref().unwrap();
    let string = &body.children[0].children[0];
    assert_eq!((string.kind, string.name()), (Kind::Lit, "`{} {}`"));
    let names: Vec<_> = string.children.iter().map(ir::Node::name).collect();
    assert_eq!(names, ["x", "y"]);
}

#[test]
fn interfaces_type_aliases_and_enums_are_types_and_members_variants() {
    let lowered = lowered(
        "src/kinds.ts",
        r#"
export interface Shape extends Base {
  readonly kind: string;
  area(): number;
}
export type Alias<T> = { value: T } | null;
export enum Color { Red = 1, Green, Blue }
"#,
    );
    let (_, shape) = decl(&lowered, "Shape");
    assert_eq!(shape.def.kind, DefKind::Type);
    assert!(shape.def.exported);
    assert!(
        shape.def.bounds.iter().any(|bound| bound.name == "Base"),
        "what an interface extends is a bound"
    );
    assert_eq!(decl(&lowered, "Alias").1.def.kind, DefKind::Type);
    let (color, color_decl) = decl(&lowered, "Color");
    assert_eq!(color_decl.def.kind, DefKind::Type);
    let variants: Vec<&str> = lowered
        .decls
        .iter()
        .filter(|decl| decl.def.kind == DefKind::Variant)
        .map(|decl| decl.name.as_str())
        .collect();
    assert_eq!(variants, ["Red", "Green", "Blue"]);
    assert!(
        lowered
            .decls
            .iter()
            .filter(|decl| decl.def.kind == DefKind::Variant)
            .all(|decl| decl.parent == Some(color))
    );
}

#[test]
fn functions_and_function_constants_carry_signatures() {
    let lowered = lowered(
        "src/functions.ts",
        r#"
export function forward(q: Queue<Item>, item: Item): void { q.push(item); }
export const arrow = (x: number): number => x * 2;
const plain = function (a: string) { return helper(a); };
const value = 3;
"#,
    );
    let (_, forward) = decl(&lowered, "forward");
    assert_eq!(forward.def.kind, DefKind::Function);
    assert!(forward.def.exported);
    let params: Vec<(&str, Option<String>, bool)> = forward
        .def
        .params
        .iter()
        .map(|param| {
            (
                param.name.as_str(),
                param.ty.as_ref().map(written),
                param.receiver,
            )
        })
        .collect();
    assert_eq!(
        params,
        [
            ("q", Some("Queue[Item]".to_owned()), false),
            ("item", Some("Item".to_owned()), false),
        ]
    );
    let (_, arrow) = decl(&lowered, "arrow");
    assert_eq!(
        arrow.def.kind,
        DefKind::Function,
        "a const bound to a function"
    );
    assert!(arrow.def.exported);
    assert_eq!(
        arrow.def.ty.as_ref().map(written).as_deref(),
        Some("number")
    );
    assert_eq!(decl(&lowered, "plain").1.def.kind, DefKind::Function);
    let (_, value) = decl(&lowered, "value");
    assert_eq!(value.def.kind, DefKind::Constant);
    assert!(
        value.def.body.is_none(),
        "a constant's value is the module's code"
    );
}

#[test]
fn a_type_query_keeps_each_member_of_its_path() {
    let lowered = lowered("src/query.ts", "type Value = typeof obj.property.value;");
    let ty = decl(&lowered, "Value").1.def.ty.as_ref().unwrap();
    let value = ty.query.as_ref().expect("the expression queried");
    assert_eq!((value.kind, value.name()), (Kind::Field, "value"));
    let property = &value.children[0];
    assert_eq!((property.kind, property.name()), (Kind::Field, "property"));
    let object = &property.children[0];
    assert_eq!((object.kind, object.name()), (Kind::Name, "obj"));
}

#[test]
fn locals_are_bound_to_their_types_and_values() {
    let lowered = lowered(
        "src/locals.ts",
        r#"
function f(q: Queue, item: Item) {
  const a: number = 1;
  let b = new Queue<Item>();
  const c = make();
  const d = q.items;
  const e = b;
}
"#,
    );
    let (_, f) = decl(&lowered, "f");
    let names: Vec<&str> = f
        .bindings
        .iter()
        .map(|binding| binding.name.as_str())
        .collect();
    assert_eq!(names, ["a", "b", "c", "d", "e"]);
    assert_eq!(
        f.bindings[0].declared.as_ref().map(written).as_deref(),
        Some("number")
    );
    let value = |index: usize| match &f.bindings[index].init {
        Some(Init::Value(node)) => node,
        other => panic!("binding {index} has no value: {other:?}"),
    };
    let new = value(1);
    assert_eq!(new.kind, Kind::Call);
    assert_eq!(
        (new.children[0].kind, new.children[0].name()),
        (Kind::Other, "new")
    );
    let call = value(2);
    assert_eq!(
        (call.kind, call.children[0].kind, call.children[0].name()),
        (Kind::Call, Kind::Name, "make")
    );
    let chain = value(3);
    assert_eq!((chain.kind, chain.name()), (Kind::Field, "items"));
    assert_eq!(
        (chain.children[0].kind, chain.children[0].name()),
        (Kind::Local, "q")
    );
    assert_eq!((value(4).kind, value(4).name()), (Kind::Local, "b"));
}

#[test]
fn tsx_components_parse_with_the_tsx_grammar() {
    let lowered = lowered(
        "src/App.tsx",
        r#"
import React from 'react';
import { Item } from './item';
export function App({ items }: Props): JSX.Element {
  return <ul>{items.map((entry) => <Item key={entry.id} />)}</ul>;
}
export const Header = () => <h1>Hi</h1>;
"#,
    );
    let (_, app) = decl(&lowered, "App");
    assert_eq!(app.def.kind, DefKind::Function);
    assert!(app.def.exported);
    assert!(!app.default_export);
    let (_, header) = decl(&lowered, "Header");
    assert_eq!(header.def.kind, DefKind::Function);
    assert!(header.def.exported);
}

#[test]
fn default_exports_mark_the_declaration() {
    let lowered = lowered(
        "src/default.ts",
        "export default class Service { run(): void {} }\nexport default function boot(): void {}",
    );
    let (_, service) = decl(&lowered, "Service");
    assert!(service.def.exported);
    assert!(service.default_export);
    assert!(decl(&lowered, "boot").1.default_export);
}

#[test]
fn exporting_a_local_name_marks_its_declaration() {
    let lowered = lowered(
        "src/reexport.ts",
        r#"
const boot = () => 1;
class Hidden {}
export { boot as default, Hidden };
"#,
    );
    let (_, boot) = decl(&lowered, "boot");
    assert!(boot.def.exported);
    assert!(boot.default_export);
    let (_, hidden) = decl(&lowered, "Hidden");
    assert!(hidden.def.exported);
    assert!(!hidden.default_export);
}

#[test]
fn signature_types_keep_array_shorthand_and_primitives() {
    let lowered = lowered(
        "src/getters.ts",
        r#"
class Store {
  private items: number[] = [];
  private head: number = 0;
  get all(): number[] { return this.items; }
  set headValue(v: number) { this.head = v; }
}"#,
    );
    let (_, all) = decl(&lowered, "all");
    assert_eq!(
        all.def.ty.as_ref().map(written).as_deref(),
        Some("[][number]")
    );
    let (_, setter) = decl(&lowered, "headValue");
    let parameter = setter.def.params.iter().find(|param| !param.receiver);
    assert_eq!(
        parameter
            .and_then(|param| param.ty.as_ref())
            .map(written)
            .as_deref(),
        Some("number")
    );
}

#[test]
fn types_written_in_signatures_ask_to_be_bound() {
    let lowered = lowered(
        "src/types.ts",
        r#"
import { Queue } from './queue';
export function drain(q: Queue<Item>): Ring { return q.items[0]; }
"#,
    );
    let asked = asked_types(&lowered);
    for name in ["Queue", "Item", "Ring"] {
        assert!(
            asked.iter().any(|asked| asked == name),
            "{name} in {asked:?}"
        );
    }
}

#[test]
fn line_counts_and_file_identity_are_reported() {
    let lowered = lowered("src/lines.ts", "const a = 1;\nconst b = 2;\n");
    assert_eq!(lowered.path, "src/lines.ts");
    assert_eq!(lowered.language, Language::TypeScript);
    assert_eq!(lowered.lines, 2);
    assert_eq!(lowered.decls.len(), 2);
}
