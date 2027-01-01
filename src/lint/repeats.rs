//! `repeated-work`: a function that has work done twice on one input, where
//! the first result would do for both. Each time is mostly out of sight of
//! the other: a helper checks a text by parsing it, and its caller parses it
//! again. So the report names both ways to the work. The fix is an interface
//! that hands over what was worked out: a check that gives the parsed value,
//! a helper that takes it.

use super::{Diagnostic, Lint, Location, Picture, clickable, in_scope, listed, separator};
use crate::analysis::{ItemId, NodeId, Program, Repetition, Route};

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    program
        .repetitions
        .iter()
        .filter(|repetition| {
            let owner = program.items[repetition.caller.index()].owner;
            in_scope(&program.tree, scope, owner)
        })
        .map(|repetition| report(program, repetition))
        .collect()
}

fn report(program: &Program, repetition: &Repetition) -> Diagnostic {
    let caller = path(program, repetition.caller);
    let work = path(program, repetition.work);
    let short = &program.items[repetition.work.index()].name;
    let quoted: Vec<String> = repetition
        .inputs
        .iter()
        .map(|it| format!("`{it}`"))
        .collect();
    let mut notes = Vec::new();
    let mut calls = Vec::new();
    for Route { line, through } in [repetition.first, repetition.again] {
        let at = site(program, repetition.caller, line);
        let at = at.as_ref().map(clickable).unwrap_or_default();
        let (note, way) = match through {
            Some((between, line)) => {
                let name = &program.items[between.index()].name;
                let inside = site(program, between, line);
                let inside = inside.as_ref().map(clickable).unwrap_or_default();
                (
                    format!("{at}: `{name}`, which calls `{short}` at {inside}"),
                    format!("{name} ━▶ {short}"),
                )
            }
            None => (format!("{at}: `{short}`"), short.clone()),
        };
        notes.push(note);
        calls.push((line as usize, way));
    }
    Diagnostic {
        lint: Lint::RepeatedWork,
        key: format!("{caller} -> {work}"),
        message: format!("`{caller}` has `{work}` done twice on {}", listed(&quoted)),
        location: site(program, repetition.caller, repetition.again.line),
        notes,
        picture: Picture::Calls { caller, calls },
    }
}

fn path(program: &Program, item: ItemId) -> String {
    let item = &program.items[item.index()];
    let separator = separator(&program.tree, item.owner);
    format!(
        "{}{separator}{}",
        program.tree.display(item.owner),
        item.name
    )
}

/// `line` of the file that `item` is written in.
fn site(program: &Program, item: ItemId, line: u32) -> Option<Location> {
    let file = program.items[item.index()].file?;
    Some(Location {
        file: program.files[file.index()].path.clone(),
        line,
    })
}
