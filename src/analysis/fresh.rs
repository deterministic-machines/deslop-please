//! Go's constructors: the locals a function makes a new value of its
//! package's type in and returns, through which it fills that value.
//!
//! A function of a package, not a method, that returns a type of its own
//! package, written without a package, is a constructor of that type when
//! every value it returns in that place is `nil`, a new value of the type
//! (`T{..}`, `&T{..}`, `new(T)`), what another constructor of the type
//! returns there, or a local bound once to one of those and never written
//! or lent again. Its fields reached through such a local are being made,
//! not leaked.

use std::collections::HashMap;

use super::items::Index;
use super::{ItemId, ItemKind, Language, NodeId, Program};
use crate::ir::{Def, DefKind, Kind, Node, Type};

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq)]
enum Made {
    /// A new value of the type of this name.
    New(String),
    /// Result `index` of the function of this name.
    Call {
        function: String,
        index: usize,
    },
    Nil,
    /// The value of the local of this name.
    Local(String),
    Other,
}

/// How a function makes what it returns.
struct Making {
    /// For each result, the type it returns when that is one of the package's.
    results: Vec<Option<String>>,
    /// For each `return`, what it gives back for each result.
    returns: Vec<Vec<Made>>,
    /// What each local is bound to, when it is bound once.
    locals: HashMap<String, Made>,
}

struct Candidate {
    ty: ItemId,
    callees: Vec<(ItemId, usize)>,
    locals: Vec<String>,
}

/// For each constructor and local of it that holds what it makes, the type
/// it makes.
pub(super) fn locals(program: &Program, index: &Index<'_>) -> HashMap<(ItemId, String), ItemId> {
    let mut declared: HashMap<(NodeId, &str), ItemId> = HashMap::new();
    for (at, item) in program.items.iter().enumerate() {
        if item.module.is_none() && item.parent.is_none() {
            declared.insert((item.owner, item.name.as_str()), ItemId::new(at));
        }
    }
    let find = |module: NodeId, name: &str, kind: ItemKind| {
        let item = *declared.get(&(module, name))?;
        (program.items[item.index()].kind == kind).then_some(item)
    };
    let mut pending = Vec::new();
    for (at, def) in index.defs.iter().enumerate() {
        let item = ItemId::new(at);
        let owner = program.items[at].owner;
        if program.tree.node(owner).language != Some(Language::Go) {
            continue;
        }
        let Some(making) = making(def) else { continue };
        for (place, name) in making.results.iter().enumerate() {
            let Some(name) = name else { continue };
            if let Some(candidate) =
                candidate(&making, place, name, |name, kind| find(owner, name, kind))
            {
                pending.push(((item, place), candidate));
            }
        }
    }
    let mut proven: HashMap<(ItemId, usize), ItemId> = HashMap::new();
    let mut fresh = HashMap::new();
    loop {
        let before = pending.len();
        pending.retain(|(result, candidate): &((ItemId, usize), Candidate)| {
            if !candidate
                .callees
                .iter()
                .all(|callee| proven.get(callee) == Some(&candidate.ty))
            {
                return true;
            }
            proven.insert(*result, candidate.ty);
            for local in &candidate.locals {
                fresh.insert((result.0, local.clone()), candidate.ty);
            }
            false
        });
        if pending.len() == before {
            return fresh;
        }
    }
}

fn candidate(
    making: &Making,
    place: usize,
    name: &str,
    find: impl Fn(&str, ItemKind) -> Option<ItemId>,
) -> Option<Candidate> {
    let ty = find(name, ItemKind::Type)?;
    let mut candidate = Candidate {
        ty,
        callees: Vec::new(),
        locals: Vec::new(),
    };
    let mut has_value = false;
    for values in &making.returns {
        let origin = match values.get(place)? {
            Made::Nil => continue,
            Made::Local(local) => {
                candidate.locals.push(local.clone());
                making.locals.get(local)?
            }
            value => value,
        };
        match origin {
            Made::New(created) if created == name => {}
            Made::Call { function, index } => candidate
                .callees
                .push((find(function, ItemKind::Function)?, *index)),
            _ => return None,
        }
        has_value = true;
    }
    has_value.then_some(candidate)
}

