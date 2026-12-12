//! The calls by which tests use the real clock: a node in test code whose
//! symbol is outside the workspace and is, in its language's table, what
//! keeps time. What a test does under a fake clock is left out, and so is a
//! wait of zero, which only yields, and a benchmark's, which times what it
//! runs as its work.

use super::code::{Code, Place};
use super::lang::{self, is_callee};
use super::{ClockUse, FileId, ItemId, Language, Program};
use crate::ir::{Kind, Node, Type};

/// What a call does with time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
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

/// The JVM's clocks and sleeps, as Java and Kotlin name them: `java.lang`
/// needs no import, so `Thread.sleep` is written as it is. Kotlin's
/// coroutines wait with `delay`, which `runTest` runs on virtual time.
const JVM: &[(&str, Clock)] = &[
    ("Thread.sleep", Real),
    ("java.lang.Thread.sleep", Real),
    ("System.currentTimeMillis", Real),
    ("java.lang.System.currentTimeMillis", Real),
    ("System.nanoTime", Real),
    ("java.lang.System.nanoTime", Real),
    ("java.time.Instant.now", Real),
    ("java.time.LocalDate.now", Real),
    ("java.time.LocalDateTime.now", Real),
    ("java.time.LocalTime.now", Real),
    ("java.time.OffsetDateTime.now", Real),
    ("java.time.ZonedDateTime.now", Real),
    ("java.time.Clock.system", Real),
    ("java.time.Clock.systemUTC", Real),
    ("java.time.Clock.systemDefaultZone", Real),
    ("java.util.concurrent.TimeUnit.NANOSECONDS.sleep", Real),
    ("java.util.concurrent.TimeUnit.MICROSECONDS.sleep", Real),
    ("java.util.concurrent.TimeUnit.MILLISECONDS.sleep", Real),
    ("java.util.concurrent.TimeUnit.SECONDS.sleep", Real),
    ("java.util.concurrent.TimeUnit.MINUTES.sleep", Real),
    ("kotlinx.coroutines.delay", Real),
    ("kotlin.system.measureTimeMillis", Real),
    ("kotlinx.coroutines.test.runTest", Fake),
    ("kotlinx.coroutines.test.advanceTimeBy", Fake),
    ("kotlinx.coroutines.test.advanceUntilIdle", Fake),
];

/// Swift standard library, Foundation, Dispatch and POSIX clocks/timers.
const SWIFT: &[(&str, Clock)] = &[
    ("Task.sleep", Real),
    ("Thread.sleep", Real),
    ("Foundation.Thread.sleep", Real),
    ("sleep", Real),
    ("usleep", Real),
    ("nanosleep", Real),
    ("Darwin.sleep", Real),
    ("Darwin.usleep", Real),
    ("Glibc.sleep", Real),
    ("Glibc.usleep", Real),
    ("Date.now", Real),
    ("Foundation.Date.now", Real),
    ("CFAbsoluteTimeGetCurrent", Real),
    ("CACurrentMediaTime", Real),
    ("ContinuousClock.now", Real),
    ("SuspendingClock.now", Real),
    ("DispatchTime.now", Real),
    ("DispatchWallTime.now", Real),
    ("DispatchQueue.main.asyncAfter", Real),
    ("Timer.scheduledTimer", Real),
    ("Foundation.Timer.scheduledTimer", Real),
];

fn keeping_time(language: Language) -> &'static [(&'static str, Clock)] {
    match language {
        Language::Rust => RUST,
        Language::Go => GO,
        Language::Python => PYTHON,
        Language::TypeScript => TYPESCRIPT,
        Language::Swift => SWIFT,
        Language::Java | Language::Kotlin => JVM,
    }
}

/// `std::thread::sleep`, `testing/synctest.Test`: a name's parts.
fn parts(name: &str) -> impl Iterator<Item = &str> {
    name.split(['/', '.', ':']).filter(|part| !part.is_empty())
}

/// A call of what keeps time, found in a file.
struct Found<'w> {
    call: &'static str,
    clock: Clock,
    line: u32,
    holder: Option<ItemId>,
    callbacks: Vec<&'w Node>,
    zero: bool,
}

