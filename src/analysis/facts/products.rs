//! Co-keyed parallel map and fixed-array field accesses, for `split-product`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::is_test_def;
use crate::analysis::access::Methods;
use crate::analysis::code::Code;
use crate::analysis::lang;
use crate::analysis::{FileId, ItemId, ItemKind, Language, Program};
use crate::ir::{self, DefKind, Form, Kind, Node, Type};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContainerKind {
    Map,
    Array,
}

/// Three or more map or array fields of `owner` indexed on the same receiver
/// with the same key expression inside one non-exclusive scope.
#[derive(Debug, Clone)]
pub struct CoKeyedGroupFact {
    pub owner: ItemId,
    pub kind: ContainerKind,
    pub key_or_len: String,
    pub fields: Vec<ItemId>,
    pub file: FileId,
    pub line: u32,
}

type CoKeyedKey = (ItemId, String, ContainerKind, String, String);
type CoKeyedMap = BTreeMap<CoKeyedKey, (u32, BTreeSet<ItemId>)>;

pub(super) fn extract(
    workspace: &ir::Workspace,
    program: &Program,
    code: &Code<'_>,
) -> Vec<CoKeyedGroupFact> {
    let mut containers: HashMap<ItemId, (ItemId, ContainerKind, String)> = HashMap::new();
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
        if let Some(ty) = &def.ty
            && let Some((kind, key_or_len)) = container_shape(language, ty)
        {
            containers.insert(item_id, (owner, kind, key_or_len));
        }
    }
    if containers.is_empty() {
        return Vec::new();
    }

    let mut groups = Vec::new();
    for place in code.places.iter().filter(|place| !place.test) {
        let Some(file) = place.file else { continue };
        let methods = lang::methods(place.language);
        for root in &place.nodes {
            collect_scope(
                std::slice::from_ref(root),
                file,
                code,
                &containers,
                methods,
                &mut groups,
            );
        }
    }
    groups
}

/// Collect co-keyed container accesses within one non-exclusive scope:
/// straight-line statements and non-exiting single-arm `if`s share a bucket,
/// while loops, closures, multi-arm `match`/`if-else` branches, and early-return
/// fallback guards recurse into isolated buckets.
fn collect_scope(
    nodes: &[Node],
    file: FileId,
    code: &Code<'_>,
    containers: &HashMap<ItemId, (ItemId, ContainerKind, String)>,
    methods: &Methods,
    groups: &mut Vec<CoKeyedGroupFact>,
) {
    let mut co_keyed: CoKeyedMap = BTreeMap::new();
    for node in nodes {
        walk_non_exclusive(node, file, code, containers, methods, &mut co_keyed, groups);
    }
    for ((owner, _recv, kind, key_or_len, _key), (line, fields)) in co_keyed {
        if fields.len() >= 3 {
            groups.push(CoKeyedGroupFact {
                owner,
                kind,
                key_or_len,
                fields: fields.into_iter().collect(),
                file,
                line,
            });
        }
    }
}

fn walk_non_exclusive(
    node: &Node,
    file: FileId,
    code: &Code<'_>,
    containers: &HashMap<ItemId, (ItemId, ContainerKind, String)>,
    methods: &Methods,
    co_keyed: &mut CoKeyedMap,
    groups: &mut Vec<CoKeyedGroupFact>,
) {
    match node.kind {
        Kind::Loop => {
            for child in &node.children {
                collect_scope(
                    std::slice::from_ref(child),
                    file,
                    code,
                    containers,
                    methods,
                    groups,
                );
            }
            return;
        }
        Kind::Closure => {
            collect_scope(&node.children, file, code, containers, methods, groups);
            return;
        }
        Kind::Branch if node.children.len() >= 3 => {
            // Evaluate condition/scrutinee in the current bucket, then isolate
            // each mutually exclusive branch arm into its own scope.
            walk_non_exclusive(
                &node.children[0],
                file,
                code,
                containers,
                methods,
                co_keyed,
                groups,
            );
            for arm in &node.children[1..] {
                collect_scope(
                    std::slice::from_ref(arm),
                    file,
                    code,
                    containers,
                    methods,
                    groups,
                );
            }
            return;
        }
        Kind::Branch if node.children.len() == 2 && always_exits(&node.children[1]) => {
            // An early-return guard (`if let Some(x) = m.get(k) { return x; }`)
            // is mutually exclusive with following fallback probes, while any
            // co-keyed accesses inside the guard itself stay grouped together.
            collect_scope(&node.children, file, code, containers, methods, groups);
            return;
        }
        Kind::Call => record_map_call(node, code, containers, methods, co_keyed),
        Kind::Index => record_index(node, code, containers, methods, co_keyed),
        _ => {}
    }
    for child in &node.children {
        walk_non_exclusive(child, file, code, containers, methods, co_keyed, groups);
    }
}

