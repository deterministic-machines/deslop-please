//! Chains of resolved forwarders ending in the function that does the work.

use std::collections::{HashMap, HashSet};

use crate::model::{ItemId, Model, NodeId, Wrapper};

use super::{Diagnostic, Lint, Location, Picture, clickable};

pub(super) fn check(model: &Model, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let site = |id: ItemId| {
        let item = &model.items[id.index()];
        let file = &model.files[item.file?.index()];
        let line = item.line?;
        (!item.test && !file.test && !model.tree.is_test(item.owner)).then(|| Location {
            file: file.path.clone(),
            line,
        })
    };
    let edges: HashMap<_, _> = model
        .wrappers
        .iter()
        .filter_map(|(&id, wrapper)| match *wrapper {
            Wrapper::Forwarder { target, .. } if site(id).is_some() => Some((id, target)),
            _ => None,
        })
        .collect();
    let targets: HashSet<_> = edges.values().copied().collect();
    let mut diagnostics = Vec::new();

    for &head in edges.keys().filter(|head| !targets.contains(head)) {
        let item = &model.items[head.index()];
        if scope.is_some_and(|scope| !model.tree.is_within(item.owner, scope)) {
            continue;
        }
        let mut chain = vec![head];
        let mut seen = HashSet::from([head]);
        let mut tail = head;
        while let Some(&next) = edges.get(&tail) {
            if !seen.insert(next) {
                break;
            }
            chain.push(next);
            tail = next;
        }
        if chain.len() < 3 || !model.items[tail.index()].works || edges.contains_key(&tail) {
            continue;
        }
        let Some(sites) = chain.iter().copied().map(site).collect::<Option<Vec<_>>>() else {
            continue;
        };
        let name = |id| function_name(model, id);
        let notes = chain
            .windows(2)
            .zip(&sites)
            .map(|(pair, site)| {
                format!(
                    "{}: {} delegates to {}",
                    clickable(site),
                    name(pair[0]),
                    name(pair[1])
                )
            })
            .chain(std::iter::once(format!(
                "{}: {} does the work",
                clickable(sites.last().unwrap()),
                name(tail)
            )))
            .collect();
        diagnostics.push(Diagnostic {
            lint: Lint::PassThroughChain,
            key: name(head),
            message: format!(
                "{} delegates through {} forwarders to {}",
                name(head),
                chain.len() - 1,
                name(tail)
            ),
            location: Some(sites[0].clone()),
            notes,
            picture: Picture::Bar {
                label: "forwarders".to_owned(),
                length: chain.len() - 1,
                most: 1,
            },
        });
    }
    diagnostics
}

fn function_name(model: &Model, id: ItemId) -> String {
    let item = &model.items[id.index()];
    let name = match item.parent {
        Some(parent) if !item.name.contains("::") => {
            format!("{}::{}", model.items[parent.index()].name, item.name)
        }
        _ => item.name.clone(),
    };
    format!("{}::{name}", model.tree.display(item.owner))
}
