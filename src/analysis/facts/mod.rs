//! Focused structural facts extracted once from `ir::Workspace` and `Code`
//! for the compositional lints.

mod distributive;

pub use distributive::VariantFieldFact;

use super::code::Code;
use super::{ItemId, Program};
use crate::ir;

#[derive(Debug, Default)]
pub struct Facts {
    pub variant_fields: Vec<VariantFieldFact>,
}

pub(super) fn extract(workspace: &ir::Workspace, program: &Program, code: &Code<'_>) -> Facts {
    let _ = code;
    Facts {
        variant_fields: distributive::extract(workspace, program),
    }
}

fn is_test_def(program: &Program, def: &ir::Def, item_id: ItemId) -> bool {
    let item = &program.items[item_id.index()];
    def.test
        || program.tree.is_test(item.owner)
        || item
            .file
            .is_some_and(|file| program.files[file.index()].test)
}
