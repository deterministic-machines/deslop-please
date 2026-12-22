//! `field-leak`: code that works on a field of a type it is not part of. A
//! struct guards its fields when it keeps at least one of them to itself and
//! has a method of its own with a `self` parameter, not a wrapper, that uses
//! them. A constructor that takes the value it makes as `self` is no such
//! method: like `fn new() -> Self`, it only gives the fields their values.
//! A marker field, a `PhantomData`, holds nothing to keep and plays no part.
//! Then each of its fields that an outsider writes, borrows, indexes or
//! calls a method on, directly or through a getter or setter, is known
//! outside it. Reading a value is no leak, with or without a getter: a copy
//! of a field, a borrow of plain data, or a call on an enum's constant, which
//! no field keeps. Whoever reads a value depends on what it is, not on how
//! the struct keeps it. Neither is calling a method that passes the call on
//! to a field, whose callers never see the field. Its insiders are its own
//! definition and methods, wherever their `impl` blocks are, and the things
//! in its tangle. Go has no constructors, so a function of its package that
//! returns a new value of it is one: where it fills that value, through a
//! local it made the value in and returns, it is an insider too. Fields that
//! syntax-only analysis cannot prove are kept inside their type
//! (`may_escape`) do not count as kept, though they can still be reported as
//! leaks when another field is kept.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{
    Diagnostic, HELD_IN_MIND, Lint, Location, Picture, clickable, counted, in_scope, listed,
    separator, without_generics,
};
use crate::analysis::{ItemId, ItemKind, NodeId, Program};
use crate::graph::{Graph, ThingId, Use};

pub fn check(program: &Program, graph: &Graph, scope: Option<NodeId>) -> Vec<Diagnostic> {
    // The fields of each type, with the thing the type is part of: a type
    // nested in another keeps its own fields, and the code of the type
    // around it is inside.
    let mut fields: BTreeMap<ItemId, (ThingId, Vec<ItemId>)> = BTreeMap::new();
    for (index, item) in program.items.iter().enumerate() {
        let owner = item
            .parent
            .filter(|parent| program.items[parent.index()].kind == ItemKind::Type);
        if item.kind == ItemKind::Field
            && !item.holds_nothing
            && let Some(owner) = owner
            && let Some(thing) = graph.thing_of[index]
        {
            fields
                .entry(owner)
                .or_insert_with(|| (thing, Vec::new()))
                .1
                .push(ItemId::new(index));
        }
    }
    let mut outside: HashMap<ItemId, Vec<&Use>> = HashMap::new();
    let mut working: HashSet<ItemId> = HashSet::new();
    for usage in &graph.uses {
        let field = &program.items[usage.item.index()];
        let Some(owner) = graph.thing_of[usage.item.index()]
            .filter(|_| field.kind == ItemKind::Field && !field.holds_nothing)
        else {
            continue;
        };
        let tangle = graph.tangle_of[owner.index()];
        let insider = usage.user.is_some_and(|user| {
            user == owner
                || (tangle.is_some() && graph.tangle_of[user.index()] == tangle)
                || program.references[usage.reference].fresh
        });
        if !insider {
            outside.entry(usage.item).or_default().push(usage);
        } else if usage.user == Some(owner)
            && works(program, usage)
            && let Some(declaring_type) = field
                .parent
                .filter(|parent| program.items[parent.index()].kind == ItemKind::Type)
        {
            working.insert(declaring_type);
        }
    }
    let mut diagnostics = Vec::new();
    for (owner_type, (thing, fields)) in fields {
        let kept = fields
            .iter()
            .any(|field| !program.items[field.index()].may_escape && !outside.contains_key(field));
        if !kept || !working.contains(&owner_type) {
            continue;
        }
        for &field in &fields {
            let uses: Vec<&Use> = outside
                .get(&field)
                .into_iter()
                .flatten()
                .copied()
                .filter(|usage| !usage.copies)
                .collect();
            if uses.is_empty() {
                continue;
            }
            let home = graph.things[thing.index()].home;
            let concerned = in_scope(&program.tree, scope, home)
                || uses.iter().any(|usage| {
                    in_scope(
                        &program.tree,
                        scope,
                        program.references[usage.reference].from,
                    )
                });
            if concerned {
                let others = others(program, field, &fields, &outside);
                diagnostics.push(diagnostic(
                    program, graph, owner_type, thing, field, &uses, others,
                ));
            }
        }
    }
    diagnostics
}

