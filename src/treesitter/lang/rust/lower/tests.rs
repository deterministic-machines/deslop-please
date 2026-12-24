//! What Rust's lowering writes of a file: its defs and what holds each, its
//! imports, its inline modules, what `cfg` leaves out, and what a function
//! binds its locals to.

use std::path::PathBuf;

use super::*;
use crate::tree::{NodeKind, Tree};
use crate::treesitter::lowered::{Init, Scope};

fn lowered(source: &str) -> Lowered {
    let mut tree = Tree::new();
    let package = tree.child(tree.root(), NodeKind::Package, "p");
    let file = DiscoveredFile {
        abs_path: PathBuf::from("/nonexistent/deslop-rust-lower/src/lib.rs"),
        rel_path: "src/lib.rs".to_owned(),
        module_id: package,
        package_id: package,
        language: Language::Rust,
        is_test: false,
    };
    lower(&file, source, &Configuration::default())
}

/// The decls named `name`, each with its index.
fn named<'a>(lowered: &'a Lowered, name: &str) -> Vec<(usize, &'a Decl)> {
    lowered
        .decls
        .iter()
        .enumerate()
        .filter(|(_, decl)| decl.name == name)
        .collect()
}

/// The one decl named `name`, and its index.
fn decl<'a>(lowered: &'a Lowered, name: &str) -> (usize, &'a Decl) {
    let found = named(lowered, name);
    assert_eq!(found.len(), 1, "one decl `{name}`");
    found[0]
}

/// Every node of every decl's code, the files' bodies too.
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
    }
    for (_, body) in &lowered.bodies {
        go(body, &mut out);
    }
    out
}

/// The lines of the members named `member` read anywhere in the file.
fn member_lines(lowered: &Lowered, member: &str) -> Vec<u32> {
    nodes(lowered)
        .into_iter()
        .filter(|node| node.kind == Kind::Field && node.name() == member)
        .map(|node| node.line)
        .collect()
}

#[test]
fn types_and_their_fields_are_declared_with_parents() {
    let lowered = lowered(
        r#"
pub struct Queue { pub items: Vec<u32>, head: usize, marker: PhantomData<fn()> }
pub struct Pair(u32, pub i32);
pub enum State { Idle, Busy { at: u32 }, Done(u8) }
"#,
    );
    let (queue, queue_decl) = decl(&lowered, "Queue");
    assert_eq!(queue_decl.def.kind, DefKind::Type);
    assert!(queue_decl.def.exported);
    for name in ["items", "head", "marker"] {
        let (_, field) = decl(&lowered, name);
        assert_eq!(field.parent, Some(queue), "{name}");
        assert_eq!(field.def.kind, DefKind::Field, "{name}");
    }
    assert!(decl(&lowered, "items").1.def.exported);
    assert!(!decl(&lowered, "head").1.def.exported);

    let (pair, _) = decl(&lowered, "Pair");
    let tuple: Vec<&Decl> = lowered
        .decls
        .iter()
        .filter(|field| field.parent == Some(pair))
        .collect();
    assert_eq!(tuple.len(), 2, "tuple fields are numbered");
    assert_eq!((tuple[0].name.as_str(), tuple[1].name.as_str()), ("0", "1"));
    assert!(!tuple[0].def.exported);
    assert!(tuple[1].def.exported);

    let (state, _) = decl(&lowered, "State");
    let (busy, busy_decl) = decl(&lowered, "Busy");
    assert_eq!(busy_decl.def.kind, DefKind::Variant);
    assert_eq!(busy_decl.parent, Some(state));
    assert_eq!(decl(&lowered, "at").1.parent, Some(busy));
}

