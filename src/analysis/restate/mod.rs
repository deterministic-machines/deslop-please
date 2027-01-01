//! What several functions each write out, though one of their own could say
//! it once for all: a rounding, a test, a lookup and what its failure means.
//!
//! [`say`] gives each expression what it says and how much that is, [`read`]
//! every expression and every run of statements of a function, [`text`] how
//! one is written, and [`words`] what they take names to mean. What is left
//! is to choose: which repeats would be less to read with a name.

mod read;
mod say;
mod stands;
mod text;
mod words;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::code::Code;
use super::items::Index;
use super::lang;
use super::{ItemId, Program, Restatement};
use crate::ir::{DefKind, Kind, Node, Passing, Type, last};
use read::{Block, Place, Reading};
use say::{Class, Sayings};

/// Places that all say the same.
struct Repeat {
    class: Class,
    sites: Vec<Site>,
}

/// One place that says something a function of its own could say.
#[derive(Clone)]
struct Site {
    function: ItemId,
    /// The places it is made of: an expression, or the parts of a block that
    /// it runs in turn.
    places: Vec<usize>,
    /// What a call in its stead would read: the function, its inputs, and a
    /// local for each that it binds for the code after it.
    call: usize,
    /// It is all that its function says.
    whole: bool,
    /// Its function is written the same as another of the repeat, and who
    /// calls one can call the other as it is.
    copied: bool,
}

impl Site {
    /// What is left to read in its stead once what it says has a name.
    fn left(&self) -> usize {
        if self.copied { 0 } else { self.call }
    }
}

pub(super) fn find(program: &Program, code: &Code<'_>) -> Vec<Restatement> {
    let mut read: Vec<Reading> = Vec::new();
    for place in &code.places {
        if let (Some(function), Some(def)) = (place.holder, place.def)
            && def.kind == DefKind::Function
            && !place.test
            && !place.bench
            && !place
                .file
                .is_some_and(|file| stands_on_its_own(&program.files[file.index()].path))
        {
            let known = read
                .iter()
                .position(|reading| reading.language == place.language);
            let at = known.unwrap_or_else(|| {
                read.push(Reading::new(&code.index, place.language));
                read.len() - 1
            });
            read[at].function(function, def);
        }
    }
    read.into_iter()
        .flat_map(|reading| restated(&code.index, reading))
        .collect()
}

/// What is worth a name of all that the functions of one language say.
fn restated(index: &Index<'_>, reading: Reading<'_, '_>) -> Vec<Restatement> {
    let Reading {
        mut sayings,
        places,
        blocks,
        ..
    } = reading;
    let mut said: HashMap<Class, Vec<Site>> = HashMap::new();
    for (at, place) in places.iter().enumerate() {
        if !place.stands_alone || !sayings.weight(place.class).can_move(place.last) {
            continue;
        }
        if place.assigns.len() > 1 {
            continue;
        }
        said.entry(place.class).or_default().push(Site {
            function: place.function,
            places: vec![at],
            call: 1 + place.inputs + place.assigns.len(),
            whole: place.whole,
            copied: false,
        });
        // One step on a part of something is as likely to mean something else
        // of another part.
        let of_part = place
            .of_part
            .filter(|&class| sayings.weight(class).steps > 1);
        if let Some(class) = of_part {
            said.entry(class).or_default().push(Site {
                function: place.function,
                places: vec![at],
                call: 2,
                whole: false,
                copied: false,
            });
        }
    }
    let repeated = repeated_parts(&blocks, &places);
    for block in &blocks {
        for run in runs(block, &repeated) {
            let Some((class, site)) = run_of(block, run, &places, &mut sayings) else {
                continue;
            };
            let weight = sayings.weight(class);
            let last = site.places.last().is_some_and(|&last| places[last].last);
            if weight.can_move(last) {
                said.entry(class).or_default().push(site);
            }
        }
    }
    let mut choice = Choice {
        index,
        places: &places,
        taken: HashSet::new(),
        named: HashMap::new(),
    };
    let mut candidates: Vec<(usize, Repeat)> = said
        .into_iter()
        .flat_map(|(class, sites)| {
            let repeats = choice.repeats(sayings.weight(class), sites);
            repeats
                .into_iter()
                .map(move |sites| Repeat { class, sites })
        })
        .filter_map(|repeat| {
            let saved = choice.saved(sayings.weight(repeat.class), &repeat.sites)?;
            Some((saved, repeat))
        })
        .collect();
    // What is most worth a name first; of two as worth it, the larger, and
    // then the first written.
    candidates.sort_by_key(|(saved, repeat)| {
        let words = sayings.weight(repeat.class).words;
        let Site { places, .. } = &repeat.sites[0];
        let size = (Reverse(words), Reverse(places.len()));
        (Reverse(*saved), size, places[0], repeat.class)
    });
    candidates
        .into_iter()
        .filter_map(|(_, repeat)| choice.take(sayings.weight(repeat.class), repeat.sites))
        .collect()
}