/// Whether `usage` is by a method with a `self` parameter: one that works on
/// its type's fields. A constructor's `self` is the value it makes.
fn works(program: &Program, usage: &Use) -> bool {
    program.references[usage.reference]
        .holder
        .map(|holder| &program.items[holder.index()])
        .is_some_and(|holder| {
            holder.kind == ItemKind::Function && holder.takes_self && !holder.constructor
        })
}

/// What a picture of a leak of `field` says of the other `fields` of its
/// type: those that are known outside too, and those it keeps.
fn others(
    program: &Program,
    field: ItemId,
    fields: &[ItemId],
    outside: &HashMap<ItemId, Vec<&Use>>,
) -> Vec<String> {
    let (mut known, mut kept) = (Vec::new(), Vec::new());
    for &other in fields.iter().filter(|&&other| other != field) {
        match outside.get(&other) {
            None if !program.items[other.index()].may_escape => {
                kept.push(bare_name(program, other))
            }
            None => {}
            Some(uses) if uses.iter().any(|usage| !usage.copies) => {
                known.push(bare_name(program, other));
            }
            Some(_) => {}
        }
    }
    let mut others = Vec::new();
    if !known.is_empty() {
        others.push(format!("also known outside: {}", listed(&known)));
    }
    if !kept.is_empty() {
        others.push(format!("kept: {}", listed(&kept)));
    }
    others
}

/// `items` for `RunQueue::items`.
fn bare_name(program: &Program, field: ItemId) -> String {
    let name = &program.items[field.index()].name;
    name.rsplit("::").next().unwrap_or(name).to_owned()
}

