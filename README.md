# deslop-please

[![slop](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fdeterministic-machines%2Fdeslop-please%2Fbadges%2Fslop.json)](https://github.com/deterministic-machines/deslop-please/actions/workflows/ci.yml?query=branch%3Amain)
[![test](https://github.com/deterministic-machines/deslop-please/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/deterministic-machines/deslop-please/actions/workflows/ci.yml?query=branch%3Amain)
[![crates.io](https://img.shields.io/crates/v/deslop-please.svg)](https://crates.io/crates/deslop-please)
[![crates.io downloads](https://img.shields.io/crates/d/deslop-please?label=crates.io%20downloads)](https://crates.io/crates/deslop-please)
[![release downloads](https://img.shields.io/github/downloads/deterministic-machines/deslop-please/total?label=release%20downloads)](https://github.com/deterministic-machines/deslop-please/releases)

An opinionated linter to remove sloppy code. It follows [*A Philosophy of Software Design*](https://www.amazon.com/Philosophy-Software-Design-John-Ousterhout/dp/1732102201): 
**deep** modules, **narrow** interfaces. 


### Install

Bash:
```bash
curl -fsSL https://raw.githubusercontent.com/deterministic-machines/deslop-please/main/install.sh | sh
```

Cargo:
```bash
cargo install deslop-please
```

Nix:
```bash
nix run github:deterministic-machines/deslop-please
```

Supports Rust, TypeScript, JavaScript, Go, Python, Swift, Java, Kotlin and C++. More languages are welcome as long as they have a [`tree-sitter`](https://tree-sitter.github.io/tree-sitter/) grammar.

```bash
> deslop-please

error[field-leak]: `RunQueue::items` is known outside `RunQueue`: 4 places in 2 modules
  --> src/sched/policy.rs:7:1
  = note: src/sched/policy.rs:7:1: `runqueue::sched::policy::admit`
  = note: src/sched/policy.rs:12:1: `runqueue::sched::policy::next`
  = note: src/sched/report.rs:4:1: `runqueue::sched::report::backlog`
  = note: src/sched/report.rs:8:1: `runqueue::sched::report::drained`
    runqueue::queue::ring::RunQueue
      items ◀━┳━ 2  runqueue::sched::policy
              ┗━ 2  runqueue::sched::report
      also known outside: head
      kept: limit

deslop-please: 65535 errors, well done!
```

Pass `--lang` to check one language (`rust`, `typescript`/`ts`/`js`, `go`, `python`/`py`, `swift`, `java`, `kotlin`/`kt`, `cpp`/`c++`):

```bash
deslop-please --lang ts
```

For C++, run `deslop-please --lang cpp` from the source root or inside a
CMake project. A nested CMake directory with its own `project(...)` starts
a separate scan. Directories form the module tree. The frontend reads `.cc`,
`.cpp`, `.cxx`, `.hh`, `.hpp`, and `.hxx`, and follows quoted includes
relative to the including file to find project-local `.h` headers. In a
mixed-language root, automatic C++ discovery requires a root
`CMakeLists.txt` or a C++ source or header with one of those six extensions
directly in the root.

Cross-file calls and field accesses contribute to architecture findings when
their targets can be resolved. The frontend joins matching header declarations
and out-of-line definitions. Overloaded calls, members inherited from a base
class, templates, macro expansion, build-selected preprocessor branches, and
configured include paths are outside this initial coverage. Clock checks
recognize qualified uses of standard chrono clocks and thread sleeps in
`test/`, `tests/`, and files whose names begin with `test_` or whose stems end
with `_test` or `_tests`.

### It's not my fault 

Sure, let's just mute them:

```bash
deslop-please --update-allow .deslop-please.allow  
deslop-please --allow .deslop-please.allow 
```

To ignore every result from a lint, name it with `--ignore`:

```bash
deslop-please --ignore wide-directory
deslop-please --ignore wide-directory,long-file
```

You can also repeat `--ignore`. Ignored results are left out of text, JSON,
SARIF, and `--update-allow` output, and do not affect the exit status.

### Bring your own frontend

The lints read an IR of the workspace, not the source. Write it out instead
of linting, or lint one another tool wrote; [docs/ir.md](docs/ir.md)
describes it:

```bash
deslop-please --write-ir workspace.ir.jsonl
deslop-please --from-ir workspace.ir.jsonl
```

### Add to your `AGENTS.md`

```markdown
-  Run [`deslop-please`](https://github.com/deterministic-machines/deslop-please) to check for sloppy code structure.
-  Errors flagged by `deslop-please` must be fixed from first principles, don't do mechanical moves to hide them.
    - `module-cycle` & `tangle`: what is the indented layer of abstraction? Which module should be at which layer?
    - `field-leak` & `shallow-module`: Why we have these fields/functions at all? What are the patterns of use? Can they be hidden behind a narrow interface? Don't fix each leak one at a time, fix them holistically.
    - `time-in-test`: what is the test waiting for? Wait for that itself, or pass the clock in and let the test set it.
    - `repeated-work`: who works it out first, and how can its interface hand over the result? A check can give the parsed value, and a helper can take it.
    - `repeated-logic`: what does it mean, and which module should know that? Name it there for what it means, not for its steps. When it has a name already, call that.
    - Draw a diagram to help user understand the before and proposed after structure.
```

## Why they are sloppy 

They are really just one single idea: **deep** modules, **narrow** interfaces.

Deep modules hide the details from you and your agents, so you only need to care about the narrow interface.

### module-cycle

![module-cycle: before, modules kinds and socket use each other, though listen, Stream::new and BACKLOG_MOST only form a chain; after, BACKLOG_MOST moves into kinds and only socket uses kinds](docs/module-cycle.svg)


### tangle

![tangle: before, Tasks in kernel and Timers in its child module timers know each other, with no module cycle; after, tick in kernel calls both and Timers no longer knows Tasks](docs/tangle.svg)

### field-leak

![field-leak: before, functions in sched push to, index and bump the items and head of RunQueue; after, they call push, pop and backlog, and only RunQueue works on its fields](docs/field-leak.svg)

### shallow-module


![shallow-module: before, app calls 9 of the 15 functions of store; after, it calls new, load and summary, and the rest are hidden behind them](docs/shallow-module.svg)

### time-in-test

A test that sleeps or reads the clock is guessing at a timing the interface doesn't tell it.

![time-in-test: before, the test drains starts its work and sleeps 100 ms, hoping the work is done; after, it joins the thread the work runs on and waits exactly as long as the work takes](docs/time-in-test.svg)

### repeated-work

When a function has the same work done twice on the same input, some interface on the way threw the result away. Here `is_short` parses `text` to check it, and `summary` parses it again:

```
error[repeated-work]: `app::summary` has `app::words` done twice on `text`
  --> src/lib.rs:15:1
  = note: src/lib.rs:12:1: `is_short`, which calls `words` at src/lib.rs:9:1
  = note: src/lib.rs:15:1: `words`
    app::summary
      ┣━▶ 12  is_short ━▶ words
      ┗━▶ 15  words
```

Parse once, and let `is_short` take the words. An error means that:

- one path through the function runs the work twice, directly or through one helper, and nothing in between changes the input;
- one result would do for both: the first is not changed, stored or given away before the second;
- the work grows with its input and depends on nothing else, such as a file, a clock, a lock or another crate.

Where the code does not settle one of these, it stays quiet. It reads only Rust, where `mut` tells what may change.

### repeated-logic

When several functions write out the same calculation, test or run of steps, no interface says what it means. A reader has to compare them to learn that they are the same, and a change to one leaves the others behind. Here `protect` and `overlaps` work out where a page starts, and `page_of` is a name for that already:

```
error[repeated-logic]: `app::page_of` is `at - at % PAGE`, which is written out in 2 places more
  --> src/lib.rs:24:1
  = note: src/lib.rs:9:1: `app::page_of`
  = note: src/lib.rs:18:1: `app::protect`
  = note: src/lib.rs:24:1: `app::overlaps`
    at - at % PAGE
      ┣━▶  9  page_of
      ┣━▶ 18  protect
      ┗━▶ 24  overlaps
```

Call the function that says it, or give it a name where its meaning belongs. An error means that:

- the code is the same whatever its locals are called, and however it borrows, groups or turns it: `a < b` and `b > a` are one, and so are `page.start` and a local that holds it. `parse::<u8>()` and `parse::<u64>()` are two;
- it says something of your program, not only of the language or its library: `items.iter().map(..).collect()` is no finding;
- a function could say it: it needs few inputs, gives one value, and does not hold a lock, leave a loop or return for the code around it;
- with a name there is less to read, counting the call and what it is given. One short expression has to be in three places for that, unless a function says it already.

Tests, examples and benchmarks may repeat themselves. It reads every language.

## License

MIT
