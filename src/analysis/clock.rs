//! The calls by which tests use the real clock: a node in test code whose
//! symbol is outside the workspace and is, in its language's table, what
//! keeps time. What a test does under a fake clock is left out, and so is a
//! wait of zero, which only yields, a wait without end, which only something
//! else ends, and a benchmark's, which times what it runs as its work.

use super::code::{Code, Place};
use super::lang::{self, is_callee};
use super::{ClockUse, FileId, ItemId, Language, Program};
use crate::ir::{DefKind, Kind, Node, Type};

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

const CPP: &[(&str, Clock)] = &[
    ("std::this_thread::sleep_for", Real),
    ("std::this_thread::sleep_until", Real),
    ("std::chrono::steady_clock::now", Real),
    ("std::chrono::system_clock::now", Real),
    ("std::chrono::high_resolution_clock::now", Real),
];

/// .NET's clocks, timers and waits, written as they are with the implicit
/// `using System;` of most projects, or with their whole names.
const CSHARP: &[(&str, Clock)] = &[
    ("Thread.Sleep", Real),
    ("System.Threading.Thread.Sleep", Real),
    ("Task.Delay", Real),
    ("System.Threading.Tasks.Task.Delay", Real),
    ("DateTime.Now", Real),
    ("DateTime.UtcNow", Real),
    ("DateTime.Today", Real),
    ("System.DateTime.Now", Real),
    ("System.DateTime.UtcNow", Real),
    ("System.DateTime.Today", Real),
    ("DateTimeOffset.Now", Real),
    ("DateTimeOffset.UtcNow", Real),
    ("System.DateTimeOffset.Now", Real),
    ("System.DateTimeOffset.UtcNow", Real),
    ("TimeProvider.System", Real),
    ("System.TimeProvider.System", Real),
    ("Stopwatch.StartNew", Real),
    ("Stopwatch.GetTimestamp", Real),
    ("System.Diagnostics.Stopwatch.StartNew", Real),
    ("System.Diagnostics.Stopwatch.GetTimestamp", Real),
    ("Environment.TickCount", Real),
    ("Environment.TickCount64", Real),
    ("System.Environment.TickCount", Real),
    ("System.Environment.TickCount64", Real),
];

/// The calls of a table that can be handed the clock they read, and how a
/// clock among what they are given is told.
struct HandedAClock {
    calls: &'static [&'static str],
    told: Told,
}

enum Told {
    /// It is anything but a value of one of these types, which leave the call
    /// reading the real clock: `LocalDate.now(clock)` reads `clock`,
    /// `LocalDate.now(zone)` the real clock in `zone`.
    Unless(&'static [&'static str]),
    /// It is a value of one of these types: `Task.Delay(wait, time)` waits on
    /// `time`, `Task.Delay(wait, cancellation)` on the real clock.
    By(&'static [&'static str]),
}

impl Told {
    /// Whether there is a clock among `args`; `is_of` says whether a value is
    /// of one of some types.
    fn any(&self, args: &[Node], is_of: impl Fn(&Node, &[&str]) -> bool) -> bool {
        let any_of = |types| args.iter().any(|arg| is_of(arg, types));
        match self {
            Told::Unless(real) => !args.is_empty() && !any_of(real),
            Told::By(clocks) => any_of(clocks),
        }
    }
}

const JVM_HANDED_A_CLOCK: HandedAClock = HandedAClock {
    calls: &[
        "java.time.Instant.now",
        "java.time.LocalDate.now",
        "java.time.LocalDateTime.now",
        "java.time.LocalTime.now",
        "java.time.OffsetDateTime.now",
        "java.time.ZonedDateTime.now",
    ],
    told: Told::Unless(&["java.time.ZoneId", "java.time.ZoneOffset"]),
};

const CSHARP_HANDED_A_CLOCK: HandedAClock = HandedAClock {
    calls: &["Task.Delay", "System.Threading.Tasks.Task.Delay"],
    told: Told::By(&["TimeProvider", "FakeTimeProvider"]),
};

fn handed_a_clock(language: Language) -> &'static HandedAClock {
    match language {
        Language::Java | Language::Kotlin => &JVM_HANDED_A_CLOCK,
        Language::CSharp => &CSHARP_HANDED_A_CLOCK,
        _ => &HandedAClock {
            calls: &[],
            told: Told::By(&[]),
        },
    }
}

