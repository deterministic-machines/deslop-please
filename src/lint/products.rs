//! `split-product`: a working type whose fields partition into disconnected
//! method clusters, or whose parallel maps/arrays share the same key space.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::{
    Diagnostic, HELD_IN_MIND, Lint, Location, Picture, clickable, counted, in_scope, item_location,
    item_path, listed, short_name,
};
use crate::analysis::{ContainerKind, ItemId, ItemKind, NodeId, Program};

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut diagnostics = check_cohesion(program, scope);
    diagnostics.extend(check_parallel(program, scope));
    diagnostics
}

fn check_cohesion(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut type_fields: BTreeMap<ItemId, Vec<ItemId>> = BTreeMap::new();
    let mut type_methods: BTreeMap<ItemId, Vec<ItemId>> = BTreeMap::new();
    for (at, item) in program.items.iter().enumerate() {
        let id = ItemId::new(at);
        if program.tree.is_test(item.owner)
            || item
                .file
                .is_some_and(|file| program.files[file.index()].test)
        {
            continue;
        }
        let Some(parent) = item.parent else { continue };
        if program.items[parent.index()].kind != ItemKind::Type {
            continue;
        }
        match item.kind {
            ItemKind::Field => {
                let short = short_name(&item.name);
                if !item.holds_nothing && !short.chars().all(|c| c.is_ascii_digit()) {
                    type_fields.entry(parent).or_default().push(id);
                }
            }
            ItemKind::Function
                if item.takes_self
                    && !item.trait_impl
                    && !item.constructor
                    && !program.wrappers.contains_key(&id) =>
            {
                type_methods.entry(parent).or_default().push(id);
            }
            _ => {}
        }
    }

    let mut field_owner: HashMap<ItemId, ItemId> = HashMap::new();
    for (&ty, fields) in &type_fields {
        for &f in fields {
            field_owner.insert(f, ty);
        }
    }
    let mut method_fields: HashMap<ItemId, BTreeSet<ItemId>> = HashMap::new();
    for reference in program.references.iter().filter(|r| !r.test) {
        let Some(holder) = reference.holder else {
            continue;
        };
        if let Some(&ty) = field_owner.get(&reference.item)
            && program.items[holder.index()].parent == Some(ty)
        {
            method_fields
                .entry(holder)
                .or_default()
                .insert(reference.item);
        }
    }

    let mut diagnostics = Vec::new();
    for (ty, fields) in type_fields {
        if fields.len() < 12 {
            continue;
        }
        let ty_owner = program.items[ty.index()].owner;
        if !in_scope(&program.tree, scope, ty_owner) {
            continue;
        }
        let Some(methods) = type_methods.get(&ty) else {
            continue;
        };
        let cap = (fields.len() / 2).max(6);
        let mut adj: BTreeMap<ItemId, BTreeSet<ItemId>> = BTreeMap::new();
        let mut touched: BTreeSet<ItemId> = BTreeSet::new();
        let mut working_methods = 0usize;
        for &m in methods {
            let Some(used) = method_fields.get(&m) else {
                continue;
            };
            if used.is_empty() || used.len() > cap {
                continue;
            }
            working_methods += 1;
            for &a in used {
                touched.insert(a);
                let entry = adj.entry(a).or_default();
                for &b in used {
                    if a != b {
                        entry.insert(b);
                    }
                }
            }
        }
        if working_methods < 6 {
            continue;
        }
        let mut big: Vec<Vec<ItemId>> = connected_components(&touched, &adj)
            .into_iter()
            .filter(|comp| comp.len() >= 3)
            .collect();
        if big.len() < 2 {
            continue;
        }
        big.sort_by_key(|comp| Reverse(comp.len()));

        let full = item_path(program, ty);
        let mut notes = Vec::new();
        let mut rows = Vec::new();
        for (idx, comp) in big.iter().take(HELD_IN_MIND).enumerate() {
            let names: Vec<String> = comp
                .iter()
                .map(|&f| short_name(&program.items[f.index()].name).to_owned())
                .collect();
            let label = format!("cluster {}", idx + 1);
            let field_list = listed(&names);
            notes.push(format!("{label} ({} fields): {field_list}", comp.len()));
            rows.push((
                label,
                format!("{} ({field_list})", counted(comp.len(), "field")),
            ));
        }
        diagnostics.push(Diagnostic {
            lint: Lint::SplitProduct,
            key: format!("{full}:cohesion"),
            message: format!(
                "`{full}` has {} fields across {} disconnected method clusters",
                fields.len(),
                big.len()
            ),
            location: item_location(program, ty),
            notes,
            picture: Picture::Groups { owner: full, rows },
        });
    }
    diagnostics
}

