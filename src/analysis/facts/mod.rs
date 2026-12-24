//! Focused structural facts extracted once from `ir::Workspace` and `Code`
//! for the compositional lints.

mod distributive;
mod exploded;
mod products;
mod states;

pub use distributive::VariantFieldFact;
pub use exploded::ExplodedCallFact;
pub use products::{CoKeyedGroupFact, ContainerKind};
pub use states::{CouplingKind, StatePairEvent};

use super::code::Code;
use super::{ItemId, Program, lang};
use crate::ir::{self, Form, Kind, Node, Type};

#[derive(Debug, Default)]
pub struct Facts {
    pub variant_fields: Vec<VariantFieldFact>,
    pub co_keyed_groups: Vec<CoKeyedGroupFact>,
    pub state_pairs: Vec<StatePairEvent>,
    pub exploded_calls: Vec<ExplodedCallFact>,
}

pub(super) fn extract(workspace: &ir::Workspace, program: &Program, code: &Code<'_>) -> Facts {
    Facts {
        variant_fields: distributive::extract(workspace, program),
        co_keyed_groups: products::extract(workspace, program, code),
        state_pairs: states::extract(workspace, program, code),
        exploded_calls: exploded::extract(program, code),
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

fn unwrap_return_type(ty: &Type) -> Option<&Type> {
    if matches!(ty.form, Some(Form::Optional | Form::Results)) && !ty.args.is_empty() {
        return ty.args.first();
    }
    if matches!(lang::last(&ty.name), "Result" | "Option" | "Optional") && !ty.args.is_empty() {
        return ty.args.first();
    }
    Some(ty)
}