fn always_exits(node: &Node) -> bool {
    match node.kind {
        Kind::Return => true,
        Kind::Block => node.children.last().is_some_and(always_exits),
        _ => false,
    }
}

fn container_shape(language: Option<Language>, ty: &Type) -> Option<(ContainerKind, String)> {
    if ty.form == Some(Form::Map) {
        let key = ty.args.first().and_then(lang::type_key)?;
        return Some((ContainerKind::Map, key));
    }
    let types = lang::types(language);
    if types.maps.contains(&lang::last(&ty.name)) && ty.args.len() >= 2 {
        let key = lang::type_key(&ty.args[0])?;
        return Some((ContainerKind::Map, key));
    }
    if ty.form == Some(Form::Array) && ty.args.len() >= 2 {
        let len_parts: Vec<String> = ty.args[1..].iter().filter_map(lang::type_key).collect();
        if !len_parts.is_empty() {
            return Some((ContainerKind::Array, len_parts.join(",")));
        }
    }
    None
}

fn record_map_call(
    node: &Node,
    code: &Code<'_>,
    containers: &HashMap<ItemId, (ItemId, ContainerKind, String)>,
    methods: &Methods,
    co_keyed: &mut CoKeyedMap,
) {
    if node.children.len() < 2 {
        return;
    }
    let callee = &node.children[0];
    if callee.kind != Kind::Field || !methods.map_keys.contains(&callee.name()) {
        return;
    }
    let Some(recv) = callee.children.first() else {
        return;
    };
    let Some(field) = code.index.item(recv.symbol.as_deref()) else {
        return;
    };
    let Some((owner, kind, key_or_len)) = containers.get(&field) else {
        return;
    };
    if *kind != ContainerKind::Map {
        return;
    }
    let Some(recv_expr) = extract_recv_expr(recv) else {
        return;
    };
    let Some(key_expr) = extract_key_expr(&node.children[1], methods) else {
        return;
    };
    co_keyed
        .entry((*owner, recv_expr, *kind, key_or_len.clone(), key_expr))
        .or_insert_with(|| (node.line, BTreeSet::new()))
        .1
        .insert(field);
}

fn record_index(
    node: &Node,
    code: &Code<'_>,
    containers: &HashMap<ItemId, (ItemId, ContainerKind, String)>,
    methods: &Methods,
    co_keyed: &mut CoKeyedMap,
) {
    if node.children.len() < 2 {
        return;
    }
    let Some(field) = code.index.item(node.children[0].symbol.as_deref()) else {
        return;
    };
    let Some((owner, kind, key_or_len)) = containers.get(&field) else {
        return;
    };
    let Some(recv_expr) = extract_recv_expr(&node.children[0]) else {
        return;
    };
    let Some(key_expr) = extract_key_expr(&node.children[1], methods) else {
        return;
    };
    co_keyed
        .entry((*owner, recv_expr, *kind, key_or_len.clone(), key_expr))
        .or_insert_with(|| (node.line, BTreeSet::new()))
        .1
        .insert(field);
}

fn extract_recv_expr(field_node: &Node) -> Option<String> {
    let Some(base) = field_node.children.first() else {
        return Some(String::new());
    };
    extract_place_path(base, 0)
}

fn extract_place_path(mut node: &Node, depth: usize) -> Option<String> {
    if depth >= 4 {
        return None;
    }
    for _ in 0..4 {
        if matches!(node.kind, Kind::Ref | Kind::Deref | Kind::View)
            && let Some(inner) = node.children.first()
        {
            node = inner;
        } else {
            break;
        }
    }
    match node.kind {
        Kind::Local => Some(format!("local:{}", node.name())),
        Kind::Field => match node.children.first() {
            Some(parent) => {
                let prefix = extract_place_path(parent, depth + 1)?;
                Some(format!("{prefix}.{}", node.name()))
            }
            None => Some(format!("field:{}", node.name())),
        },
        _ => None,
    }
}

fn extract_key_expr(mut node: &Node, methods: &Methods) -> Option<String> {
    for _ in 0..4 {
        if matches!(node.kind, Kind::Ref | Kind::Deref)
            && let Some(inner) = node.children.first()
        {
            node = inner;
        } else if node.kind == Kind::Call
            && let Some(callee) = node.children.first()
            && callee.kind == Kind::Field
            && (methods.copies.contains(&callee.name())
                || methods.borrows.contains(&callee.name())
                || matches!(callee.name(), "to_string" | "index"))
            && let Some(recv) = callee.children.first()
        {
            node = recv;
        } else {
            break;
        }
    }
    match node.kind {
        Kind::Local => Some(format!("local:{}", node.name())),
        Kind::Field => {
            let base = node.children.first()?;
            (base.kind == Kind::Local).then(|| format!("field:{}.{}", base.name(), node.name()))
        }
        _ => None,
    }
}
