//! `time-in-test`: a test that waits for real time to pass, or reads the real
//! clock. A test that waits a while for something to happen is slow when it
//! passes and fails when the machine is busy; one that reads the clock checks
//! something else on each run. Either way the test guesses at a timing the
//! code it tests does not tell it. The fix is for the code to tell it: by
//! something the test can wait on, which says the work is done, or by a clock
//! passed in, which the test sets. A test, here, is the innermost item the
//! calls are written in, or their file when they are written in none.

use std::collections::BTreeMap;

use super::{
    Diagnostic, Lint, Location, Picture, clickable, counted, folded, in_scope, listed, most_first,
    noted, path,
};
use crate::analysis::{ClockUse, FileId, ItemId, NodeId, Program};

pub fn check(program: &Program, scope: Option<NodeId>) -> Vec<Diagnostic> {
    let mut tests: BTreeMap<(FileId, Option<ItemId>), Vec<&ClockUse>> = BTreeMap::new();
    for clock in &program.clock_uses {
        let module = program.files[clock.file.index()].module;
        if in_scope(&program.tree, scope, module) {
            tests
                .entry((clock.file, clock.holder))
                .or_default()
                .push(clock);
        }
    }
    tests
        .into_iter()
        .map(|((file, holder), uses)| report(program, file, holder, uses))
        .collect()
}

/// The report of the test `holder` in `file`, by its `uses` of the clock.
fn report(
    program: &Program,
    file: FileId,
    holder: Option<ItemId>,
    mut uses: Vec<&ClockUse>,
) -> Diagnostic {
    let file = &program.files[file.index()].path;
    let test = match holder {
        Some(item) => path(program, item),
        None => file.clone(),
    };
    uses.sort_by_key(|clock| (clock.line, clock.call));
    let site = |clock: &ClockUse| Location {
        file: file.clone(),
        line: clock.line,
    };
    let notes = noted(uses.iter(), "call", |clock| {
        format!("{}: `{}`", clickable(&site(clock)), clock.call)
    });
    // By what it calls, how many times.
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for clock in &uses {
        *counts.entry(clock.call).or_default() += 1;
    }
    let counts = counts.into_iter();
    let calls = most_first(counts.map(|(call, count)| (count, call.to_owned())));
    let named: Vec<String> = calls.iter().map(|(_, call)| format!("`{call}`")).collect();
    let calls = folded(calls, |more| format!("of {}", counted(more, "more")));
    Diagnostic {
        lint: Lint::TimeInTest,
        key: test.clone(),
        message: format!("`{test}` uses the real clock: {}", listed(&named)),
        location: Some(site(uses[0])),
        notes,
        picture: Picture::Calls {
            caller: test,
            calls,
        },
    }
}
