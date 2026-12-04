//! TypeScript's rules, on what the producer writes of TypeScript.

use super::*;

fn typescript(name: &str, source: &str) -> Workspace {
    workspace(&[("package.json", r#"{"name":"app"}"#), (name, source)])
}

/// The functions written as `name`, in order.
fn functions<'w>(workspace: &'w Workspace, name: &str) -> Vec<&'w Def> {
    workspace
        .defs
        .iter()
        .filter(|def| def.name == name && def.kind == DefKind::Function)
        .collect()
}

#[test]
fn a_method_forwards_reads_or_computes() {
    let workspace = typescript(
        "src/queue.ts",
        r#"
export class Queue<T> {
  private items: Item[] = [];
  public head: number = 0;
  constructor(private ring: Ring) {}
  get size(): number { return this.items.length; }
  get inner(): Ring { return this.ring; }
  set size(v: number) { this.head = v; }
  push(item: Item): void { this.items.push(item); }
  add(item: Item): void { this.items.push(item); this.head++; }
  empty(): boolean { return this.head === 0; }
  static make(): Queue<Item> { return new Queue(); }
}
"#,
    );
    let ts = Some(Language::TypeScript);
    let push = body_of(&workspace, Language::TypeScript, "push");
    assert!(push.computes);
    let forwarding = push.forwarding.expect("push forwards");
    assert_eq!(
        (forwarding.callee.kind, forwarding.callee.name()),
        (Kind::Field, "push")
    );
    assert_eq!(field_names(&forwarding.fields), ["items"]);

    let sizes = functions(&workspace, "size");
    assert_eq!(sizes.len(), 2, "a getter and a setter");
    assert!(
        body(ts, sizes[0]).accessor.is_none(),
        "`.length` is no field of the class"
    );
    let setter = body(ts, sizes[1])
        .accessor
        .expect("the setter writes a field");
    assert!(setter.ops["head"].write);
    assert!(setter.ops["head"].lent);

    let inner = body_of(&workspace, Language::TypeScript, "inner")
        .accessor
        .expect("inner hands out a field");
    assert_eq!(inner.ops.len(), 1);
    let ring = &inner.ops["ring"];
    assert!(
        !ring.lent && !ring.write,
        "TypeScript has no borrow syntax: returning a field is a plain read"
    );

    let add = body_of(&workspace, Language::TypeScript, "add");
    assert!(add.forwarding.is_none());
    assert!(add.computes);
    assert!(
        body_of(&workspace, Language::TypeScript, "empty").computes,
        "a comparison computes"
    );
    let make = functions(&workspace, "make")[0];
    assert!(make.params.iter().all(|param| !param.receiver));
    assert!(body(ts, make).computes);
}

#[test]
fn a_function_forwards_to_a_method_of_a_parameter_or_a_function() {
    let workspace = typescript(
        "src/functions.ts",
        r#"
export function forward(q: Queue<Item>, item: Item): void { q.push(item); }
export const arrow = (x: number): number => x * 2;
const plain = function (a: string) { return helper(a); };
"#,
    );
    let forward = body_of(&workspace, Language::TypeScript, "forward");
    assert!(forward.computes);
    let forwarding = forward.forwarding.expect("forward forwards");
    assert_eq!(forwarding.callee.name(), "push");
    assert!(forwarding.fields.is_empty());
    assert_eq!(
        uses(&workspace, Language::TypeScript, "push")[0].receiver,
        Receiver::Local("q")
    );
    assert!(body_of(&workspace, Language::TypeScript, "arrow").computes);
    let plain = body_of(&workspace, Language::TypeScript, "plain");
    assert!(plain.computes);
    let forwarding = plain.forwarding.expect("plain forwards");
    assert_eq!(
        (forwarding.callee.kind, forwarding.callee.name()),
        (Kind::Name, "helper")
    );
}

#[test]
fn a_use_writes_calls_or_reads() {
    let workspace = typescript(
        "src/refs.ts",
        r#"
import * as ns from './ns';
function f(q: Queue, item: Item) {
  q.items = [];
  q.items[0] = item;
  const n = q.count;
  q.ring.push(item);
  const m = q.items.length;
  q.count++;
  delete q.cache;
  q.other();
  ns.helper();
}
"#,
    );
    use Access::*;
    let ts = Language::TypeScript;
    let items = modes(&workspace, ts, "items", false);
    assert_eq!(&items[..2], [Work, Work]);
    assert_eq!(modes(&workspace, ts, "count", false), [CopyOrRead, Work]);
    assert_eq!(modes(&workspace, ts, "cache", false), [Work]);

    let push = &uses(&workspace, ts, "push")[0];
    assert!(push.called);
    assert_eq!(push.access, Work, "push mutates a collection");
    assert!(matches!(
        &push.receiver,
        Receiver::FieldChain { base, fields }
            if **base == Receiver::Local("q") && field_names(fields) == ["ring"]
    ));

    let length = &uses(&workspace, ts, "length")[0];
    assert!(!length.called);
    assert_eq!(length.access, CopyOrRead);
    assert!(matches!(
        &length.receiver,
        Receiver::FieldChain { fields, .. } if field_names(fields) == ["items"]
    ));

    assert_eq!(modes(&workspace, ts, "other", true), [MethodCall]);
    let helper = &uses(&workspace, ts, "helper")[0];
    assert_eq!(
        helper.receiver,
        Receiver::Path,
        "a namespace's members are read from a path"
    );
}

#[test]
fn mutating_method_calls_are_work_and_other_calls_are_method_calls() {
    let workspace = typescript(
        "src/fields.ts",
        r#"
class Counter {
  private hits: number = 0;
  private ring: Ring = new Ring();
  tick(): number { return this.hits.toFixed(0); }
  advance(): void { this.ring.push(item); }
}
"#,
    );
    let ts = Language::TypeScript;
    assert!(
        body_of(&workspace, ts, "tick").computes,
        "a method call computes"
    );
    assert_eq!(modes(&workspace, ts, "toFixed", true), [Access::MethodCall]);
    assert!(body_of(&workspace, ts, "advance").computes);
    assert_eq!(modes(&workspace, ts, "push", true), [Access::Work]);
}

#[test]
fn a_component_that_maps_computes() {
    let workspace = typescript(
        "src/App.tsx",
        r#"
import React from 'react';
export function App({ items }: Props): JSX.Element {
  return <ul>{items.map((entry) => <Item key={entry.id} />)}</ul>;
}
"#,
    );
    let app = body_of(&workspace, Language::TypeScript, "App");
    assert!(app.computes, "calling items.map computes");
    assert!(app.forwarding.is_none());
    let map = &uses(&workspace, Language::TypeScript, "map")[0];
    assert!(map.called);
    assert_eq!(map.receiver, Receiver::Local("items"));
}

#[test]
fn wrapper_bodies_follow_the_shared_rule() {
    let workspace = typescript(
        "src/holder.ts",
        r#"
class Holder {
    private item: number[];
    forward(input: number) { return helper(input); }
    forward_self() { return helper(this); }
    get() { const result = this.item; return result; }
    set(input: number[]) { this.item = input; }
    reset() { this.item = []; }
    peek() { return this.item[0]; }
    nested() { const f = (x: number) => x + 1; return this.item; }
}
"#,
    );
    check_wrapper_bodies(&workspace, Language::TypeScript, "");
}