/// Every use of the real clock in test code.
pub(super) fn uses(program: &Program, code: &Code<'_>) -> Vec<ClockUse> {
    let mut by_file: Vec<(Vec<Found<'_>>, Vec<Option<ItemId>>)> = (0..program.files.len())
        .map(|_| Default::default())
        .collect();
    for place in &code.places {
        let Some(file) = place.file else { continue };
        let (found, paused) = &mut by_file[file.index()];
        if place
            .def
            .is_some_and(|def| def.annotations.iter().any(starts_paused))
        {
            paused.push(place.holder);
        }
        if place.test && !place.bench {
            found.extend(calls(code, place));
        }
    }
    let mut uses = Vec::new();
    for (index, (found, paused)) in by_file.into_iter().enumerate() {
        let fakes: Vec<_> = found
            .iter()
            .filter(|found| found.clock == Fake)
            .map(|found| (found.holder, found.callbacks.last().copied()))
            .chain(paused.into_iter().map(|holder| (holder, None)))
            .collect();
        for found in found {
            let faked = fakes.iter().any(|(fake, callback)| {
                let in_holder = match (fake, found.holder) {
                    (None, _) => true,
                    (Some(fake), Some(holder)) => is_inside(program, holder, *fake),
                    (Some(_), None) => false,
                };
                in_holder
                    && callback.is_none_or(|scope| {
                        found
                            .callbacks
                            .iter()
                            .any(|&inside| std::ptr::eq(scope, inside))
                    })
            });
            if found.clock == Real && !found.zero && !faked {
                uses.push(ClockUse {
                    file: FileId::new(index),
                    line: found.line,
                    holder: found.holder,
                    call: found.call,
                });
            }
        }
    }
    uses
}

/// The calls of what keeps time written in `place`: nodes whose symbol is
/// outside the workspace and in the table of its language.
fn calls<'w>(code: &Code<'w>, place: &Place<'w>) -> Vec<Found<'w>> {
    let Some(language) = place.language else {
        return Vec::new();
    };
    let table = keeping_time(language);
    let mut found = Vec::new();
    for root in &place.nodes {
        lang::walk(root, &mut |node, above| {
            let Some(symbol) = &node.symbol else { return };
            if code.index.item(Some(symbol)).is_some() {
                return;
            }
            let Some(&(call, clock)) = table.iter().find(|(name, _)| parts(name).eq(parts(symbol)))
            else {
                return;
            };
            let call_args = is_callee(node, above)
                .then(|| above.last().and_then(|call| call.children.get(1..)))
                .flatten();
            // `Instant.now(clock)` / `LocalDate.now(clock)` inject a `Clock`
            // rather than reading the system clock. Only 0-arg `now()` or
            // `now(ZoneId/ZoneOffset)` reads the real clock.
            if matches!(language, Language::Java | Language::Kotlin)
                && call.starts_with("java.time.")
                && call.ends_with(".now")
                && let Some(args) = call_args
                && !args.is_empty()
                && (call == "java.time.Instant.now"
                    || !args
                        .iter()
                        .any(|arg| holds_zone(code, Some(place), arg, BINDINGS)))
            {
                return;
            }
            let zero = call_args
                .and_then(|args| match language {
                    // Swift sleep calls take the duration first (`Task.sleep(for: .seconds(5), tolerance: .zero)`).
                    Language::Swift => args.first(),
                    _ => args.last(),
                })
                .is_some_and(written_zero);
            found.push(Found {
                call,
                clock,
                line: node.line,
                holder: place.holder,
                callbacks: if language == Language::TypeScript {
                    callbacks(above, clock)
                } else {
                    Vec::new()
                },
                zero,
            });
        });
    }
    found
}

/// JavaScript test callbacks can share a file or line. Their IR nodes keep
/// their lexical scopes distinct, even when they have the same line number.
fn callbacks<'w>(above: &[&'w Node], clock: Clock) -> Vec<&'w Node> {
    let mut scopes: Vec<_> = above
        .iter()
        .copied()
        .filter(|node| node.kind == Kind::Closure)
        .collect();
    // A setup hook configures the clock for the surrounding suite (or file).
    if clock == Fake
        && let Some([parent, _]) = above.windows(2).rfind(|pair| pair[1].kind == Kind::Closure)
        && is_setup_hook(parent)
    {
        scopes.pop();
    }
    scopes
}