/// How a function of a package makes what it returns, when one of its
/// results is a type written without a package.
fn making(def: &Def) -> Option<Making> {
    if def.kind != DefKind::Function || def.params.first().is_some_and(|param| param.receiver) {
        return None;
    }
    let (ty, body) = (def.ty.as_ref()?, def.body.as_ref()?);
    let results: Vec<Option<String>> = match ty.name.as_str() {
        "()" => ty.args.iter().map(local_type_name).collect(),
        _ => vec![local_type_name(ty)],
    };
    if results.iter().all(Option::is_none) {
        return None;
    }
    let mut returns = Vec::new();
    outside_closures(body, &mut |node| {
        if node.kind == Kind::Return {
            returns.push(returned(node, results.len()));
        }
    });
    let mut locals: HashMap<String, Made> = HashMap::new();
    bindings(body, None, &mut |name, made| {
        let entry = locals.entry(name.to_owned());
        match entry {
            std::collections::hash_map::Entry::Occupied(mut seen) => {
                seen.insert(Made::Other);
            }
            std::collections::hash_map::Entry::Vacant(free) => {
                free.insert(made);
            }
        }
    });
    locals.retain(|_, made| matches!(made, Made::New(_) | Made::Call { .. }));
    Some(Making {
        results,
        returns,
        locals,
    })
}

/// `T` for a type written without a package as `T`, `*T`, `T[K]` or `*T[K]`.
fn local_type_name(ty: &Type) -> Option<String> {
    let ty = match ty.name.as_str() {
        "*" => ty.args.first()?,
        _ => ty,
    };
    plain(&ty.name)
}

/// `name`, when it is an identifier.
fn plain(name: &str) -> Option<String> {
    let identifier = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    let built = matches!(name, "map" | "chan" | "fn" | "struct" | "interface");
    (identifier && !built).then(|| name.to_owned())
}

/// The name of the type a node of code writes: `T`, `*T`, `T[K]`.
fn written_type_name(node: &Node) -> Option<String> {
    match node.kind {
        Kind::Name => plain(node.name()),
        Kind::Other if node.name() == "*" => {
            let inner = node.children.first()?;
            (inner.kind == Kind::Name)
                .then(|| plain(inner.name()))
                .flatten()
        }
        _ => None,
    }
}

/// What a `return` gives back for each of `results` results.
fn returned(node: &Node, results: usize) -> Vec<Made> {
    let values: Vec<&Node> = match node.children.first() {
        None => Vec::new(),
        Some(list) if list.kind == Kind::Other && list.name() == "," => {
            list.children.iter().collect()
        }
        Some(value) => vec![value],
    };
    match values.as_slice() {
        [call] if results > 1 && call.kind == Kind::Call => {
            (0..results).map(|index| call_result(call, index)).collect()
        }
        values => values.iter().map(|value| made(value)).collect(),
    }
}

fn made(node: &Node) -> Made {
    match node.kind {
        Kind::Other if node.name() == "()" => node.children.first().map_or(Made::Other, made),
        Kind::Ref => match node.children.first() {
            Some(inner) if inner.kind == Kind::New => made(inner),
            _ => Made::Other,
        },
        Kind::New => plain(node.name()).map_or(Made::Other, Made::New),
        Kind::Call => call_result(node, 0),
        Kind::Lit if node.name() == "nil" => Made::Nil,
        Kind::Local => Made::Local(node.name().to_owned()),
        _ => Made::Other,
    }
}

/// What result `index` of a call is: `new(T)`, or a function named without
/// a package.
fn call_result(call: &Node, index: usize) -> Made {
    let Some(callee) = call
        .children
        .first()
        .filter(|callee| callee.kind == Kind::Name)
    else {
        return Made::Other;
    };
    let Some(function) = plain(callee.name()) else {
        return Made::Other;
    };
    if function == "new" {
        return call
            .children
            .get(1)
            .and_then(written_type_name)
            .filter(|_| index == 0)
            .map_or(Made::Other, Made::New);
    }
    Made::Call { function, index }
}

/// Each node of `node` outside the functions written in it.
fn outside_closures(node: &Node, visit: &mut impl FnMut(&Node)) {
    visit(node);
    if node.kind != Kind::Closure {
        for child in &node.children {
            outside_closures(child, visit);
        }
    }
}