#[test]
fn traits_and_impls_carry_their_targets_and_receivers() {
    let lowered = lowered(
        r#"
trait Show { fn show(&self) -> String; const LIMIT: usize; }
struct Queue;
impl Show for Queue {
fn show(&self) -> String { String::new() }
const LIMIT: usize = 1;
}
impl Queue {
fn reset(&mut self) {}
fn head(&self) -> usize { 0 }
}
"#,
    );
    let impls: Vec<(usize, &Decl)> = lowered
        .decls
        .iter()
        .enumerate()
        .filter(|(_, decl)| decl.def.kind == DefKind::Impl)
        .collect();
    assert_eq!(impls.len(), 2);
    let (trait_impl, trait_decl) = impls[0];
    assert!(trait_decl.trait_impl);
    assert_eq!(
        trait_decl
            .def
            .implements
            .as_ref()
            .map(|ty| ty.name.as_str()),
        Some("Show")
    );
    assert_eq!(
        trait_decl.def.ty.as_ref().map(|ty| ty.name.as_str()),
        Some("Queue")
    );
    assert!(!impls[1].1.trait_impl);

    let receiver = |decl: &Decl| {
        let param = decl.def.params.first().filter(|param| param.receiver)?;
        param.ty.as_ref().map(|ty| ty.name.clone())
    };
    let show = named(&lowered, "show")[1].1;
    assert!(show.trait_impl);
    assert_eq!(receiver(show).as_deref(), Some("&"));
    let limit = named(&lowered, "LIMIT")[1].1;
    assert_eq!(limit.def.kind, DefKind::Constant);
    assert_eq!(limit.parent, Some(trait_impl));
    let reset = decl(&lowered, "reset").1;
    assert_eq!(receiver(reset).as_deref(), Some("&mut"));
    assert!(!reset.trait_impl);
}

#[test]
fn use_declarations_are_flattened_with_their_kinds() {
    let lowered = lowered(
        r#"
use crate::a::{self, b::C as D, e::*};
use super::x;
pub use crate::y::Z;
use crate::w as namespace;
"#,
    );
    let imports: Vec<(Vec<&str>, String)> = lowered
        .imports
        .iter()
        .map(|import| {
            let path: Vec<&str> = import.path.iter().map(String::as_str).collect();
            let kind = match &import.kind {
                ImportKind::Named { name, alias } => format!(
                    "named {name}{}",
                    alias
                        .as_ref()
                        .map(|alias| format!(" as {alias}"))
                        .unwrap_or_default()
                ),
                ImportKind::Namespace { alias } => format!("namespace {alias}"),
                ImportKind::Glob => "glob".to_owned(),
                other => panic!("unexpected Rust import kind: {other:?}"),
            };
            (path, kind)
        })
        .collect();
    assert!(imports.contains(&(vec!["crate", "a"], "namespace a".to_owned())));
    assert!(imports.contains(&(vec!["crate", "a", "b", "C"], "named C as D".to_owned())));
    assert!(imports.contains(&(vec!["crate", "a", "e"], "glob".to_owned())));
    assert!(imports.contains(&(vec!["super", "x"], "namespace x".to_owned())));
    assert!(imports.contains(&(vec!["crate", "y", "Z"], "namespace Z".to_owned())));
    assert!(imports.contains(&(vec!["crate", "w"], "named w as namespace".to_owned())));
    assert!(
        lowered
            .imports
            .iter()
            .any(|import| import.reexport && import.path == ["crate", "y", "Z"])
    );
}

#[test]
fn inline_modules_carry_scopes_and_test_names() {
    let lowered = lowered(
        r#"
mod outer {
pub fn f() {}
mod inner { pub fn g() {} }
}
mod tests { fn t() {} }
#[cfg(test)]
mod gated { fn g() {} }
"#,
    );
    let modules: Vec<(&str, Scope, bool)> = lowered
        .inline_modules
        .iter()
        .map(|module| (module.name.as_str(), module.parent, module.test))
        .collect();
    assert_eq!(modules[0], ("outer", Scope::File, false));
    assert_eq!(modules[1], ("inner", Scope::Inline(0), false));
    assert_eq!(modules[2].0, "tests");
    assert!(modules[2].2);
    assert_eq!(modules[3].0, "gated");
    assert!(modules[3].2);
    let g = named(&lowered, "g");
    assert_ne!(g[0].1.scope, Scope::File);
    assert!(decl(&lowered, "t").1.def.test);
    assert!(g[1].1.def.test);
}

