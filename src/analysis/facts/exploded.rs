//! Call sites that unpack 4+ fields of one local into separate arguments, for `exploded-call`.

use std::collections::{BTreeMap, BTreeSet};

use super::unwrap_return_type;
use crate::analysis::access::Methods;
use crate::analysis::code::{Code, Place};
use crate::analysis::lang;
use crate::analysis::{FileId, ItemId, ItemKind, NodeId, Program};
use crate::ir::{Kind, Node};

/// A call site passing 4+ distinct non-numeric fields of one non-`self`/`this`
/// local to a non-constructor workspace function.
#[derive(Debug, Clone)]
pub struct ExplodedCallFact {
    pub caller: Option<ItemId>,
    pub module: NodeId,
    pub callee: ItemId,
    pub file: FileId,
    pub line: u32,
    pub local: String,
    pub fields: Vec<String>,
}

pub(super) fn extract(program: &Program, code: &Code<'_>) -> Vec<ExplodedCallFact> {
    let mut facts = Vec::new();
    for place in code.places.iter().filter(|place| !place.test) {
        let Some(file) = place.file else { continue };
        let methods = lang::methods(place.language);
        for root in &place.nodes {
            lang::walk(root, &mut |node, _| {
                if node.kind == Kind::Call {
                    check_call(node, place, file, program, code, methods, &mut facts);
                }
            });
        }
    }
    facts
}

fn check_call(
    node: &Node,
    place: &Place<'_>,
    file: FileId,
    program: &Program,
    code: &Code<'_>,
    methods: &Methods,
    out: &mut Vec<ExplodedCallFact>,
) {
    if node.children.len() < 5 {
        return;
    }
    let Some(callee) = code.index.item(node.children[0].symbol.as_deref()) else {
        return;
    };
    let callee_item = &program.items[callee.index()];
    if callee_item.kind != ItemKind::Function || is_constructor(callee, program, code) {
        return;
    }
    let mut by_local: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for arg in &node.children[1..] {
        let cur = peel_arg(arg, methods);
        if cur.kind == Kind::Field
            && let Some(base) = cur.children.first()
            && base.kind == Kind::Local
            && !matches!(base.name(), "self" | "this")
        {
            let fname = cur.name();
            if !fname.is_empty() && !fname.chars().all(|c| c.is_ascii_digit()) {
                by_local.entry(base.name()).or_default().insert(fname);
            }
        }
    }
    for (local, fields) in by_local {
        if fields.len() >= 4 {
            out.push(ExplodedCallFact {
                caller: place.holder,
                module: place.from,
                callee,
                file,
                line: node.line,
                local: local.to_owned(),
                fields: fields.into_iter().map(str::to_owned).collect(),
            });
        }
    }
}

/// Whether `callee` constructs its owning type: either flagged as a constructor
/// by the frontend or a static associated function returning `Self`/its owner.
fn is_constructor(callee: ItemId, program: &Program, code: &Code<'_>) -> bool {
    let item = &program.items[callee.index()];
    if item.constructor {
        return true;
    }
    let Some(owner) = item.parent else {
        return false;
    };
    if program.items[owner.index()].kind != ItemKind::Type || item.takes_self {
        return false;
    }
    code.index
        .def(callee)
        .ty
        .as_ref()
        .and_then(unwrap_return_type)
        .is_some_and(|ret| {
            code.index.item(ret.symbol.as_deref()) == Some(owner) || lang::last(&ret.name) == "Self"
        })
}

fn peel_arg<'a>(mut node: &'a Node, methods: &Methods) -> &'a Node {
    for _ in 0..4 {
        if matches!(node.kind, Kind::Ref | Kind::Deref)
            && let Some(inner) = node.children.first()
        {
            node = inner;
        } else if node.kind == Kind::Call
            && node.children.len() == 1
            && let Some(callee) = node.children.first()
            && callee.kind == Kind::Field
            && (methods.copies.contains(&callee.name()) || methods.borrows.contains(&callee.name()))
            && let Some(recv) = callee.children.first()
        {
            node = recv;
        } else {
            break;
        }
    }
    node
}