fn diagnostic(
    program: &Program,
    graph: &Graph,
    owner_type: ItemId,
    thing: ThingId,
    field: ItemId,
    uses: &[&Use],
    others: Vec<String>,
) -> Diagnostic {
    let tree = &program.tree;
    let mut sites: BTreeMap<Location, String> = BTreeMap::new();
    let mut places: BTreeMap<NodeId, BTreeSet<Location>> = BTreeMap::new();
    for usage in uses {
        let reference = &program.references[usage.reference];
        let user = match reference.holder {
            Some(holder) => {
                let holder = &program.items[holder.index()];
                format!(
                    "{}{}{}",
                    tree.display(holder.owner),
                    separator(tree, holder.owner),
                    without_generics(&holder.name)
                )
            }
            None => tree.display(reference.from),
        };
        let through = usage.through.map_or(String::new(), |wrapper| {
            let name = without_generics(&program.items[wrapper.index()].name);
            format!(", through `{name}`")
        });
        let at = Location {
            file: program.files[reference.file.index()].path.clone(),
            line: reference.line,
        };
        places.entry(reference.from).or_default().insert(at.clone());
        sites.entry(at).or_insert(format!("`{user}`{through}"));
    }
    let owner = &graph.things[thing.index()];
    let type_name = without_generics(&program.items[owner_type.index()].name);
    let field_name = &program.items[field.index()].name;
    let mut notes: Vec<String> = sites
        .iter()
        .take(HELD_IN_MIND)
        .map(|(at, user)| format!("{}: {user}", clickable(at)))
        .collect();
    if sites.len() > HELD_IN_MIND {
        notes.push(format!(
            "and {}",
            counted(sites.len() - HELD_IN_MIND, "more place")
        ));
    }
    let mut modules: Vec<(usize, String)> = places
        .iter()
        .map(|(&module, places)| (places.len(), tree.display(module)))
        .collect();
    modules.sort_by(|(a, name_a), (b, name_b)| b.cmp(a).then_with(|| name_a.cmp(name_b)));
    let module_count = modules.len();
    if module_count > HELD_IN_MIND {
        let more = modules.split_off(HELD_IN_MIND);
        let count = more.iter().map(|(places, _)| places).sum();
        modules.push((count, format!("in {}", counted(more.len(), "more module"))));
    }
    let separator = separator(tree, owner.home);
    let home = tree.display(owner.home);
    Diagnostic {
        lint: Lint::FieldLeak,
        key: format!("{home}{separator}{field_name}"),
        message: format!(
            "`{field_name}` is known outside `{type_name}`: {} in {}",
            counted(sites.len(), "place"),
            counted(module_count, "module")
        ),
        location: sites.keys().next().cloned(),
        notes,
        picture: Picture::Spread {
            owner: format!("{home}{separator}{type_name}"),
            field: bare_name(program, field),
            modules,
            others,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::tests::Sample;

    /// `RunQueue { items, head, limit }` in `queue`, whose `full(&self)`
    /// reads every field, and a scheduler in `sched` that reads `items`.
    fn queue() -> (Sample, ItemId, ItemId) {
        let mut sample = Sample::new();
        let (queue, sched) = (sample.module("queue"), sample.module("sched"));
        let run_queue = sample.item(queue, "RunQueue", ItemKind::Type);
        let [items, head, limit] = ["items", "head", "limit"].map(|field| {
            sample.member(
                run_queue,
                queue,
                &format!("RunQueue::{field}"),
                ItemKind::Field,
            )
        });
        let full = sample.member(run_queue, queue, "RunQueue::full", ItemKind::Function);
        sample.program.items[full.index()].takes_self = true;
        for field in [items, head, limit] {
            sample.refer(full, field);
        }
        let admit = sample.item(sched, "admit", ItemKind::Function);
        sample.refer(admit, items);
        (sample, admit, head)
    }

    fn keys(sample: &Sample) -> Vec<String> {
        let graph = Graph::new(&sample.program);
        let mut keys: Vec<String> = check(&sample.program, &graph, None)
            .into_iter()
            .map(|d| d.key)
            .collect();
        keys.sort();
        keys
    }

    #[test]
    fn a_field_an_outsider_uses_leaks_from_a_struct_that_guards_its_others() {
        let (sample, _, _) = queue();
        assert_eq!(keys(&sample), ["p::queue::RunQueue::items"]);
        let graph = Graph::new(&sample.program);
        assert_eq!(
            check(&sample.program, &graph, None)[0].picture,
            Picture::Spread {
                owner: "p::queue::RunQueue".into(),
                field: "items".into(),
                modules: vec![(1, "p::sched".into())],
                others: vec!["kept: head, limit".into()],
            }
        );
    }

    #[test]
    fn a_getter_is_seen_through_and_free_code_in_the_same_file_is_an_outsider() {
        let (mut sample, admit, head) = queue();
        let queue = sample.program.items[head.index()].owner;
        let run_queue = sample.program.items[head.index()].parent.unwrap();
        let getter = sample.member(run_queue, queue, "RunQueue::head", ItemKind::Function);
        sample.refer(getter, head);
        let hands_out = |copies: bool| crate::analysis::Wrapper::Accessor {
            lent: if copies { vec![] } else { vec![head] },
            copied: if copies { vec![head] } else { vec![] },
            to_read: true,
        };
        sample.program.wrappers.insert(getter, hands_out(false));
        let drained = sample.item(queue, "drained", ItemKind::Function);
        sample.refer(drained, getter);
        sample.refer(admit, getter);
        assert_eq!(
            keys(&sample),
            ["p::queue::RunQueue::head", "p::queue::RunQueue::items"]
        );
        // `fn head(&self) -> usize { self.head }` hands out a copy.
        sample.program.wrappers.insert(getter, hands_out(true));
        assert_eq!(keys(&sample), ["p::queue::RunQueue::items"]);
    }

    #[test]
    fn a_borrow_a_getter_lends_is_no_leak_where_its_caller_only_reads_it() {
        let (mut sample, admit, head) = queue();
        let queue = sample.program.items[head.index()].owner;
        let run_queue = sample.program.items[head.index()].parent.unwrap();
        // `fn head(&self) -> &Head { &self.head }`
        let getter = sample.member(run_queue, queue, "RunQueue::head", ItemKind::Function);
        sample.refer(getter, head);
        let lends = crate::analysis::Wrapper::Accessor {
            lent: vec![head],
            copied: vec![],
            to_read: true,
        };
        sample.program.wrappers.insert(getter, lends);
        // `*queue.head()`
        sample.read(admit, getter);
        assert_eq!(keys(&sample), ["p::queue::RunQueue::items"]);
        // `queue.head().advance()`
        sample.refer(admit, getter);
        assert_eq!(
            keys(&sample),
            ["p::queue::RunQueue::head", "p::queue::RunQueue::items"]
        );
    }

    #[test]
    fn taking_a_copy_of_a_field_is_no_leak_but_the_field_is_not_kept() {
        let (mut sample, admit, head) = queue();
        sample.read(admit, head);
        assert_eq!(keys(&sample), ["p::queue::RunQueue::items"]);
        let limit = ItemId::new(head.index() + 1);
        sample.read(admit, limit);
        assert_eq!(keys(&sample), Vec::<String>::new());
    }

    #[test]
    fn a_marker_field_is_not_one_a_struct_keeps() {
        let (mut sample, admit, head) = queue();
        let limit = ItemId::new(head.index() + 1);
        sample.refer(admit, head);
        let queue = sample.program.items[head.index()].owner;
        let run_queue = sample.program.items[head.index()].parent.unwrap();
        let marker = sample.member(run_queue, queue, "RunQueue::_owner", ItemKind::Field);
        sample.program.items[marker.index()].holds_nothing = true;
        assert_eq!(
            keys(&sample),
            ["p::queue::RunQueue::head", "p::queue::RunQueue::items"]
        );
        sample.refer(admit, limit);
        assert_eq!(keys(&sample), Vec::<String>::new());
    }

    #[test]
    fn a_struct_that_keeps_nothing_or_does_nothing_guards_nothing() {
        let (mut sample, admit, head) = queue();
        let limit = ItemId::new(head.index() + 1);
        sample.refer(admit, head);
        sample.refer(admit, limit);
        assert_eq!(keys(&sample), Vec::<String>::new());
        let (mut sample, _, _) = queue();
        for item in &mut sample.program.items {
            item.takes_self = false;
        }
        assert_eq!(keys(&sample), Vec::<String>::new());
    }

    #[test]
    fn a_method_that_only_touches_a_marker_does_no_work() {
        let (mut sample, _, head) = queue();
        // `full`, the queue's only method that takes `self`, now touches
        // only its `PhantomData`.
        let full = ItemId::new(head.index() + 2);
        sample
            .program
            .references
            .retain(|reference| reference.holder != Some(full));
        let queue = sample.program.items[head.index()].owner;
        let run_queue = sample.program.items[head.index()].parent.unwrap();
        let marker = sample.member(run_queue, queue, "RunQueue::_owner", ItemKind::Field);
        sample.program.items[marker.index()].holds_nothing = true;
        sample.refer(full, marker);
        assert_eq!(keys(&sample), Vec::<String>::new());
        sample.program.items[marker.index()].holds_nothing = false;
        assert_eq!(keys(&sample), ["p::queue::RunQueue::items"]);
    }

    #[test]
    fn a_constructor_that_takes_the_value_it_makes_is_no_working_method() {
        let (mut sample, _, head) = queue();
        // `full`, the queue's only method that takes `self`.
        let full = ItemId::new(head.index() + 2);
        sample.program.items[full.index()].constructor = true;
        assert_eq!(keys(&sample), Vec::<String>::new());
        sample.program.items[full.index()].constructor = false;
        assert_eq!(keys(&sample), ["p::queue::RunQueue::items"]);
    }
}
