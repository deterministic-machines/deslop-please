//! `state-soup`: `Option` and `bool` fields of one type that are co-tested in
//! conditions and lockstep-mutated across multiple blocks, encoding a state
//! machine as an illegal product of independent fields rather than a sum type.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Diagnostic, HELD_IN_MIND, Lint, Location, Picture, clickable, counted, in_scope, item_location,
    item_path, listed, short_name,
};
use crate::analysis::{CouplingKind, ItemId, NodeId, Program};

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    struct PairStats {
        cotests: usize,
        coassigns: usize,
        both_explicit: usize,
        sites: BTreeSet<(String, u32)>,
    }
    let mut by_owner: BTreeMap<ItemId, BTreeMap<(ItemId, ItemId), PairStats>> = BTreeMap::new();
    for ev in &program.facts.state_pairs {
        let pair = if ev.a < ev.b {
            (ev.a, ev.b)
        } else {
            (ev.b, ev.a)
        };
        let stats = by_owner
            .entry(ev.owner)
            .or_default()
            .entry(pair)
            .or_insert_with(|| PairStats {
                cotests: 0,
                coassigns: 0,
                both_explicit: 0,
                sites: BTreeSet::new(),
            });
        match ev.kind {
            CouplingKind::CoTest => stats.cotests += 1,
            CouplingKind::CoAssign => {
                stats.coassigns += 1;
                if ev.both_explicit {
                    stats.both_explicit += 1;
                }
            }
        }
        stats
            .sites
            .insert((program.files[ev.file.index()].path.clone(), ev.line));
    }

    let mut diagnostics = Vec::new();
    for (owner, pairs) in by_owner {
        let owner_mod = program.items[owner.index()].owner;
        if !in_scope(&program.tree, scope, owner_mod) {
            continue;
        }
        let coupled: Vec<((ItemId, ItemId), &PairStats)> = pairs
            .iter()
            .filter(|(_, stats)| {
                stats.cotests >= 1 && stats.coassigns >= 2 && stats.both_explicit >= 1
            })
            .map(|(&pair, stats)| (pair, stats))
            .collect();
        if coupled.is_empty() {
            continue;
        }

        let mut field_names: BTreeSet<String> = BTreeSet::new();
        let mut all_sites: BTreeSet<(String, u32)> = BTreeSet::new();
        for ((a, b), stats) in &coupled {
            field_names.insert(short_name(&program.items[a.index()].name).to_owned());
            field_names.insert(short_name(&program.items[b.index()].name).to_owned());
            all_sites.extend(stats.sites.iter().cloned());
        }
        let fields_vec: Vec<String> = field_names.into_iter().collect();
        let full = item_path(program, owner);
        let mut notes = vec![format!(
            "coupled Option/bool fields ({}): {}",
            fields_vec.len(),
            listed(&fields_vec)
        )];
        for (file, line) in all_sites.iter().take(HELD_IN_MIND.saturating_sub(1)) {
            notes.push(format!(
                "{}: co-tested or lockstep-assigned",
                clickable(&Location {
                    file: file.clone(),
                    line: *line,
                })
            ));
        }

        diagnostics.push(Diagnostic {
            lint: Lint::StateSoup,
            key: full.clone(),
            message: format!(
                "`{full}` couples {} Option/bool fields across {} ({})",
                fields_vec.len(),
                counted(coupled.len(), "state pair"),
                listed(&fields_vec)
            ),
            location: item_location(program, owner),
            notes,
            picture: Picture::Groups {
                owner: full,
                rows: vec![(
                    "coupled".to_owned(),
                    format!(
                        "{}, {} ({})",
                        counted(fields_vec.len(), "field"),
                        counted(coupled.len(), "pair"),
                        listed(&fields_vec)
                    ),
                )],
            },
        });
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::facts::StatePairEvent;
    use crate::analysis::tests::Sample;
    use crate::analysis::{FileId, ItemKind};

    fn state_fixture() -> (Sample, NodeId, ItemId, ItemId, ItemId) {
        let mut sample = Sample::new();
        let m = sample.module("life");
        let owner = sample.item(m, "Vitality", ItemKind::Type);
        let crisis = sample.item(m, "Vitality::crisis", ItemKind::Field);
        let dead = sample.item(m, "Vitality::dead", ItemKind::Field);
        (sample, m, owner, crisis, dead)
    }

    #[test]
    fn co_tested_and_lockstep_assigned_fields_are_reported() {
        let (mut sample, _, owner, crisis, dead) = state_fixture();
        sample.program.facts.state_pairs = vec![
            StatePairEvent {
                owner,
                a: crisis,
                b: dead,
                kind: CouplingKind::CoTest,
                both_explicit: false,
                file: FileId::new(0),
                line: 10,
            },
            StatePairEvent {
                owner,
                a: crisis,
                b: dead,
                kind: CouplingKind::CoAssign,
                both_explicit: true,
                file: FileId::new(0),
                line: 20,
            },
            StatePairEvent {
                owner,
                a: dead,
                b: crisis,
                kind: CouplingKind::CoAssign,
                both_explicit: true,
                file: FileId::new(0),
                line: 30,
            },
        ];
        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].key, "p::life::Vitality");
        assert!(matches!(
            &diags[0].picture,
            Picture::Groups { rows, .. } if rows[0].1 == "2 fields, 1 pair (crisis, dead)"
        ));
    }

    #[test]
    fn non_explicit_or_single_assign_pairs_stay_quiet() {
        let (mut sample, _, owner, crisis, dead) = state_fixture();
        sample.program.facts.state_pairs = vec![
            StatePairEvent {
                owner,
                a: crisis,
                b: dead,
                kind: CouplingKind::CoTest,
                both_explicit: false,
                file: FileId::new(0),
                line: 10,
            },
            StatePairEvent {
                owner,
                a: crisis,
                b: dead,
                kind: CouplingKind::CoAssign,
                both_explicit: false,
                file: FileId::new(0),
                line: 20,
            },
            StatePairEvent {
                owner,
                a: crisis,
                b: dead,
                kind: CouplingKind::CoAssign,
                both_explicit: false,
                file: FileId::new(0),
                line: 30,
            },
        ];
        assert!(check(&sample.program, None).is_empty());
    }
}
