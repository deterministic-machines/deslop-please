//! Named fields of enum record variants, for `distributive-sum`.

use super::is_test_def;
use crate::analysis::lang;
use crate::analysis::{ItemId, ItemKind, Program};
use crate::ir::{self, DefKind};

/// One named field belonging to an enum record variant.
#[derive(Debug, Clone)]
pub struct VariantFieldFact {
    pub enum_item: ItemId,
    pub variant: ItemId,
    pub field_name: String,
    pub type_key: String,
}

pub(super) fn extract(workspace: &ir::Workspace, program: &Program) -> Vec<VariantFieldFact> {
    let mut facts = Vec::new();
    for (at, def) in workspace.defs.iter().enumerate() {
        let item_id = ItemId::new(at);
        if def.kind != DefKind::Field || is_test_def(program, def, item_id) {
            continue;
        }
        let Some(variant_id) = program.items[at].parent else {
            continue;
        };
        let variant_item = &program.items[variant_id.index()];
        if variant_item.kind != ItemKind::Variant {
            continue;
        }
        let Some(enum_id) = variant_item.parent else {
            continue;
        };
        let field_short = lang::last(&def.name);
        if field_short.is_empty() || field_short.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Some(type_key) = def.ty.as_ref().and_then(lang::type_key) else {
            continue;
        };
        facts.push(VariantFieldFact {
            enum_item: enum_id,
            variant: variant_id,
            field_name: field_short.to_owned(),
            type_key,
        });
    }
    facts
}
