//! Focused structural facts extracted once from `ir::Workspace` and `Code`
//! for the compositional lints.

mod distributive;
mod products;
mod states;

pub use distributive::VariantFieldFact;
pub use products::{CoKeyedGroupFact, ContainerKind};
pub use states::{CouplingKind, StatePairEvent};

use super::code::Code;
use super::{ItemId, Program};
use crate::ir::{self, Kind, Node};

#[derive(Debug, Default)]
pub struct Facts {
    pub variant_fields: Vec<VariantFieldFact>,
    pub co_keyed_groups: Vec<CoKeyedGroupFact>,
    pub state_pairs: Vec<StatePairEvent>,
}

pub(super) fn extract(workspace: &ir::Workspace, program: &Program, code: &Code<'_>) -> Facts {
    Facts {
        variant_fields: distributive::extract(workspace, program),
        co_keyed_groups: products::extract(workspace, program, code),
        state_pairs: states::extract(workspace, program, code),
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

fn strip_ref(mut node: &Node) -> &Node {
    while matches!(node.kind, Kind::Ref | Kind::Deref)
        && let Some(inner) = node.children.first()
    {
        node = inner;
    }
    node
}