#[test]
fn cfg_gates_items_and_marks_test_items_without_skipping_them() {
    let lowered = lowered(
        r#"
#[cfg(feature = "extra")]
pub fn extra() {}
#[cfg(test)]
pub fn only_tests() {}
#[test]
fn checks() { assert!(true); }
pub fn plain() {}
"#,
    );
    assert!(named(&lowered, "extra").is_empty());
    assert!(decl(&lowered, "only_tests").1.def.test);
    assert!(decl(&lowered, "checks").1.def.test);
    assert!(!decl(&lowered, "plain").1.def.test);
}

#[test]
fn a_function_binds_its_locals_to_their_values() {
    let lowered = lowered(
        r#"
struct Queue { items: Vec<u32>, head: usize }
impl Queue {
fn make() -> Queue { Queue { items: Vec::new(), head: 0 } }
}
fn plain(q: &Queue) -> usize { let head = q.head; head }
"#,
    );
    let plain = decl(&lowered, "plain").1;
    assert_eq!(plain.bindings.len(), 1);
    let head = &plain.bindings[0];
    assert_eq!(head.name, "head");
    assert!(head.declared.is_none());
    match &head.init {
        Some(Init::Value(value)) => {
            assert_eq!((value.kind, value.name()), (Kind::Field, "head"));
            assert_eq!(value.children[0].name(), "q");
        }
        other => panic!("unexpected init: {other:?}"),
    }
    let make = decl(&lowered, "make").1;
    assert!(make.bindings.is_empty());
    assert!(make.def.params.is_empty());
}

#[test]
fn a_struct_cfg_leaves_out_before_a_module_it_leaves_out_takes_its_fields() {
    let lowered = lowered(
        r#"
#[cfg(feature = "off")]
pub struct Disabled(pub u32);
#[cfg(feature = "off")]
mod disabled_mod {
    pub fn hidden() {}
}
pub struct Kept(pub u32);
"#,
    );
    assert!(named(&lowered, "Disabled").is_empty());
    assert!(named(&lowered, "hidden").is_empty());
    let fields: Vec<&Decl> = lowered
        .decls
        .iter()
        .filter(|decl| decl.def.kind == DefKind::Field)
        .collect();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].parent, Some(decl(&lowered, "Kept").0));
}

#[test]
fn types_are_written_on_what_holds_them() {
    let lowered = lowered(
        r#"
struct Holder { ring: Ring }
type Alias = crate::kinds::Kind;
const LIMIT: usize = 0;
impl Holder {
fn new(ring: &Ring) -> Option<Holder> {
    let holder = Holder { ring: Ring::new() };
    Some(holder)
}
}
"#,
    );
    let field = decl(&lowered, "ring").1;
    assert_eq!(
        field.def.ty.as_ref().map(|ty| ty.name.as_str()),
        Some("Ring")
    );
    let new = decl(&lowered, "new").1;
    let param = new.def.params[0].ty.as_ref().expect("a parameter's type");
    assert_eq!(
        (param.name.as_str(), param.args[0].name.as_str()),
        ("&", "Ring")
    );
    let alias = decl(&lowered, "Alias").1;
    assert_eq!(
        alias.def.ty.as_ref().map(|ty| ty.name.as_str()),
        Some("crate::kinds::Kind")
    );
    let named_in_new: Vec<&str> = {
        fn go<'a>(node: &'a ir::Node, out: &mut Vec<&'a str>) {
            if matches!(node.kind, Kind::Name | Kind::New) {
                out.push(node.name());
            }
            for child in &node.children {
                go(child, out);
            }
        }
        let mut out = Vec::new();
        go(new.def.body.as_ref().expect("a body"), &mut out);
        out
    };
    assert!(named_in_new.contains(&"Holder"));
    assert!(named_in_new.contains(&"Ring::new"));
}