/// What the parts of blocks say in more than one function.
fn repeated_parts(blocks: &[Block], places: &[Place<'_>]) -> HashSet<Class> {
    let mut first: HashMap<Class, ItemId> = HashMap::new();
    let mut repeated = HashSet::new();
    for part in blocks.iter().flat_map(|block| &block.parts) {
        let (class, function) = (part.says.class, places[part.place].function);
        if *first.entry(class).or_insert(function) != function {
            repeated.insert(class);
        }
    }
    repeated
}

/// The most parts of a run, unless it is all of a stretch of them: how long
/// it takes to read every run grows with the square of this.
const LONGEST: usize = 32;

/// Every run of two parts or more of `block`, each part of which another
/// function says too.
fn runs(block: &Block, repeated: &HashSet<Class>) -> Vec<Range<usize>> {
    let parts = &block.parts;
    let mut runs = Vec::new();
    let mut start = 0;
    for stretch in parts.split(|part| !repeated.contains(&part.says.class)) {
        let end = start + stretch.len();
        let ends = |from: usize| from + 2..=end.min(from + LONGEST);
        runs.extend((start..end).flat_map(|from| ends(from).map(move |to| from..to)));
        if stretch.len() > LONGEST {
            runs.push(start..end);
        }
        start = end + 1;
    }
    runs
}

fn run_of<'w>(
    block: &Block,
    run: Range<usize>,
    places: &[Place<'w>],
    sayings: &mut Sayings<'w>,
) -> Option<(Class, Site)> {
    let parts = &block.parts[run.clone()];
    // What a run starts or ends with is its own, and not a line that each of
    // the functions logs in its words.
    let ends = [&parts[0], &parts[parts.len() - 1]];
    if run.len() < block.parts.len() && ends.iter().any(|end| sayings.is_bare(end.says.class)) {
        return None;
    }
    let after = &block.parts[run.end..];
    // What only lives to the end of its block, like a lock that it holds,
    // would be gone when a function of its own returns.
    let lives_on = |part: &read::Part| {
        let node = places[part.place].node;
        node.kind == Kind::Let && node.name().len() > 1 && node.name().starts_with('_')
    };
    if !after.is_empty() && parts.iter().any(lives_on) {
        return None;
    }
    let said = sayings.block(parts.iter().map(|part| part.says.clone()).collect());
    let from = parts[0].binds_from;
    let inputs = said.locals.iter().filter(|&&local| local < from).count();
    let until = after.first().map_or(from, |part| part.binds_from);
    let mut outputs: HashSet<i32> = after
        .iter()
        .flat_map(|part| &part.says.locals)
        .copied()
        .filter(|local| (from..until).contains(local))
        .collect();
    // A function gives back one value, which can't borrow from another that
    // is gone when it returns.
    let borrows = |output: &i32| {
        let part = parts.iter().rfind(|part| part.binds_from <= *output);
        part.is_some_and(|part| {
            let mut locals = part.says.locals.iter();
            locals.any(|local| (from..part.binds_from).contains(local))
        })
    };
    let assigned = parts.iter().flat_map(|part| &places[part.place].assigns);
    outputs.extend(assigned.filter(|&&local| local < from));
    if outputs.len() > 1 || block.may_borrow && outputs.iter().any(borrows) {
        return None;
    }
    let site = Site {
        function: places[parts[0].place].function,
        places: parts.iter().map(|part| part.place).collect(),
        call: 1 + inputs + outputs.len(),
        whole: block.whole && run.len() == block.parts.len(),
        copied: false,
    };
    Some((said.class, site))
}

/// Whether a file is a test's, a program that tests run, or an example: each
/// stands on its own, so that it can be read without the others.
fn stands_on_its_own(path: &str) -> bool {
    let mut parts = path.split('/');
    parts.any(|part| matches!(part, "benches" | "examples" | "test" | "tests"))
}

/// What has a name so far.
struct Choice<'a, 'w> {
    index: &'a Index<'w>,
    places: &'a [Place<'w>],
    /// The places that what is chosen is written in.
    taken: HashSet<usize>,
    /// How many words fewer a place has once the chosen parts of it have a name.
    named: HashMap<usize, usize>,
}