fn check_parallel(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut adj_by_group: BTreeMap<
        (ItemId, ContainerKind, String),
        BTreeMap<ItemId, BTreeSet<ItemId>>,
    > = BTreeMap::new();
    let mut sites_by_group: BTreeMap<(ItemId, ContainerKind, String), BTreeSet<(String, u32)>> =
        BTreeMap::new();
    for fact in &program.facts.co_keyed_groups {
        if fact.fields.len() < 3 {
            continue;
        }
        let key = (fact.owner, fact.kind, fact.key_or_len.clone());
        let adj = adj_by_group.entry(key.clone()).or_default();
        for &a in &fact.fields {
            let entry = adj.entry(a).or_default();
            for &b in &fact.fields {
                if a != b {
                    entry.insert(b);
                }
            }
        }
        sites_by_group
            .entry(key)
            .or_default()
            .insert((program.files[fact.file.index()].path.clone(), fact.line));
    }

    let mut diagnostics = Vec::new();
    for ((owner, kind, key_or_len), adj) in adj_by_group {
        let owner_mod = program.items[owner.index()].owner;
        if !in_scope(&program.tree, scope, owner_mod) {
            continue;
        }
        let nodes: BTreeSet<ItemId> = adj.keys().copied().collect();
        let components: Vec<Vec<ItemId>> = connected_components(&nodes, &adj)
            .into_iter()
            .filter(|comp| comp.len() >= 3)
            .collect();
        let full = item_path(program, owner);
        let kind_tag = match kind {
            ContainerKind::Map => "map",
            ContainerKind::Array => "array",
        };
        let shape_label = match kind {
            ContainerKind::Map => format!("Map<{key_or_len}, _>"),
            ContainerKind::Array => format!("[_; {key_or_len}]"),
        };
        let sites = sites_by_group.get(&(owner, kind, key_or_len.clone()));
        for comp in components {
            let mut field_names: Vec<String> = comp
                .iter()
                .map(|&f| short_name(&program.items[f.index()].name).to_owned())
                .collect();
            field_names.sort();
            let first_field = field_names.first().cloned().unwrap_or_default();
            let field_list = listed(&field_names);
            let mut notes = vec![format!(
                "parallel fields ({}): {field_list}",
                field_names.len()
            )];
            if let Some(sites) = sites {
                for (file, line) in sites.iter().take(HELD_IN_MIND.saturating_sub(1)) {
                    notes.push(format!(
                        "{}: co-indexed with the same key",
                        clickable(&Location {
                            file: file.clone(),
                            line: *line,
                        })
                    ));
                }
            }
            diagnostics.push(Diagnostic {
                lint: Lint::SplitProduct,
                key: format!("{full}:parallel:{kind_tag}:{key_or_len}:{first_field}"),
                message: format!(
                    "`{full}` splits {} co-keyed `{shape_label}` fields",
                    field_names.len()
                ),
                location: item_location(program, owner),
                notes,
                picture: Picture::Groups {
                    owner: full.clone(),
                    rows: vec![(
                        shape_label.clone(),
                        format!("{} ({field_list})", counted(field_names.len(), "field")),
                    )],
                },
            });
        }
    }
    diagnostics
}