#[test]
fn macro_arguments_are_code_at_the_lines_they_are_written_on() {
    let lowered = lowered(
        "struct Flags { names: Vec<String>, target: String }\nimpl Flags {\n    fn describe(&self) -> String {\n        format!(\"{}: {}\", self.target, self.names.join(\",\"))\n    }\n    fn empty(&self) -> Vec<String> {\n        vec![]\n    }\n}\nfn report(flags: &Flags) {\n    println!(\"{}\", flags.names.len());\n}\n",
    );
    assert_eq!(member_lines(&lowered, "names"), [4, 11]);
}

#[test]
fn a_file_reports_its_path_language_and_line_count() {
    let lowered = lowered("//! docs\n\npub fn f() {}\n\n");
    assert_eq!(lowered.path, "src/lib.rs");
    assert_eq!(lowered.language, Language::Rust);
    assert!(!lowered.test);
    assert_eq!(lowered.lines, 4);
}

#[test]
fn inner_cfg_attributes_skip_inactive_files_and_mark_test_files() {
    let skipped = lowered("#![cfg(shuttle)]\n\npub struct World { pub x: u32 }\n");
    assert!(skipped.decls.is_empty());

    let tested = lowered("#![cfg(test)]\n\npub fn helper() {}\n");
    assert!(tested.test);
    assert_eq!(tested.decls.len(), 1);
    assert!(tested.decls[0].def.test);
}

#[test]
fn a_struct_written_in_a_method_is_not_the_impl_blocks() {
    let lowered = lowered(
        r#"
pub struct HostOptions { pub control: u32 }
impl HostOptions {
    pub fn controlled(&self) {
        struct Guard { finished: bool }
        let _ = Guard { finished: true };
    }
}
"#,
    );
    let (guard, guard_decl) = decl(&lowered, "Guard");
    assert_eq!(guard_decl.parent, None);
    assert_eq!(decl(&lowered, "finished").1.parent, Some(guard));
}

#[test]
fn a_local_bound_to_a_borrow_of_an_element_keeps_what_it_borrows() {
    let lowered = lowered(
        r#"
struct State { vcpus: Vec<Vcpu> }
struct Vcpu { asked: bool }
fn touch(state: &mut State, n: usize) {
    let vcpu = &mut state.vcpus[n];
    vcpu.asked = true;
}
"#,
    );
    let bindings = &decl(&lowered, "touch").1.bindings;
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0].name, "vcpu");
    let Some(Init::Value(value)) = &bindings[0].init else {
        panic!("vcpu is bound to a value");
    };
    let mut found = Vec::new();
    fn fields<'a>(node: &'a ir::Node, out: &mut Vec<(&'a str, &'a str)>) {
        if node.kind == Kind::Field
            && let Some(base) = node.children.first()
        {
            out.push((base.name(), node.name()));
        }
        for child in &node.children {
            fields(child, out);
        }
    }
    fields(value, &mut found);
    assert_eq!(found, [("state", "vcpus")]);
}

#[test]
fn cfg_attributes_skip_inactive_statements() {
    let lowered = lowered(
        r#"
struct Parts { hardware: u32 }
impl Parts {
    fn use_it(&self) {
        #[cfg(shuttle)]
        let _ = self.hardware;
    }
}
"#,
    );
    assert!(
        member_lines(&lowered, "hardware").is_empty(),
        "a statement #[cfg(shuttle)] leaves out is left out"
    );
}

#[test]
fn patterns_and_closures_bind_locals_to_what_they_take() {
    let lowered = lowered(
        r#"
struct State { clients: Vec<Client> }
struct Client { unsent: Vec<u8> }
enum Order { Recorded(Client) }
fn check(state: &mut State, order: Order) {
    for c in &mut state.clients {
        let _ = c.unsent.len();
    }
    state.clients.retain_mut(|item| item.unsent.is_empty());
    if let Order::Recorded(rec) = order {
        let _ = rec.unsent.len();
    }
}
"#,
    );
    let bindings = &decl(&lowered, "check").1.bindings;
    assert!(bindings.iter().any(|b| b.name == "c" && b.init.is_some()));
    assert!(
        bindings
            .iter()
            .any(|b| b.name == "item" && b.init.is_some())
    );
    assert!(bindings.iter().any(|b| {
        b.name == "rec"
            && matches!(
                &b.init,
                Some(Init::VariantPayload { path, index: 0 }) if path == &["Order", "Recorded"]
            )
    }));
}

