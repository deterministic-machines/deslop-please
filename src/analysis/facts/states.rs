//! Co-tested and lockstep-assigned `Option`/`bool` field pairs, for `state-soup`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{is_test_def, strip_ref};
use crate::analysis::code::Code;
use crate::analysis::lang;
use crate::analysis::{FileId, ItemId, ItemKind, Language, Program};
use crate::ir::{self, DefKind, Form, Kind, Node, Type};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CouplingKind {
    CoTest,
    CoAssign,
}

/// Two `Option`/`bool` fields of `owner` co-tested in one branch/predicate or
/// co-assigned in one block.
#[derive(Debug, Clone)]
pub struct StatePairEvent {
    pub owner: ItemId,
    pub a: ItemId,
    pub b: ItemId,
    pub kind: CouplingKind,
    pub both_explicit: bool,
    pub file: FileId,
    pub line: u32,
}

pub(super) fn extract(
    workspace: &ir::Workspace,
    program: &Program,
    code: &Code<'_>,
) -> Vec<StatePairEvent> {
    let mut state_fields: HashMap<ItemId, ItemId> = HashMap::new();
    for (at, def) in workspace.defs.iter().enumerate() {
        let item_id = ItemId::new(at);
        if def.kind != DefKind::Field || is_test_def(program, def, item_id) {
            continue;
        }
        let Some(owner) = program.items[at].parent else {
            continue;
        };
        if program.items[owner.index()].kind != ItemKind::Type {
            continue;
        }
        let language = program.tree.node(program.items[at].owner).language;
        if def
            .ty
            .as_ref()
            .is_some_and(|ty| is_state_type(language, ty))
        {
            state_fields.insert(item_id, owner);
        }
    }
    if state_fields.is_empty() {
        return Vec::new();
    }

    let mut events = Vec::new();
    for place in code.places.iter().filter(|place| !place.test) {
        let Some(file) = place.file else { continue };
        let types = lang::types(place.language);
        let methods = lang::methods(place.language);
        for root in &place.nodes {
            lang::walk(root, &mut |node, _| match node.kind {
                Kind::Branch => {
                    if let Some(cond) = node.children.first() {
                        record_cotest(cond, file, node.line, code, &state_fields, &mut events);
                    }
                }
                Kind::Op if matches!(node.name(), "&&" | "||" | "and" | "or") => {
                    record_cotest(node, file, node.line, code, &state_fields, &mut events);
                }
                Kind::Block => {
                    record_coassign(
                        node,
                        file,
                        code,
                        &state_fields,
                        types,
                        methods.state_writes,
                        &mut events,
                    );
                }
                _ => {}
            });
        }
    }
    events
}

fn is_state_type(language: Option<Language>, ty: &Type) -> bool {
    if ty.form == Some(Form::Optional) {
        return true;
    }
    let types = lang::types(language);
    if ty.form == Some(Form::Union)
        && ty.args.iter().any(|arg| {
            let name = lang::last(&arg.name);
            types.state_lits.contains(&name) || types.state_types.contains(&name)
        })
    {
        return true;
    }
    types.state_types.contains(&lang::last(&ty.name))
}

fn record_cotest(
    expr: &Node,
    file: FileId,
    line: u32,
    code: &Code<'_>,
    state_fields: &HashMap<ItemId, ItemId>,
    out: &mut Vec<StatePairEvent>,
) {
    let mut by_owner: BTreeMap<ItemId, BTreeSet<ItemId>> = BTreeMap::new();
    lang::walk(expr, &mut |sub, _| {
        if let Some(field) = code.index.item(sub.symbol.as_deref())
            && let Some(&owner) = state_fields.get(&field)
        {
            by_owner.entry(owner).or_default().insert(field);
        }
    });
    for (owner, fields) in by_owner {
        if fields.len() < 2 {
            continue;
        }
        let list: Vec<ItemId> = fields.into_iter().collect();
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                out.push(StatePairEvent {
                    owner,
                    a: list[i],
                    b: list[j],
                    kind: CouplingKind::CoTest,
                    both_explicit: false,
                    file,
                    line,
                });
            }
        }
    }
}

fn record_coassign(
    block: &Node,
    file: FileId,
    code: &Code<'_>,
    state_fields: &HashMap<ItemId, ItemId>,
    types: &lang::Types,
    state_writes: &[&str],
    out: &mut Vec<StatePairEvent>,
) {
    let mut by_owner: BTreeMap<ItemId, BTreeMap<ItemId, bool>> = BTreeMap::new();
    for stmt in &block.children {
        match stmt.kind {
            Kind::Assign if stmt.children.len() == 2 => {
                if let Some(field) = code.index.item(stmt.children[0].symbol.as_deref())
                    && let Some(&owner) = state_fields.get(&field)
                {
                    let explicit = is_state_rhs(&stmt.children[1], types);
                    *by_owner.entry(owner).or_default().entry(field).or_default() |= explicit;
                }
            }
            Kind::Call => {
                if let Some(callee) = stmt.children.first()
                    && callee.kind == Kind::Field
                    && state_writes.contains(&callee.name())
                    && let Some(recv) = callee.children.first()
                    && let Some(field) = code.index.item(recv.symbol.as_deref())
                    && let Some(&owner) = state_fields.get(&field)
                {
                    by_owner.entry(owner).or_default().insert(field, true);
                }
            }
            _ => {}
        }
    }
    for (owner, fields) in by_owner {
        if fields.len() < 2 {
            continue;
        }
        let list: Vec<(ItemId, bool)> = fields.into_iter().collect();
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                let (a, a_exp) = list[i];
                let (b, b_exp) = list[j];
                if a_exp || b_exp {
                    out.push(StatePairEvent {
                        owner,
                        a,
                        b,
                        kind: CouplingKind::CoAssign,
                        both_explicit: a_exp && b_exp,
                        file,
                        line: block.line,
                    });
                }
            }
        }
    }
}

fn is_state_rhs(node: &Node, types: &lang::Types) -> bool {
    let cur = strip_ref(node);
    if matches!(cur.kind, Kind::Lit | Kind::Name | Kind::Local)
        && types.state_lits.contains(&lang::last(cur.name()))
    {
        return true;
    }
    cur.kind == Kind::Call
        && cur
            .children
            .first()
            .is_some_and(|c0| types.state_constructors.contains(&lang::last(c0.name())))
}