/// Whether a name is worth learning for the words it saves. One for a
/// calculation or a test saves working it out too. One for calls that only
/// hand values on does not, so a call of it has to read as half of them.
fn is_worth(saved: usize, weight: say::Weight, words: usize, call: usize, named: bool) -> bool {
    let rule = !weight.acts && (named || weight.steps > 2);
    match weight.computes {
        true => saved > 3 || saved == 3 && rule,
        false => saved > 5 && words >= 2 * call,
    }
}

impl<'w> Choice<'_, 'w> {
    /// `sites`, and every few of them that are copies with what can call one
    /// of those.
    fn repeats(&self, weight: say::Weight, sites: Vec<Site>) -> Vec<Vec<Site>> {
        let mut written: HashMap<(String, Vec<&str>), Vec<usize>> = HashMap::new();
        for (at, site) in sites.iter().enumerate() {
            if let Some(as_copied) = self.as_copied(site) {
                written.entry(as_copied).or_default().push(at);
            }
        }
        let mut copies: Vec<Vec<usize>> = written.into_values().collect();
        copies.sort_unstable();
        let with_callers = |copies: Vec<usize>| {
            let callable = self.names(weight, &sites[copies[0]]);
            let sites = sites.iter().enumerate();
            let sites = sites.map(|(at, site)| Site {
                copied: copies.binary_search(&at).is_ok(),
                ..site.clone()
            });
            sites.filter(|site| site.copied || callable).collect()
        };
        let mut repeats: Vec<Vec<Site>> = copies
            .into_iter()
            .filter(|copies| copies.len() > 1)
            .map(with_callers)
            .collect();
        if sites.len() > 1 {
            repeats.push(sites);
        }
        repeats
    }

    /// The function that `site` is all of as it is written, with the names of
    /// what it takes and gives and of what its macros hold: a class says
    /// nothing of those. Only a function of no type and no trait can go.
    fn as_copied(&self, site: &Site) -> Option<(String, Vec<&str>)> {
        let def = self.index.def(site.function);
        if !site.whole || def.of.is_some() || def.implements.is_some() {
            return None;
        }
        let body = self.body(site.function);
        let mut names = Vec::new();
        for node in &body {
            lang::walk(node, &mut |node, _| names.extend(node.symbol.as_deref()));
        }
        let taken = def.params.iter().filter_map(|param| param.ty.as_ref());
        for ty in taken.chain(&def.ty).flat_map(Type::walk) {
            names.push(ty.symbol.as_deref().unwrap_or(&ty.name));
        }
        Some((text::lettered(&body), names))
    }

    fn body(&self, function: ItemId) -> Vec<&'w Node> {
        match &self.index.def(function).body {
            Some(body) if body.kind == Kind::Block => body.children.iter().collect(),
            body => body.iter().collect(),
        }
    }

    /// What is written at `site`, with the locals that stand for a value
    /// where who calls its function can't see that.
    fn nodes(&self, site: &Site) -> Vec<&'w Node> {
        if site.copied {
            return self.body(site.function);
        }
        let places = site.places.iter();
        places.map(|&place| self.places[place].node).collect()
    }

    /// How many words fewer there are to read once what `sites` say has a
    /// name, when that is worth it.
    fn saved(&self, weight: say::Weight, sites: &[Site]) -> Option<usize> {
        let mut functions = HashSet::new();
        let sites: Vec<&Site> = sites
            .iter()
            .filter(|site| functions.insert(self.twins(site.function)))
            .collect();
        let known = sites.iter().map(|site| self.saved_inside(site)).max()?;
        let words = weight.words.saturating_sub(known);
        let named = sites.iter().position(|site| self.names(weight, site));
        if sites.len() < 2 || named.is_none() && weight.steps < 2 {
            return None;
        }
        // Two functions that do the same are one of ours, whatever they do.
        let whole = sites.iter().filter(|site| site.whole).count();
        let call = sites.iter().map(|site| site.left()).min()?;
        let ours = weight.is_ours(call.saturating_sub(1));
        if (whole < 2 || weight.steps < 2) && !ours {
            return None;
        }
        // One short expression that only two places say is as soon read as a
        // name for it is learned.
        let short = sites[0].places.len() == 1 && !weight.is_long();
        if sites.len() == 2 && short && named.is_none() && whole < 2 {
            return None;
        }
        // What is made from nothing is a constant, unless it is worked out.
        if sites.iter().all(|site| site.call == 1) && !weight.computes {
            return None;
        }
        let calls = sites.iter().enumerate();
        let calls = calls.filter(|&(at, _)| Some(at) != named);
        let (written, read) = calls.fold((0, 0), |(written, read), (_, site)| {
            (written + words, read + site.left())
        });
        let read = read + if named.is_none() { words } else { 0 };
        let saved = written.checked_sub(read)?;
        is_worth(saved, weight, words, call, named.is_some()).then_some(saved)
    }

    /// How many words fewer a site has by what is chosen inside it.
    fn saved_inside(&self, site: &Site) -> usize {
        let places = site.places.iter();
        places.filter_map(|place| self.named.get(place)).sum()
    }

    /// Chooses what those of `sites` say that nothing chosen holds, when that
    /// is still worth a name.
    fn take(&mut self, weight: say::Weight, mut sites: Vec<Site>) -> Option<Restatement> {
        sites.retain(|site| {
            let first = site.places[0];
            let held = self
                .holders(first)
                .any(|holder| self.taken.contains(&holder));
            !held && !site.places.iter().any(|place| self.taken.contains(place))
        });
        self.saved(weight, &sites)?;
        for site in &sites {
            let holders: Vec<usize> = self.holders(site.places[0]).collect();
            for holder in holders {
                *self.named.entry(holder).or_default() += weight.words.saturating_sub(site.call);
            }
            self.taken.extend(&site.places);
        }
        let as_written = |site: &&Site| {
            let mut places = site.places.iter();
            places.all(|&place| self.places[place].as_written)
        };
        let plainest = sites.iter().filter(as_written).min_by_key(|site| {
            let length = text::as_written(&self.nodes(site)).len();
            (!self.names(weight, site), length)
        });
        let nodes = self.nodes(plainest.unwrap_or(&sites[0]));
        let (named, written): (Vec<&Site>, Vec<&Site>) =
            sites.iter().partition(|site| self.names(weight, site));
        let at = |site: &Site| (site.function, self.places[site.places[0]].node.line);
        Some(Restatement {
            says: text::as_written(&nodes),
            key: text::lettered(&nodes),
            named: named.into_iter().map(at).collect(),
            written: written.into_iter().map(at).collect(),
        })
    }

    /// The places that hold `place`, from the smallest.
    fn holders(&self, place: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(self.places[place].within, |&at| self.places[at].within)
    }

    /// Whether the function that `site` is in is a name for what it says,
    /// which code that has the same inputs can call.
    fn names(&self, weight: say::Weight, site: &Site) -> bool {
        let params = &self.index.def(site.function).params;
        // What borrows all of a value to change it can't be called while a
        // part of that is in use.
        let borrows_all = params
            .iter()
            .any(|param| param.receiver && param.passing == Some(Passing::MutableBorrow));
        site.copied || site.whole && weight.computes && !borrows_all
    }

    /// What is one for two functions that do the same with a value that they
    /// borrow, borrow to change or take: no function could say it for both.
    fn twins(&self, function: ItemId) -> (Option<&str>, &str) {
        let def = self.index.def(function);
        let name = last(&def.name);
        if !def.params.iter().any(|param| param.receiver) {
            return (Some(&def.symbol), name);
        }
        let held = name.strip_prefix("into_").or(name.strip_prefix("as_"));
        let name = held.unwrap_or(name);
        let name = name.strip_suffix("_mut").unwrap_or(name);
        let name = name.strip_suffix("_ref").unwrap_or(name);
        (def.of.as_deref().or(def.inside.as_deref()), name)
    }
}
