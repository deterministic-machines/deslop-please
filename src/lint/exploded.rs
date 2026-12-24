//! `exploded-call`: a call site that unpacks 4+ fields of one local into
//! separate arguments of a non-constructor workspace function.

use std::collections::{BTreeMap, BTreeSet};

use super::{Diagnostic, Lint, Location, Picture, counted, in_scope, item_path, listed};
use crate::analysis::{ItemId, NodeId, Program};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct CallGroupKey {
    caller: Option<ItemId>,
    module: NodeId,
    callee: ItemId,
    local: String,
}

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut grouped: BTreeMap<CallGroupKey, (Location, BTreeSet<String>)> = BTreeMap::new();
    for fact in &program.facts.exploded_calls {
        if !in_scope(&program.tree, scope, fact.module) {
            continue;
        }
        let loc = Location {
            file: program.files[fact.file.index()].path.clone(),
            line: fact.line,
        };
        let key = CallGroupKey {
            caller: fact.caller,
            module: fact.module,
            callee: fact.callee,
            local: fact.local.clone(),
        };
        let entry = grouped
            .entry(key)
            .or_insert_with(|| (loc.clone(), BTreeSet::new()));
        if loc < entry.0 {
            entry.0 = loc;
        }
        entry.1.extend(fact.fields.iter().cloned());
    }

    let mut diagnostics = Vec::new();
    for (group, (loc, fields)) in grouped {
        let caller_name = group.caller.map_or_else(
            || program.tree.display(group.module),
            |id| item_path(program, id),
        );
        let callee_name = item_path(program, group.callee);
        let field_list: Vec<String> = fields.into_iter().collect();
        let field_summary = listed(&field_list);
        diagnostics.push(Diagnostic {
            lint: Lint::ExplodedCall,
            key: format!("{caller_name}->{callee_name}:{}", group.local),
            message: format!(
                "`{caller_name}` unpacks {} of `{}` to call `{callee_name}`",
                counted(field_list.len(), "field"),
                group.local
            ),
            location: Some(loc),
            notes: vec![format!("fields passed: {field_summary}")],
            picture: Picture::Groups {
                owner: caller_name,
                rows: vec![(
                    format!("{} -> {callee_name}", group.local),
                    format!("{} ({field_summary})", counted(field_list.len(), "field")),
                )],
            },
        });
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::ExplodedCallFact;
    use crate::analysis::tests::Sample;
    use crate::analysis::{FileId, ItemKind};

    #[test]
    fn exploded_call_renders_with_groups_picture_and_merges_repeat_sites() {
        let mut sample = Sample::new();
        let m = sample.module("net");
        let caller = sample.item(m, "connect", ItemKind::Function);
        let callee = sample.item(m, "begin_session", ItemKind::Function);

        sample.program.facts.exploded_calls.push(ExplodedCallFact {
            caller: Some(caller),
            module: m,
            callee,
            file: FileId::new(0),
            line: 25,
            local: "pending".into(),
            fields: vec!["addr".into(), "id".into(), "timeout".into(), "token".into()],
        });
        sample.program.facts.exploded_calls.push(ExplodedCallFact {
            caller: Some(caller),
            module: m,
            callee,
            file: FileId::new(0),
            line: 14,
            local: "pending".into(),
            fields: vec!["addr".into(), "id".into(), "timeout".into(), "token".into()],
        });

        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(
            diags[0].key,
            "p::net::connect->p::net::begin_session:pending"
        );
        assert_eq!(diags[0].location.as_ref().unwrap().line, 14);
        assert!(matches!(
            &diags[0].picture,
            Picture::Groups { rows, .. } if rows[0].0 == "pending -> p::net::begin_session"
        ));
    }
}