fn is_setup_hook(call: &Node) -> bool {
    call.kind == Kind::Call
        && call.children.first().is_some_and(|callee| {
            matches!(
                callee.symbol.as_deref().unwrap_or_else(|| callee.name()),
                "beforeEach"
                    | "beforeAll"
                    | "vitest.beforeEach"
                    | "vitest.beforeAll"
                    | "@jest/globals.beforeEach"
                    | "@jest/globals.beforeAll"
            )
        })
}

/// Whether an annotation starts a test with its clock paused:
/// `#[tokio::test(start_paused = true)]`.
fn starts_paused(annotation: &Node) -> bool {
    let Some((callee, arguments)) = annotation.children.split_first() else {
        return false;
    };
    let test = callee.name() == "test" || callee.name().ends_with("::test");
    test && annotation.kind == Kind::Call
        && arguments.iter().any(|argument| {
            argument.name().split_whitespace().collect::<String>() == "start_paused=true"
        })
}

/// How many names a `java.time.*.now(arg)` argument is followed through to
/// the value it is bound to.
const BINDINGS: u8 = 8;

/// Whether a JVM `java.time.*.now(arg)` argument holds a `ZoneId` or
/// `ZoneOffset`, which still reads the real clock, rather than an injected
/// `Clock`. A local, or a workspace constant or field, is known by the type
/// written on it, or failing one by the value it is bound to; a call of a
/// workspace function by the type it returns. What cannot be told is taken
/// for a `Clock`. `place` holds the locals, and is `None` in the value of a
/// workspace item.
fn holds_zone(code: &Code<'_>, place: Option<&Place<'_>>, node: &Node, depth: u8) -> bool {
    let Some(depth) = depth.checked_sub(1) else {
        return false;
    };
    if node.kind == Kind::Local {
        return match place.and_then(|place| binding(place, node)) {
            Some((Some(ty), _)) => zone_type(ty),
            Some((None, Some(value))) => holds_zone(code, place, value, depth),
            _ => false,
        };
    }
    let target = match node.kind {
        Kind::Call => node.children.first(),
        _ => Some(node),
    };
    if let Some(item) = target.and_then(|target| code.index.item(target.symbol.as_deref())) {
        let def = code.index.def(item);
        return match (&def.ty, &def.body) {
            (Some(ty), _) => zone_type(ty),
            (None, Some(value)) if node.kind != Kind::Call => holds_zone(code, None, value, depth),
            _ => false,
        };
    }
    zone_argument(node)
}

/// What the local `node` names was declared with in `place`: the type written
/// on it and the value it is bound to, from the last `let` of its name above
/// it, or else from the parameter of its name.
fn binding<'w>(place: &Place<'w>, local: &Node) -> Option<(Option<&'w Type>, Option<&'w Node>)> {
    let name = local.name();
    let mut found = None;
    for root in &place.nodes {
        lang::walk(root, &mut |node, _| {
            if node.kind == Kind::Let && node.name() == name && node.line <= local.line {
                found = Some((node.ty.as_ref(), node.children.first()));
            }
        });
    }
    found.or_else(|| {
        let param = place.def?.params.iter().find(|param| param.name == name)?;
        Some((param.ty.as_ref(), None))
    })
}

/// Whether a type is `ZoneId` or `ZoneOffset`.
fn zone_type(ty: &Type) -> bool {
    let name = ty.symbol.as_deref().unwrap_or(&ty.name);
    matches!(parts(name).last(), Some("ZoneId" | "ZoneOffset"))
}

