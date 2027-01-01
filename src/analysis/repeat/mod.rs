//! Work that one path through a Rust function does twice: two runs of a
//! function that does work, on the same input, either or both by a function
//! in between, where the result of the first would do for the second.
//!
//! [`flow`] says what a body runs and on what, [`work`] which functions are
//! worth running once, and [`names`] what both take the names of libraries
//! to mean.

mod flow;
mod names;
mod work;

use std::collections::{HashMap, HashSet};

use super::code::Code;
use super::{ItemId, Language, Repetition};
use crate::ir::DefKind;
use flow::{Flow, Task, Way};

pub(super) fn find(code: &Code<'_>) -> Vec<Repetition> {
    let index = &code.index;
    let functions: Vec<_> = code
        .places
        .iter()
        .filter(|place| place.language == Some(Language::Rust) && !place.test && !place.bench)
        .filter_map(|place| Some((place.holder?, place.def?)))
        .filter(|(_, def)| def.kind == DefKind::Function && def.body.is_some())
        .collect();
    let work = work::find(index, &functions);
    let flows = functions
        .iter()
        .map(|&(item, def)| (item, Flow::of(index, def)))
        .collect();
    functions
        .iter()
        .flat_map(|&(caller, _)| repeated(caller, &flows, &work))
        .collect()
}

/// What `caller` has done twice, each piece of `work` once.
fn repeated(
    caller: ItemId,
    flows: &HashMap<ItemId, Flow<'_, '_>>,
    work: &HashMap<ItemId, Vec<bool>>,
) -> Vec<Repetition> {
    let flow = &flows[&caller];
    let mut done: HashMap<Task, Vec<Way>> = HashMap::new();
    let mut reported = HashSet::new();
    let mut found = Vec::new();
    for way in flow.ways(flows) {
        let Task {
            work: does, inputs, ..
        } = &way.task;
        // On constants alone, the work is as long every time.
        let grows = work.get(does).is_some_and(|sized| {
            let mut inputs = inputs.iter().zip(sized);
            inputs.any(|(input, &sized)| sized && !input.is_constant())
        });
        if !grows || *does == caller {
            continue;
        }
        let earlier = done.entry(way.task.clone()).or_default();
        let first = earlier.iter().find(|first| {
            // Then that function is the work that is done twice.
            let whole = flow.both_through(first, &way);
            flow.repeats(first, &way) && !whole.is_some_and(|whole| work.contains_key(&whole))
        });
        if let Some(first) = first
            && reported.insert(*does)
        {
            found.push(Repetition {
                caller,
                work: *does,
                inputs: inputs.iter().map(|input| flow.display(input)).collect(),
                first: first.route,
                again: way.route,
            });
        }
        earlier.push(way);
    }
    found
}
