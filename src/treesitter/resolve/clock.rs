//! The calls by which tests use the real clock. A reference in test code
//! that no workspace item answers is read through its file's imports into
//! the path its language names it by, and looked up among what keeps time.
//! What a test does under a fake clock is left out, and so is a wait of zero,
//! which only yields.

use crate::model::{ClockUse, FileId, ItemId, Language};
use crate::treesitter::summary::{
    FileSummary, ImportKind, ModuleScope, RawImport, RawRef, RawRefKind, ReceiverExpr,
};

use super::Resolver;

/// What a call does with time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Clock {
    /// Waits for real time to pass, or reads the real clock.
    Real,
    /// Puts a fake clock in the real one's place for the code around it.
    Fake,
}

use Clock::{Fake, Real};

/// What keeps time in Rust. A timeout, such as `tokio::time::timeout`, only
/// bounds a wait for something else, and is not here.
const RUST: &[(&str, Clock)] = &[
    ("std::thread::sleep", Real),
    ("std::thread::sleep_ms", Real),
    ("std::thread::park_timeout", Real),
    ("std::time::Instant::now", Real),
    ("std::time::SystemTime::now", Real),
    ("tokio::time::sleep", Real),
    ("tokio::time::sleep_until", Real),
    ("tokio::time::interval", Real),
    ("tokio::time::interval_at", Real),
    ("tokio::time::Instant::now", Real),
    ("async_std::task::sleep", Real),
    ("chrono::Utc::now", Real),
    ("chrono::Local::now", Real),
    ("tokio::time::pause", Fake),
    ("tokio::time::advance", Fake),
];

/// In Go, `time.After` and `time.NewTimer` mostly bound a wait in a
/// `select`, as a timeout does, and are not here.
const GO: &[(&str, Clock)] = &[
    ("time.Sleep", Real),
    ("time.Tick", Real),
    ("time.NewTicker", Real),
    ("time.AfterFunc", Real),
    ("time.Now", Real),
    ("time.Since", Real),
    ("time.Until", Real),
    ("testing/synctest.Test", Fake),
    ("testing/synctest.Run", Fake),
];

const PYTHON: &[(&str, Clock)] = &[
    ("time.sleep", Real),
    ("asyncio.sleep", Real),
    ("time.time", Real),
    ("time.time_ns", Real),
    ("time.monotonic", Real),
    ("time.monotonic_ns", Real),
    ("time.perf_counter", Real),
    ("time.perf_counter_ns", Real),
    ("datetime.datetime.now", Real),
    ("datetime.datetime.utcnow", Real),
    ("datetime.datetime.today", Real),
    ("datetime.date.today", Real),
    ("freezegun.freeze_time", Fake),
    ("time_machine.travel", Fake),
];

/// The timers and clocks every JavaScript runtime has, Node's modules of
/// them, and the test frameworks' fake timers.
const TYPESCRIPT: &[(&str, Clock)] = &[
    ("setTimeout", Real),
    ("setInterval", Real),
    ("timers.setTimeout", Real),
    ("timers.setInterval", Real),
    ("timers/promises.setTimeout", Real),
    ("timers/promises.setInterval", Real),
    ("Date.now", Real),
    ("performance.now", Real),
    ("perf_hooks.performance.now", Real),
    ("vi.useFakeTimers", Fake),
    ("vitest.vi.useFakeTimers", Fake),
    ("jest.useFakeTimers", Fake),
    ("@jest/globals.jest.useFakeTimers", Fake),
    ("sinon.useFakeTimers", Fake),
    ("@sinonjs/fake-timers.install", Fake),
];

/// A call of what keeps time, found in a file.
pub(super) struct Found {
    call: &'static str,
    clock: Clock,
    line: u32,
    holder: Option<ItemId>,
    zero: bool,
}

/// What keeps time that `raw`, a reference in `summary`'s file, names.
pub(super) fn found(summary: &FileSummary, raw: &RawRef, holder: Option<ItemId>) -> Option<Found> {
    let table = keeping_time(summary.language);
    let name = match &raw.kind {
        RawRefKind::Path(segments) => segments.last()?,
        RawRefKind::MemberAccess { member, .. } => member,
    };
    if !table
        .iter()
        .any(|(call, _)| parts(call).last() == Some(name.as_str()))
    {
        return None;
    }
    let written = written(&raw.kind)?;
    let (first, rest) = written.split_first()?;
    let mut path = imported(summary, raw.scope, first).unwrap_or_else(|| vec![(*first).to_owned()]);
    path.extend(rest.iter().map(|&part| part.to_owned()));
    let &(call, clock) = table
        .iter()
        .find(|(name, _)| parts(name).eq(path.iter().map(String::as_str)))?;
    Some(Found {
        call,
        clock,
        line: raw.line,
        holder,
        zero: raw.last_argument_zero,
    })
}

