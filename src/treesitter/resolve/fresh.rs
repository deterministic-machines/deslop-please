//! Identify the returned Go locals whose field writes belong to construction.

use std::collections::HashMap;

use crate::model::{ItemId, ItemKind, NodeId};
use crate::treesitter::summary::{FileSummary, Made, Making};

use super::Resolver;

type FunctionResult = (ItemId, usize);

struct Candidate {
    ty: ItemId,
    callees: Vec<FunctionResult>,
    locals: Vec<usize>,
}

impl Resolver {
    pub(super) fn fresh_locals(
        &self,
        summaries: &[FileSummary],
    ) -> HashMap<(ItemId, usize), ItemId> {
        let mut pending = Vec::new();
        for (file, summary) in summaries.iter().enumerate() {
            for decl in &summary.decls {
                let (Some(making), Some(item)) = (&decl.making, self.item_of(file, decl.local_id))
                else {
                    continue;
                };
                let module = self.items[item.index()].owner;
                for (index, name) in making.results.iter().enumerate() {
                    if let Some(candidate) = name
                        .as_deref()
                        .and_then(|name| self.candidate(module, making, index, name))
                    {
                        pending.push(((item, index), candidate));
                    }
                }
            }
        }

        let mut proven = HashMap::new();
        let mut locals = HashMap::new();
        loop {
            let before = pending.len();
            pending.retain(|(result, candidate)| {
                if !candidate
                    .callees
                    .iter()
                    .all(|callee| proven.get(callee) == Some(&candidate.ty))
                {
                    return true;
                }
                proven.insert(*result, candidate.ty);
                for &binding in &candidate.locals {
                    locals.insert((result.0, binding), candidate.ty);
                }
                false
            });
            if pending.len() == before {
                return locals;
            }
        }
    }

    fn candidate(
        &self,
        module: NodeId,
        making: &Making,
        index: usize,
        name: &str,
    ) -> Option<Candidate> {
        let declared = |name: &str, kind| {
            let item = *self.module_decls.get(&module)?.get(name)?;
            (self.items[item.index()].kind == kind).then_some(item)
        };
        let ty = declared(name, ItemKind::Type)?;
        let mut candidate = Candidate {
            ty,
            callees: Vec::new(),
            locals: Vec::new(),
        };
        let mut has_value = false;
        for values in &making.returns {
            let origin = match values.get(index)? {
                Made::Nil => continue,
                Made::Local(binding) => {
                    candidate.locals.push(*binding);
                    making.locals.get(binding)?
                }
                value => value,
            };
            match origin {
                Made::New(created) if created == name => {}
                Made::Call { function, index } => candidate
                    .callees
                    .push((declared(function, ItemKind::Function)?, *index)),
                _ => return None,
            }
            has_value = true;
        }
        has_value.then_some(candidate)
    }
}