/// Whether a JVM `java.time.*.now(arg)` argument is obviously a `ZoneId` or
/// `ZoneOffset` (which still reads the real clock) rather than an injected
/// `Clock`.
fn zone_argument(node: &Node) -> bool {
    let target = match node.kind {
        Kind::Call => node.children.first(),
        _ => Some(node),
    };
    let Some(target) = target else { return false };
    if let Some(symbol) = target.symbol.as_deref() {
        let mut iter = parts(symbol);
        if iter.any(|segment| matches!(segment, "ZoneId" | "ZoneOffset")) {
            return true;
        }
    }
    matches!(target.name(), "ZoneId" | "ZoneOffset")
        || target.children.first().is_some_and(|base| {
            matches!(base.name(), "ZoneId" | "ZoneOffset")
                || base
                    .symbol
                    .as_deref()
                    .is_some_and(|s| parts(s).any(|seg| matches!(seg, "ZoneId" | "ZoneOffset")))
        })
}

/// Whether an argument is written as zero: `0`, `0.0`, `0u64`,
/// `Duration::ZERO`, or a call of one such, as `Duration::from_millis(0)` is.
fn written_zero(node: &Node) -> bool {
    match node.kind {
        Kind::Lit => {
            let text = node.name().trim();
            // A number's digits end where its suffix starts: `0u64`, `0.0f32`, `0n`.
            let digits = text
                .split(|c: char| c.is_ascii_alphabetic())
                .next()
                .unwrap_or_default()
                .replace('_', "");
            digits.contains('0') && digits.chars().all(|c| c == '0' || c == '.')
        }
        Kind::Name | Kind::Field => {
            let name = node.name();
            name == "ZERO"
                || name.ends_with("::ZERO")
                || name.ends_with(".ZERO")
                || name == "zero"
                || name == ".zero"
                || name.ends_with(".zero")
        }
        Kind::Call => match node.children.as_slice() {
            [_, only] => written_zero(only),
            _ => false,
        },
        _ => false,
    }
}

/// Whether `item` is `outer`, or written inside it.
fn is_inside(program: &Program, item: ItemId, outer: ItemId) -> bool {
    std::iter::successors(Some(item), |&item| program.items[item.index()].parent)
        .take(16)
        .any(|item| item == outer)
}

#[cfg(test)]
mod tests {
    use super::written_zero;
    use crate::ir::{Kind, Node};

    fn lit(text: &str) -> Node {
        Node::named(Kind::Lit, 1, text)
    }

    fn call(callee: &str, argument: Node) -> Node {
        Node::new(Kind::Call, 1).with(vec![Node::named(Kind::Name, 1, callee), argument])
    }

    #[test]
    fn a_wait_of_zero_is_written_as_a_zero_or_a_call_of_one() {
        let zeros = [
            lit("0"),
            lit("0.0"),
            lit("0u64"),
            lit("0_000"),
            lit(".0"),
            Node::named(Kind::Name, 1, "Duration::ZERO"),
            Node::named(Kind::Name, 1, "std::time::Duration::ZERO"),
            Node::named(Kind::Name, 1, ".zero"),
            Node::named(Kind::Field, 1, "ZERO").with(vec![Node::named(Kind::Name, 1, "Duration")]),
            Node::named(Kind::Field, 1, "zero").with(vec![Node::named(Kind::Name, 1, "Duration")]),
            call("Duration::from_millis", lit("0")),
            call("Duration::from_secs_f64", lit("0.0")),
            call(".seconds", lit("0")),
        ];
        for zero in &zeros {
            assert!(written_zero(zero), "{zero:?}");
        }
        let more = [
            lit("10"),
            lit("0.5"),
            lit("1e-3"),
            Node::named(Kind::Local, 1, "period"),
            call("Duration::from_millis", lit("10")),
            Node::named(Kind::Op, 1, "*")
                .with(vec![lit("10"), Node::named(Kind::Field, 1, "Millisecond")]),
            Node::new(Kind::Closure, 1),
            Node::named(Kind::Name, 1, "done"),
        ];
        for more in &more {
            assert!(!written_zero(more), "{more:?}");
        }
    }
}