/// Each time code binds a local or writes it again: a `let` of a block
/// with what it is bound to, and as `Other` a local assigned to, a target of
/// a `range`, or one whose address is taken.
fn bindings(node: &Node, parent: Option<&Node>, found: &mut impl FnMut(&str, Made)) {
    match node.kind {
        Kind::Let if parent.is_some_and(|parent| parent.kind == Kind::Block) => {
            found(node.name(), node.children.first().map_or(Made::Other, made));
        }
        Kind::Other if node.name() == "let" && parent.is_some_and(|p| p.kind == Kind::Block) => {
            let values: Vec<&Node> = node
                .children
                .iter()
                .filter(|child| child.kind != Kind::Let)
                .collect();
            let names = node.children.iter().filter(|child| child.kind == Kind::Let);
            for (index, name) in names.enumerate() {
                let made = match values.as_slice() {
                    [call] if call.kind == Kind::Call => call_result(call, index),
                    _ => Made::Other,
                };
                found(name.name(), made);
            }
        }
        Kind::Assign => {
            if let Some(target) = node.children.first() {
                written(target, found);
            }
        }
        Kind::Other if node.name() == "=" => {
            for target in &node.children {
                written(target, found);
            }
        }
        Kind::Ref => {
            if let Some(target) = node.children.first() {
                let mut target = target;
                while target.kind == Kind::Other && target.name() == "()" {
                    match target.children.first() {
                        Some(inner) => target = inner,
                        None => break,
                    }
                }
                if target.kind == Kind::Local {
                    found(target.name(), Made::Other);
                }
            }
        }
        _ => {}
    }
    for child in &node.children {
        bindings(child, Some(node), found);
    }
}

/// The locals a write's target writes: a local, or each of a list.
fn written(target: &Node, found: &mut impl FnMut(&str, Made)) {
    match target.kind {
        Kind::Local => found(target.name(), Made::Other),
        Kind::Other if matches!(target.name(), "," | "()") => {
            for part in &target.children {
                written(part, found);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{Made, making};
    use crate::analysis::tests::workspace;
    use crate::ir::Workspace;

    fn go(source: &str) -> Workspace {
        workspace(&[
            ("go.mod", "module example.com/shop\n\ngo 1.22\n"),
            ("queue/queue.go", source),
        ])
    }

    fn made(workspace: &Workspace, name: &str) -> Option<super::Making> {
        let def = workspace
            .defs
            .iter()
            .find(|def| def.name == name)
            .unwrap_or_else(|| panic!("no def `{name}`"));
        making(def)
    }

    #[test]
    fn what_a_function_returns_follows_go_return_positions() {
        let workspace = go(r#"
package queue

type Queue struct{}

func wrapped() (q *Queue, err error) { return newQueue() }

func withClosure(existing *Queue) *Queue {
    q := new(Queue)
    _ = func() *Queue { return existing }
    return q
}

func batch() []*Queue { return nil }

func (q *Queue) clone() *Queue { return q }
"#);
        let result = |index| Made::Call {
            function: "newQueue".into(),
            index,
        };
        let wrapped = made(&workspace, "wrapped").expect("wrapped returns a Queue");
        assert_eq!(wrapped.returns, [vec![result(0), result(1)]]);
        let closure = made(&workspace, "withClosure").expect("withClosure returns a Queue");
        assert_eq!(closure.locals.get("q"), Some(&Made::New("Queue".into())));
        assert_eq!(closure.returns, [vec![Made::Local("q".into())]]);
        assert!(made(&workspace, "batch").is_none());
        assert!(made(&workspace, "Queue::clone").is_none());
    }

    #[test]
    fn a_local_that_can_be_replaced_cannot_prove_a_fresh_result() {
        for statement in [
            "b = existing",
            "b, n := existing, 1; _ = n",
            "replace(&b, existing)",
        ] {
            let workspace = go(&format!(
                "package queue\n\ntype Body struct{{}}\n\nfunc build(existing *Body) *Body {{ b := new(Body); {statement}; return b }}\n"
            ));
            let making = made(&workspace, "build").expect("build returns a Body");
            assert!(making.locals.is_empty(), "{statement}");
        }
    }

    #[test]
    fn what_a_call_returns_respects_local_scope() {
        let workspace = go(r#"
package queue

type Queue struct{}

func build(existing *Queue) *Queue {
    if makeQueue := func() *Queue { return existing }; existing != nil {
        return makeQueue()
    }
    return makeQueue()
}
"#);
        let making = made(&workspace, "build").expect("build returns a Queue");
        assert_eq!(
            making.returns,
            [
                vec![Made::Other],
                vec![Made::Call {
                    function: "makeQueue".into(),
                    index: 0
                }]
            ]
        );
    }
}
