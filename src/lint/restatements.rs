//! `repeated-logic`: a calculation, a test or a run of steps that several
//! functions each write out, where one function could say it for all. Each
//! of them has to be read to learn that it is the same, and one that changes
//! leaves the others behind. The fix is to give it a name where its meaning
//! belongs, or to call the function that is that name already.

use super::{
    Diagnostic, HELD_IN_MIND, Lint, Picture, clickable, counted, in_scope, noted, path, site,
    without_generics,
};
use crate::analysis::{ItemId, NodeId, Program, Restatement};

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    program
        .restatements
        .iter()
        .filter(|restatement| {
            let mut functions = restatement.written.iter().chain(&restatement.named);
            functions.any(|(function, _)| {
                let owner = program.items[function.index()].owner;
                in_scope(&program.tree, scope, owner)
            })
        })
        .map(|restatement| report(program, restatement))
        .collect()
}

/// As much of what is written out as a line holds.
const SHOWN: usize = 120;

fn report(program: &Program, restatement: &Restatement) -> Diagnostic {
    let Restatement {
        says,
        key,
        named,
        written,
    } = restatement;
    let mut shown: String = says.chars().take(SHOWN).collect();
    if shown.len() < says.len() {
        shown.push('⋯');
    }
    let places = counted(written.len(), "place");
    let message = match &named[..] {
        [] => format!("`{shown}` is written out in {places}"),
        [name] => format!(
            "`{}` is `{shown}`, which is written out in {places} more",
            path(program, name.0)
        ),
        [name, others @ ..] => {
            let others = counted(others.len(), "function");
            let more = match written.len() {
                0 => String::new(),
                _ => format!(", which is written out in {places} more"),
            };
            let name = path(program, name.0);
            format!("`{name}` and {others} more are all `{shown}`{more}")
        }
    };
    let sites: Vec<(ItemId, u32)> = named.iter().chain(written).copied().collect();
    let notes = noted(sites.iter(), "place", |&(function, line)| {
        let at = site(program, function, line);
        let at = at.as_ref().map(clickable).unwrap_or_default();
        format!("{at}: `{}`", path(program, function))
    });
    let calls = sites.iter().take(HELD_IN_MIND).map(|&(function, line)| {
        let name = without_generics(&program.items[function.index()].name);
        (line as usize, name)
    });
    Diagnostic {
        lint: Lint::RepeatedLogic,
        key: key.clone(),
        message,
        location: sites
            .last()
            .and_then(|&(function, line)| site(program, function, line)),
        notes,
        picture: Picture::Calls {
            caller: shown,
            calls: calls.collect(),
        },
    }
}