fn connected_components(
    nodes: &BTreeSet<ItemId>,
    adj: &BTreeMap<ItemId, BTreeSet<ItemId>>,
) -> Vec<Vec<ItemId>> {
    let mut visited = BTreeSet::new();
    let mut components = Vec::new();
    for &start in nodes {
        if !visited.insert(start) {
            continue;
        }
        let mut comp = Vec::new();
        let mut stack = vec![start];
        while let Some(cur) = stack.pop() {
            comp.push(cur);
            if let Some(neighbors) = adj.get(&cur) {
                for &next in neighbors {
                    if visited.insert(next) {
                        stack.push(next);
                    }
                }
            }
        }
        comp.sort();
        components.push(comp);
    }
    components
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::CoKeyedGroupFact;
    use crate::analysis::tests::Sample;
    use crate::analysis::{FileId, ItemKind};

    #[test]
    fn three_co_keyed_maps_fire_and_two_stay_quiet() {
        let mut sample = Sample::new();
        let m = sample.module("sym");
        let owner = sample.item(m, "SymTab", ItemKind::Type);
        let a = sample.item(m, "SymTab::kinds", ItemKind::Field);
        let b = sample.item(m, "SymTab::slots", ItemKind::Field);
        let c = sample.item(m, "SymTab::flags", ItemKind::Field);

        sample.program.facts.co_keyed_groups.push(CoKeyedGroupFact {
            owner,
            kind: ContainerKind::Map,
            key_or_len: "String".into(),
            fields: vec![a, b],
            file: FileId::new(0),
            line: 10,
        });
        assert!(check(&sample.program, None).is_empty());

        sample.program.facts.co_keyed_groups.push(CoKeyedGroupFact {
            owner,
            kind: ContainerKind::Map,
            key_or_len: "String".into(),
            fields: vec![a, b, c],
            file: FileId::new(0),
            line: 12,
        });
        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].key, "p::sym::SymTab:parallel:map:String:flags");
        assert!(matches!(
            &diags[0].picture,
            Picture::Groups { rows, .. } if rows[0].0 == "Map<String, _>"
        ));
    }

    #[test]
    fn twelve_fields_across_two_disconnected_clusters_render_with_groups_picture() {
        let mut sample = Sample::new();
        let m = sample.module("god");
        let owner = sample.item(m, "God", ItemKind::Type);
        let mut fields_a = Vec::new();
        let mut fields_b = Vec::new();
        for i in 1..=6 {
            let fa = sample.item(m, &format!("God::a{i}"), ItemKind::Field);
            sample.program.items[fa.index()].parent = Some(owner);
            fields_a.push(fa);
            let fb = sample.item(m, &format!("God::b{i}"), ItemKind::Field);
            sample.program.items[fb.index()].parent = Some(owner);
            fields_b.push(fb);
        }
        let triples = [(0, 1, 2), (2, 3, 4), (4, 5, 0)];
        for (idx, &(x, y, z)) in triples.iter().enumerate() {
            let ma = sample.item(m, &format!("God::ma{idx}"), ItemKind::Function);
            sample.program.items[ma.index()].parent = Some(owner);
            sample.program.items[ma.index()].takes_self = true;
            for f in [fields_a[x], fields_a[y], fields_a[z]] {
                sample.refer(ma, f);
            }
            let mb = sample.item(m, &format!("God::mb{idx}"), ItemKind::Function);
            sample.program.items[mb.index()].parent = Some(owner);
            sample.program.items[mb.index()].takes_self = true;
            for f in [fields_b[x], fields_b[y], fields_b[z]] {
                sample.refer(mb, f);
            }
        }
        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].key, "p::god::God:cohesion");
        assert!(matches!(
            &diags[0].picture,
            Picture::Groups { rows, .. } if rows.len() == 2 && rows[0].0 == "cluster 1"
        ));
    }
}