fn keeping_time(language: Language) -> &'static [(&'static str, Clock)] {
    match language {
        Language::Cpp => CPP,
        Language::CSharp => CSHARP,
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

/// Whether `symbol`, written in a file with `globs`, is `name` of a table:
/// as it is, or as what one of the globs gives, so `Instant.now` after
/// `import java.time.*` is `java.time.Instant.now`, and after `import
/// org.joda.time.*` is not. Two globs cannot both give a type or a field,
/// but each may give an overload of one function, so a name of one segment
/// is read through the file's only glob.
fn names(name: &str, symbol: &str, globs: &[String]) -> bool {
    if parts(name).eq(parts(symbol)) {
        return true;
    }
    if globs.len() > 1 && parts(symbol).nth(1).is_none() {
        return false;
    }
    globs
        .iter()
        .any(|glob| parts(name).eq(parts(glob).chain(parts(symbol))))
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
            let Some(&(call, clock)) = table
                .iter()
                .find(|(name, _)| names(name, symbol, place.globs))
            else {
                return;
            };
            let call_args = is_callee(node, above)
                .then(|| above.last().and_then(|call| call.children.get(1..)))
                .flatten();
            // A call that can be handed a clock reads that clock instead of
            // the real one, unless it is given none, or given a value the IR
            // shows is of a type that leaves it on the real clock. A value
            // whose type cannot be told is taken for a clock: a report on an
            // injected clock costs more than a missed one.
            let given = handed_a_clock(language);
            if given.calls.contains(&call)
                && let Some(args) = call_args
                && given.told.any(args, |arg, types| {
                    is_of(code, Some(place), arg, types, BINDINGS)
                })
            {
                return;
            }
            let zero = call_args
                .and_then(|args| match language {
                    // Swift sleep calls take the duration first (`Task.sleep(for: .seconds(5), tolerance: .zero)`),
                    // and `Task.Delay` a token after it.
                    Language::Swift | Language::CSharp => args.first(),
                    _ => args.last(),
                })
                .is_some_and(|wait| {
                    written_zero(wait) || (language == Language::CSharp && written_endless(wait))
                });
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

/// How many names a value is followed through to the value it is bound to.
const BINDINGS: u8 = 8;

/// Whether the value `node` is of one of `types`, as the IR tells it. A
/// local, or a field or constant of the workspace, is known by the type
/// written on it, or failing one by the value it is bound to; a call of a
/// workspace function by the type it returns; a value outside the workspace
/// by the type it is a member of, as `ZoneId.of("UTC")` and `ZoneOffset.UTC`
/// are. What cannot be told is of none. `place` holds the locals, and is
/// `None` in the value of a workspace def.
fn is_of(
    code: &Code<'_>,
    place: Option<&Place<'_>>,
    node: &Node,
    types: &[&str],
    depth: u8,
) -> bool {
    let Some(depth) = depth.checked_sub(1) else {
        return false;
    };
    match node.kind {
        // A cast says the type; `!!` leaves it to the value.
        Kind::View => {
            return match &node.ty {
                Some(ty) => names_type(ty, types),
                None => node
                    .children
                    .first()
                    .is_some_and(|value| is_of(code, place, value, types, depth)),
            };
        }
        Kind::Local => {
            return match place.and_then(|place| binding(place, node)) {
                Some((Some(ty), _)) => names_type(ty, types),
                Some((None, Some(value))) => is_of(code, place, value, types, depth),
                _ => false,
            };
        }
        _ => {}
    }
    let target = match node.kind {
        Kind::Call => node.children.first(),
        _ => Some(node),
    };
    let Some(target) = target else { return false };
    if let Some(item) = code.index.item(target.symbol.as_deref()) {
        let def = code.index.def(item);
        let call = node.kind == Kind::Call;
        return match (def.kind, &def.ty, &def.body) {
            (DefKind::Function, Some(ty), _) if call => names_type(ty, types),
            (DefKind::Field | DefKind::Constant, Some(ty), _) if !call => names_type(ty, types),
            (DefKind::Field | DefKind::Constant, None, Some(value)) if !call => {
                is_of(code, None, value, types, depth)
            }
            _ => false,
        };
    }
    member_of(target, types)
}

/// What the local `node` names was declared with in `place`: the type written
/// on it and the value it is bound to, from the last `let` of its name above
/// it in a scope around it, or else from the parameter of its name.
fn binding<'w>(place: &Place<'w>, local: &Node) -> Option<(Option<&'w Type>, Option<&'w Node>)> {
    let name = local.name();
    let mut scopes: Vec<&Node> = Vec::new();
    for root in &place.nodes {
        lang::walk(root, &mut |node, above| {
            if std::ptr::eq(node, local) {
                scopes = above.to_vec();
            }
        });
    }
    let mut found = None;
    for root in &place.nodes {
        lang::walk(root, &mut |node, above| {
            let in_scope = above
                .last()
                .is_none_or(|parent| scopes.iter().any(|scope| std::ptr::eq(*scope, *parent)));
            if node.kind == Kind::Let && node.name() == name && node.line <= local.line && in_scope
            {
                found = Some((node.ty.as_ref(), node.children.first()));
            }
        });
    }
    found.or_else(|| {
        let param = place.def?.params.iter().find(|param| param.name == name)?;
        Some((param.ty.as_ref(), None))
    })
}

/// Whether `ty` is one of `types`: by its symbol when the producer gave one,
/// else by the last part of its name.
fn names_type(ty: &Type, types: &[&str]) -> bool {
    is_named(ty.symbol.as_deref(), &ty.name, types)
}

/// Whether a value from outside the workspace is a member of one of `types`:
/// `ZoneId.of("UTC")`, `ZoneOffset.UTC`.
fn member_of(target: &Node, types: &[&str]) -> bool {
    let owner = target.symbol.as_deref().and_then(|symbol| {
        let (owner, _) = symbol.rsplit_once(['.', ':', '/'])?;
        Some(owner.trim_end_matches(':'))
    });
    owner.is_some_and(|owner| is_named(Some(owner), owner, types))
        || target
            .children
            .first()
            .is_some_and(|base| is_named(base.symbol.as_deref(), base.name(), types))
}

/// Whether what is written `name`, standing for `symbol` when known, is one
/// of `types`.
fn is_named(symbol: Option<&str>, name: &str, types: &[&str]) -> bool {
    types.iter().any(|ty| match symbol {
        Some(symbol) => parts(symbol).eq(parts(ty)),
        None => parts(name).last() == parts(ty).last(),
    })
}

/// Whether an argument is written as zero: `0`, `0.0`, `0u64`,
/// `Duration::ZERO`, or a call of one such, as `Duration::from_millis(0)` is.
fn written_zero(node: &Node) -> bool {
    match node.kind {
        Kind::Lit => {
            let text = node.name().trim();
            if !text.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
                return false;
            }
            let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
            let number = hex.unwrap_or_else(|| {
                ["0b", "0B", "0o", "0O"]
                    .iter()
                    .find_map(|prefix| text.strip_prefix(prefix))
                    .unwrap_or(text)
            });
            let digits = number
                .split_once(|c: char| {
                    c.is_ascii_alphabetic() && !(hex.is_some() && c.is_ascii_hexdigit())
                })
                .map_or(number, |(digits, _)| digits);
            digits.contains('0') && digits.chars().all(|c| matches!(c, '0' | '.' | '_' | '\''))
        }
        Kind::Name | Kind::Field => {
            let name = node.name();
            name == "ZERO"
                || name.ends_with("::ZERO")
                || name.ends_with(".ZERO")
                || name == "Zero"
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

/// Whether a .NET wait is written to last until something else ends it:
/// `Timeout.Infinite`, `Timeout.InfiniteTimeSpan` or `-1`.
fn written_endless(node: &Node) -> bool {
    match node.kind {
        Kind::Field | Kind::Name => matches!(node.name(), "Infinite" | "InfiniteTimeSpan"),
        Kind::Op => {
            node.name() == "-"
                && matches!(node.children.as_slice(), [one] if one.kind == Kind::Lit && one.name() == "1")
        }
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
            lit("0x0'0u"),
            lit("0b0"),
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
            call("std::chrono::milliseconds", lit("0x10")),
            lit("0X0A"),
            lit("0b0010"),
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