#[test]
fn a_called_parameter_or_local_is_a_local_and_a_called_function_a_name() {
    let lowered = lowered(
        r#"
fn run(each: impl Fn(u32) -> u32) -> u32 {
    let twice = |x| each(x);
    helper(twice(1))
}
"#,
    );
    let callee = |name: &str| {
        let found: Vec<_> = nodes(&lowered)
            .into_iter()
            .filter(|node| node.kind == Kind::Call)
            .filter_map(|call| call.children.first())
            .filter(|callee| callee.name() == name)
            .collect();
        assert_eq!(found.len(), 1, "one call of `{name}`");
        (found[0].kind, found[0].symbol.is_some())
    };
    assert_eq!(callee("each"), (Kind::Local, false));
    assert_eq!(callee("twice"), (Kind::Local, false));
    assert_eq!(callee("helper"), (Kind::Name, true));
}

#[test]
fn a_struct_pattern_takes_its_fields_from_the_variable_it_takes_apart_or_else_from_its_type() {
    let lowered = lowered(
        r#"
struct Inner { n: u32 }
struct Q { items: Vec<u32>, count: usize, inner: Inner, tag: u32, flag: bool }
impl Q {
fn items(&self) -> &Vec<u32> { let Self { items, .. } = self; items }
fn count(&self) -> usize { match *self { Q { count, .. } => count } }
}
fn made() -> Q { todo!() }
fn nested(q: &Q) -> u32 { let Q { inner: Inner { n }, .. } = q; *n }
fn called() -> u32 { let Q { tag: renamed, .. } = made(); renamed }
fn parameter(Q { flag, .. }: Q) -> bool { flag }
"#,
    );
    let owner = |member: &str| {
        let found: Vec<_> = nodes(&lowered)
            .into_iter()
            .filter(|node| node.kind == Kind::Field && node.name() == member)
            .collect();
        assert_eq!(found.len(), 1, "one field `{member}`");
        let owner = &found[0].children[0];
        let base = owner.children.first().unwrap_or(owner);
        (owner.kind, base.name().to_owned())
    };
    assert_eq!(owner("items"), (Kind::Local, "self".to_owned()));
    assert_eq!(owner("count"), (Kind::Deref, "self".to_owned()));
    assert_eq!(owner("inner"), (Kind::Local, "q".to_owned()));
    // A pattern inside a pattern takes a value no variable holds, and a call
    // is not run again for each field.
    assert_eq!(owner("n"), (Kind::Name, "Inner".to_owned()));
    assert_eq!(owner("tag"), (Kind::Name, "Q".to_owned()));
    assert_eq!(owner("flag"), (Kind::Name, "Q".to_owned()));
}

#[test]
fn a_struct_variant_pattern_keeps_its_variant_name_without_breaking_self_patterns() {
    let lowered = lowered(
        r#"
enum Op { Move { x: i32 } }
struct Q { items: Vec<u32> }
impl Q {
    fn items(&self) -> &Vec<u32> { let Self { items, .. } = self; items }
}
fn run(op: Op) -> i32 {
    match op { Op::Move { x } => x }
}
"#,
    );
    let all = nodes(&lowered);
    assert!(
        all.iter()
            .any(|node| node.kind == Kind::Name && node.name() == "Op::Move"),
        "expected Op::Move Name node in lowered match arm"
    );
    assert!(
        !all.iter()
            .any(|node| node.kind == Kind::Name && node.name() == "Self"),
        "Self struct destructuring must not emit a Self Name node"
    );
}