impl Resolver {
    /// Keeps of `found`, in file `index`, the calls of the real clock that
    /// wait more than zero or read it, and that no fake clock stands in for:
    /// one set up outside any item stands in for the whole file, one set up
    /// in an item for what is written inside it.
    pub(super) fn keep_real_clocks(
        &mut self,
        index: usize,
        summary: &FileSummary,
        found: Vec<Found>,
    ) {
        let paused = summary
            .decls
            .iter()
            .filter(|decl| decl.clock_paused)
            .filter_map(|decl| self.item_of(index, decl.local_id))
            .map(Some);
        let fakes: Vec<Option<ItemId>> = found
            .iter()
            .filter(|found| found.clock == Fake)
            .map(|found| found.holder)
            .chain(paused)
            .collect();
        for found in found {
            let faked = fakes.iter().any(|fake| match (fake, found.holder) {
                (None, _) => true,
                (Some(fake), Some(holder)) => self.is_inside(holder, *fake),
                (Some(_), None) => false,
            });
            if found.clock == Real && !found.zero && !faked {
                self.clock_uses.push(ClockUse {
                    file: FileId::new(index),
                    line: found.line,
                    holder: found.holder,
                    call: found.call,
                });
            }
        }
    }

    /// Whether code in `holder`, in file `index`, is a benchmark's, which
    /// times what it runs as its work: a benchmark target's, or a Go
    /// `Benchmark` function's.
    pub(super) fn benchmark(&self, index: usize, holder: Option<ItemId>) -> bool {
        let context = &self.files[index];
        context.benchmark
            || holder.is_some_and(|holder| {
                self.tree.node(context.entry.module).language == Some(Language::Go)
                    && self.items[holder.index()].name.starts_with("Benchmark")
            })
    }

    /// Whether `item` is `outer`, or written inside it.
    fn is_inside(&self, item: ItemId, outer: ItemId) -> bool {
        std::iter::successors(Some(item), |&item| self.items[item.index()].parent)
            .take(16)
            .any(|item| item == outer)
    }
}

fn keeping_time(language: Language) -> &'static [(&'static str, Clock)] {
    match language {
        Language::Rust => RUST,
        Language::Go => GO,
        Language::Python => PYTHON,
        Language::TypeScript => TYPESCRIPT,
    }
}

/// `std::thread::sleep`, `testing/synctest.Test`: a name's parts.
fn parts(name: &str) -> impl Iterator<Item = &str> {
    name.split(['/', '.', ':']).filter(|part| !part.is_empty())
}

/// The path a reference is written as: `thread::sleep`, `time.Sleep`.
fn written(kind: &RawRefKind) -> Option<Vec<&str>> {
    match kind {
        RawRefKind::Path(segments) => Some(segments.iter().map(String::as_str).collect()),
        RawRefKind::MemberAccess {
            receiver, member, ..
        } => {
            let mut path = receiver_path(receiver)?;
            path.push(member);
            Some(path)
        }
    }
}

fn receiver_path(receiver: &ReceiverExpr) -> Option<Vec<&str>> {
    match receiver {
        ReceiverExpr::Path(segments) => Some(segments.iter().map(String::as_str).collect()),
        ReceiverExpr::Local(name) => Some(vec![name]),
        ReceiverExpr::FieldChain { base, fields } => {
            let mut path = receiver_path(base)?;
            path.extend(fields.iter().map(String::as_str));
            Some(path)
        }
        ReceiverExpr::SelfValue | ReceiverExpr::CallResult { .. } | ReceiverExpr::Unknown => None,
    }
}

/// The path `name` stands for in `scope` of `summary`'s file, by an import
/// there or in a scope around it.
fn imported(summary: &FileSummary, scope: ModuleScope, name: &str) -> Option<Vec<String>> {
    let mut scopes = std::iter::successors(Some(scope), |scope| match scope {
        ModuleScope::FileRoot => None,
        ModuleScope::Inline(local) => summary
            .inline_modules
            .iter()
            .find(|module| module.local_id == *local)
            .map(|module| module.parent),
    });
    scopes.find_map(|scope| {
        summary
            .imports
            .iter()
            .filter(|import| import.scope == scope)
            .find_map(|import| {
                binding(import, summary.language).filter(|(alias, _)| *alias == name)
            })
            .map(|(_, path)| path)
    })
}

/// The name an import binds, and the path it stands for.
fn binding(import: &RawImport, language: Language) -> Option<(&str, Vec<String>)> {
    let mut path = match (&import.raw_specifier, language) {
        // `node:timers/promises` is `timers/promises`.
        (Some(specifier), Language::TypeScript) => {
            let specifier = specifier.strip_prefix("node:").unwrap_or(specifier);
            specifier.split('/').map(str::to_owned).collect()
        }
        _ => import.path_segments.clone(),
    };
    match &import.kind {
        ImportKind::Namespace { alias } | ImportKind::Default { alias } => Some((alias, path)),
        ImportKind::Named { name, alias } => {
            // Rust writes the name in the path: `use std::time::Instant as Now`.
            if language != Language::Rust {
                path.push(name.clone());
            }
            Some((alias.as_deref().unwrap_or(name), path))
        }
        ImportKind::Glob | ImportKind::SideEffect => None,
    }
}
