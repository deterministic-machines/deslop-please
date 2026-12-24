//! `distributive-sum`: an enum whose record variants repeat the same named
//! fields (`sum_i (K x A_i) = K x sum_i A_i`). Factoring the common header
//! into a wrapper struct over a smaller inner enum removes repeated unpacking
//! from every match arm.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Diagnostic, Lint, Picture, counted, in_scope, item_location, item_path, listed, short_name,
};
use crate::analysis::{ItemId, NodeId, Program};

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut by_enum: BTreeMap<ItemId, BTreeMap<ItemId, BTreeSet<(String, String)>>> =
        BTreeMap::new();
    for fact in &program.facts.variant_fields {
        by_enum
            .entry(fact.enum_item)
            .or_default()
            .entry(fact.variant)
            .or_default()
            .insert((fact.field_name.clone(), fact.type_key.clone()));
    }

    let mut diagnostics = Vec::new();
    for (enum_id, variants) in by_enum {
        let total = variants.len();
        if total < 3 {
            continue;
        }
        let owner = program.items[enum_id.index()].owner;
        if !in_scope(&program.tree, scope, owner) {
            continue;
        }

        let mut field_counts: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for fields in variants.values() {
            for (name, ty) in fields {
                *field_counts
                    .entry((name.as_str(), ty.as_str()))
                    .or_default() += 1;
            }
        }

        let all_shared: Vec<String> = field_counts
            .iter()
            .filter(|&(_, &count)| count == total)
            .map(|((name, _), _)| (*name).to_owned())
            .collect();

        let (shared, matched_variants) = if all_shared.len() >= 2 {
            (all_shared, total)
        } else if total >= 5 {
            let min_variants = (total - 1).max(5);
            let mostly: Vec<String> = field_counts
                .iter()
                .filter(|&(_, &count)| count >= min_variants)
                .map(|((name, _), _)| (*name).to_owned())
                .collect();
            if mostly.is_empty() {
                continue;
            }
            let min_hit = field_counts
                .iter()
                .filter(|&(_, &count)| count >= min_variants)
                .map(|(_, &count)| count)
                .min()
                .unwrap_or(min_variants);
            (mostly, min_hit)
        } else {
            continue;
        };

        let full = item_path(program, enum_id);
        let variant_names: Vec<String> = variants
            .keys()
            .map(|&v| short_name(&program.items[v.index()].name).to_owned())
            .collect();
        let message = format!(
            "`{full}` repeats {} across {matched_variants} of {total} record variants",
            counted(shared.len(), "field")
        );
        let notes = vec![
            format!("shared fields: {}", listed(&shared)),
            format!("record variants: {}", listed(&variant_names)),
        ];
        diagnostics.push(Diagnostic {
            lint: Lint::DistributiveSum,
            key: full.clone(),
            message,
            location: item_location(program, enum_id),
            notes,
            picture: Picture::Groups {
                owner: full,
                rows: vec![
                    ("shared".to_owned(), listed(&shared)),
                    (
                        "variants".to_owned(),
                        format!("{matched_variants} of {total} ({})", listed(&variant_names)),
                    ),
                ],
            },
        });
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::ItemKind;
    use crate::analysis::facts::VariantFieldFact;
    use crate::analysis::tests::Sample;

    fn add_enum(sample: &mut Sample, module: NodeId, name: &str, variants: &[&str]) -> Vec<ItemId> {
        let enum_id = sample.item(module, name, ItemKind::Type);
        let mut ids = vec![enum_id];
        for v in variants {
            let vid = sample.item(module, &format!("{name}::{v}"), ItemKind::Variant);
            sample.program.items[vid.index()].parent = Some(enum_id);
            ids.push(vid);
        }
        ids
    }

    fn push_field(sample: &mut Sample, enum_item: ItemId, variant: ItemId, name: &str, ty: &str) {
        sample.program.facts.variant_fields.push(VariantFieldFact {
            enum_item,
            variant,
            field_name: name.to_owned(),
            type_key: ty.to_owned(),
        });
    }

    #[test]
    fn three_record_variants_repeating_two_fields_are_reported() {
        let mut sample = Sample::new();
        let m = sample.module("events");
        let ids = add_enum(&mut sample, m, "DragEvent", &["Start", "Commit", "Cancel"]);
        for &v in &ids[1..] {
            push_field(&mut sample, ids[0], v, "node", "u32");
            push_field(&mut sample, ids[0], v, "before", "f32");
        }
        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].key, "p::events::DragEvent");
        assert!(diags[0].message.contains("repeats 2 fields across 3 of 3"));
    }

    #[test]
    fn two_record_variants_or_mismatched_types_stay_quiet() {
        let mut sample = Sample::new();
        let m = sample.module("events");
        let two = add_enum(&mut sample, m, "Small", &["A", "B"]);
        for &v in &two[1..] {
            push_field(&mut sample, two[0], v, "node", "u32");
            push_field(&mut sample, two[0], v, "before", "f32");
        }
        let typed = add_enum(&mut sample, m, "Typed", &["A", "B", "C"]);
        push_field(&mut sample, typed[0], typed[1], "node", "u32");
        push_field(&mut sample, typed[0], typed[2], "node", "u64");
        push_field(&mut sample, typed[0], typed[3], "node", "u32");
        for &v in &typed[1..] {
            push_field(&mut sample, typed[0], v, "before", "f32");
        }
        assert!(check(&sample.program, None).is_empty());
    }

    #[test]
    fn five_record_variants_repeating_one_field_are_reported() {
        let mut sample = Sample::new();
        let m = sample.module("ops");
        let ids = add_enum(&mut sample, m, "Action", &["A", "B", "C", "D", "E"]);
        for &v in &ids[1..] {
            push_field(&mut sample, ids[0], v, "id", "u32");
        }
        let diags = check(&sample.program, None);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].key, "p::ops::Action");
        assert!(check(&sample.program, Some(m)).len() == 1);
        let other = sample.module("other");
        assert!(check(&sample.program, Some(other)).is_empty());
    }
}
