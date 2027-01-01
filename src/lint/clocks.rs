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
    Diagnostic, HELD_IN_MIND, Lint, Location, Picture, clickable, counted, in_scope, listed,
    separator, without_generics,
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
    let path = &program.files[file.index()].path;
    let test = match holder {
        Some(item) => {
            let item = &program.items[item.index()];
            let separator = separator(&program.tree, item.owner);
            let name = without_generics(&item.name);
            format!("{}{separator}{name}", program.tree.display(item.owner))
        }
        None => path.clone(),
    };
    uses.sort_by_key(|clock| (clock.line, clock.call));
    let site = |clock: &ClockUse| Location {
        file: path.clone(),
        line: clock.line,
    };
    let mut notes: Vec<String> = uses
        .iter()
        .take(HELD_IN_MIND)
        .map(|clock| format!("{}: `{}`", clickable(&site(clock)), clock.call))
        .collect();
    if uses.len() > HELD_IN_MIND {
        notes.push(format!(
            "and {}",
            counted(uses.len() - HELD_IN_MIND, "more call")
        ));
    }
    // By what it calls, how many times, most first.
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for clock in &uses {
        *counts.entry(clock.call).or_default() += 1;
    }
    let mut calls: Vec<(usize, String)> = counts
        .into_iter()
        .map(|(call, count)| (count, call.to_owned()))
        .collect();
    calls.sort_by(|(a, call_a), (b, call_b)| b.cmp(a).then_with(|| call_a.cmp(call_b)));
    let named: Vec<String> = calls.iter().map(|(_, call)| format!("`{call}`")).collect();
    if calls.len() > HELD_IN_MIND {
        let rest = calls.split_off(HELD_IN_MIND);
        let count = rest.iter().map(|(count, _)| count).sum();
        calls.push((count, format!("of {}", counted(rest.len(), "more"))));
    }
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
