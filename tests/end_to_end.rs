//! End-to-end tests of `deslop-please` on small workspaces across Rust,
//! TypeScript/JavaScript, Go, Python, Swift, Java and Kotlin.
//!
//! A fixture family is a base workspace in `tests/fixtures/<family>` and its
//! variants in `tests/variants/<family>/<variant>`, each holding only the files
//! it changes: restructurings that must report the same keys, and a fix.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TOOL: &str = "deslop-please";
const PROGRAM: &str = env!("CARGO_BIN_EXE_deslop-please");

/// A copy of `fixture`, with `variant`'s files over it, to run `test` in.
fn workspace(fixture: &str, variant: Option<&str>, test: &str) -> PathBuf {
    let copy = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    if copy.exists() {
        std::fs::remove_dir_all(&copy).unwrap();
    }
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    copy_directory(&tests.join("fixtures").join(fixture), &copy);
    if let Some(variant) = variant {
        copy_directory(&tests.join("variants").join(fixture).join(variant), &copy);
    }
    copy
}

fn copy_directory(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_directory(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(workspace: &Path, arguments: &[&str]) -> Run {
    run_with(workspace, &[], arguments)
}

/// A run with `variables` set in its environment, and the test's own.
fn run_with(workspace: &Path, variables: &[(&str, &str)], arguments: &[&str]) -> Run {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(PROGRAM)
        .args(arguments)
        .current_dir(workspace)
        // CI sets CARGO_TERM_COLOR=always; the tests read plain text.
        .env("CARGO_TERM_COLOR", "never")
        .envs(variables.iter().copied())
        .output()
        .unwrap();
    let run = Run {
        code: status.code(),
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
    };
    let variables: Vec<String> = variables
        .iter()
        .map(|(name, value)| format!("{name}='{value}' "))
        .collect();
    eprintln!(
        "$ {}{TOOL} {}\n{}{}",
        variables.concat(),
        arguments.join(" "),
        run.stdout,
        run.stderr
    );
    run
}

/// A run with nothing on `PATH`: analysis must not spawn a subprocess.
fn run_without_path(workspace: &Path, arguments: &[&str]) -> Run {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(PROGRAM)
        .args(arguments)
        .current_dir(workspace)
        .env_clear()
        .env("PATH", "")
        .output()
        .unwrap();
    Run {
        code: status.code(),
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
    }
}

/// `lint key` for every diagnostic in `workspace`, as the allow file lists them.
fn keys(workspace: &Path) -> Vec<String> {
    configured_keys(workspace, &[])
}

/// The keys of the configuration that `flags` choose.
fn configured_keys(workspace: &Path, flags: &[&str]) -> Vec<String> {
    let allow = workspace.with_extension("keys");
    let mut arguments = vec!["--update-allow", allow.to_str().unwrap()];
    arguments.extend(flags);
    let update = run(workspace, &arguments);
    assert_eq!(update.code, Some(0));
    let mut keys: Vec<String> = std::fs::read_to_string(&allow)
        .unwrap()
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect();
    keys.sort();
    keys
}

/// The keys of `family`'s base, or of one of its variants, for what they say
/// of its structure.
fn variant_keys(family: &str, variant: Option<&str>) -> Vec<String> {
    let test = format!("{family}-{}", variant.unwrap_or("base"));
    let workspace = workspace(family, variant, &test);
    configured_keys(&workspace, &["--ignore", "repeated-logic"])
}

#[test]
fn runs_without_any_external_toolchain_on_path() {
    let workspace = workspace("field_leak", None, "no-tools");
    let result = run_without_path(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(
        result
            .stdout
            .contains("error[field-leak]: `RunQueue::items` is known outside `RunQueue`")
    );
    assert!(result.stderr.is_empty(), "{}", result.stderr);
}

#[test]
fn clean_workspace_exits_zero() {
    let workspace = workspace("clean", None, "clean");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(0));
    assert!(result.stdout.contains(&format!("{TOOL}: ok")));
}

#[test]
fn version_flag_prints_version() {
    let workspace = workspace("clean", None, "version");
    for flag in ["--version", "-V", "version"] {
        let result = run(&workspace, &[flag]);
        assert_eq!(result.code, Some(0), "{flag}");
        assert_eq!(
            result.stdout.trim(),
            format!("{TOOL} {}", env!("CARGO_PKG_VERSION")),
            "{flag}"
        );
        assert!(result.stderr.is_empty(), "{flag}");
    }
}

#[test]
fn json_output_reports_diagnostics() {
    let clean_workspace = workspace("clean", None, "json-clean");
    let result = run(&clean_workspace, &["--json"]);
    assert_eq!(result.code, Some(0));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(value["ok"], true);
    assert_eq!(value["count"], 0);
    assert_eq!(value["fixed_allowed"], 0);
    assert_eq!(value["diagnostics"], serde_json::json!([]));

    let leak_workspace = workspace("field_leak", None, "json-field-leak");
    let result = run(&leak_workspace, &["--json", "--ignore", "repeated-logic"]);
    assert_eq!(result.code, Some(1));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["count"], 2);
    let diagnostics = value["diagnostics"].as_array().unwrap();
    assert_eq!(diagnostics.len(), 2);
    assert!(
        diagnostics
            .iter()
            .all(|d| d["lint"] == "field-leak" && d["file"].is_string() && d["line"].is_number())
    );
}

#[test]
fn sarif_output_reports_diagnostics() {
    let clean_workspace = workspace("clean", None, "sarif-clean");
    let result = run(&clean_workspace, &["--sarif"]);
    assert_eq!(result.code, Some(0));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(value["version"], "2.1.0");
    assert_eq!(
        value["$schema"],
        "https://json.schemastore.org/sarif-2.1.0.json"
    );
    let run_obj = &value["runs"][0];
    assert_eq!(run_obj["tool"]["driver"]["name"], TOOL);
    assert_eq!(
        run_obj["tool"]["driver"]["rules"].as_array().unwrap().len(),
        9
    );
    assert_eq!(run_obj["results"], serde_json::json!([]));

    let leak_workspace = workspace("field_leak", None, "sarif-field-leak");
    let result = run(&leak_workspace, &["--sarif", "--ignore", "repeated-logic"]);
    assert_eq!(result.code, Some(1));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    let results = value["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|r| {
        r["ruleId"] == "field-leak"
            && r["level"] == "error"
            && r["partialFingerprints"]["deslop-please/v1"].is_string()
            && r["locations"][0]["physicalLocation"]["artifactLocation"]["uri"].is_string()
            && r["locations"][0]["physicalLocation"]["region"]["startLine"].is_number()
    }));

    let cycle_workspace = workspace("module_cycle", None, "sarif-module-cycle");
    let result = run(&cycle_workspace, &["--sarif"]);
    assert_eq!(result.code, Some(1));
    let value: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
    let results = value["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["ruleId"], "module-cycle");
    assert_eq!(results[0]["relatedLocations"].as_array().unwrap().len(), 2);
}

#[test]
fn a_leaked_field_leaks_however_it_is_reached_and_not_once_the_type_does_the_work() {
    let run_queue = run(&workspace("field_leak", None, "field_leak"), &[]);
    assert_eq!(run_queue.code, Some(1));
    assert!(run_queue.stdout.contains(
        "error[field-leak]: `RunQueue::items` is known outside `RunQueue`: 4 places in 2 modules"
    ));
    // `backlog` and `drained` only read `head`.
    assert!(run_queue.stdout.contains(
        "    runqueue::queue::ring::RunQueue\n\
         \x20     items ◀━┳━ 2  runqueue::sched::policy\n\
         \x20             ┗━ 2  runqueue::sched::report\n\
         \x20     also known outside: head\n\
         \x20     kept: limit\n"
    ));
    let leaked = [
        "field-leak runqueue::queue::ring::RunQueue::head",
        "field-leak runqueue::queue::ring::RunQueue::items",
    ];
    for variant in [
        "getters",
        "let_getters",
        "pasted",
        "tuple_getter",
        "trait_getters",
    ] {
        assert_eq!(
            variant_keys("field_leak", Some(variant)),
            leaked,
            "{variant}"
        );
    }
    // A getter written for a trait hands out its type's field like one
    // written in the type's own `impl`, and the note names the impl.
    let trait_getters = run(
        &workspace("field_leak", Some("trait_getters"), "field_leak_trait"),
        &[],
    );
    assert!(trait_getters.stdout.contains(
        "= note: src/sched/policy.rs:7:1: `runqueue::sched::policy::admit`, \
         through `<RunQueue as View>::items_mut`"
    ));
    // `all_pub` has no private field that syntax-only analysis can prove is
    // kept (preventing false positives on all-`pub` DTOs); the rest either move
    // work into the type, forward through a field, only read a value, or reach
    // the fields only through a trait bound, which names no type.
    for variant in [
        "all_pub",
        "real",
        "passed_on",
        "read",
        "lent_read",
        "trait_bound",
    ] {
        assert_eq!(
            variant_keys("field_leak", Some(variant)),
            Vec::<String>::new(),
            "{variant}"
        );
    }
}

#[test]
fn lending_getter_bound_to_a_local_and_field_forwarding_to_getter_still_leak() {
    let workspace = workspace("field_leak", Some("getters"), "let-bind-getter");
    let ring = workspace.join("src/queue/ring.rs");
    std::fs::write(
        &ring,
        "pub struct Task(pub u32);\n\
         pub struct RunQueue {\n\
             items: Vec<Task>,\n\
             bytes: Vec<u8>,\n\
             tag: &'static str,\n\
             limit: usize,\n\
         }\n\
         impl RunQueue {\n\
             pub fn new(limit: usize) -> Self {\n\
                 Self { items: Vec::new(), bytes: Vec::new(), tag: \"\", limit }\n\
             }\n\
             pub fn full(&self) -> bool { self.items.len() >= self.limit }\n\
             pub fn items(&self) -> &Vec<Task> { &self.items }\n\
             pub fn bytes(&self) -> &[u8] { &self.bytes }\n\
             pub fn tag(&self) -> &str { self.tag }\n\
         }\n",
    )
    .unwrap();
    let policy = workspace.join("src/sched/policy.rs");
    std::fs::write(
        &policy,
        "use crate::queue::RunQueue;\n\
         pub fn peek(queue: &RunQueue) {\n\
             let _items = queue.items();\n\
             let _bytes = queue.bytes();\n\
             let _tag = queue.tag();\n\
         }\n",
    )
    .unwrap();
    let report = workspace.join("src/sched/report.rs");
    std::fs::write(
        &report,
        "use crate::queue::RunQueue;\npub fn ok(_: &RunQueue) {}\n",
    )
    .unwrap();
    // `&Vec<Task>` leaks; plain-data `&[u8]` (on `Vec<u8>`) and `Copy` `&str` field do not.
    assert_eq!(
        keys(&workspace),
        ["field-leak runqueue::queue::ring::RunQueue::items"]
    );

    // A forwarder delegating `self.inner.items()` to an accessor still leaks `inner`'s field,
    // and `Self::new()` return-type resolution catches leaks through `let q = Self::new(...)`.
    std::fs::write(
        &ring,
        "pub struct Task(pub u32);\n\
         pub struct Inner { pub(crate) items: Vec<Task>, limit: usize }\n\
         impl Inner {\n\
             pub fn new(limit: usize) -> Self { Self { items: Vec::new(), limit } }\n\
             pub fn full(&self) -> bool { self.items.len() >= self.limit }\n\
             pub fn items(&self) -> &Vec<Task> { &self.items }\n\
         }\n\
         pub struct RunQueue { inner: Inner, tag: usize }\n\
         impl RunQueue {\n\
             pub fn new(limit: usize) -> Self { Self { inner: Inner::new(limit), tag: 0 } }\n\
             pub fn full(&self) -> bool { self.tag == 0 && self.inner.full() }\n\
             pub fn items(&self) -> &Vec<Task> { self.inner.items() }\n\
         }\n",
    )
    .unwrap();
    assert_eq!(
        keys(&workspace),
        ["field-leak runqueue::queue::ring::Inner::items"]
    );
}

#[test]
fn a_module_cycle_stays_one_through_a_re_export_or_a_relay_until_code_moves_where_it_is_used() {
    let net = run(&workspace("module_cycle", None, "module_cycle"), &[]);
    assert_eq!(net.code, Some(1));
    assert!(
        net.stdout
            .contains("error[module-cycle]: 2 modules in `net` use each other in a circle")
    );
    assert!(!net.stdout.contains("error[tangle]"));
    // Things in a chain: moving `BACKLOG_MOST` to its one user breaks it.
    assert!(net.stdout.contains(
        "    ┌─▶ kinds\n\
         \x20   │     ┃ kinds.rs:10  Stream::new uses BACKLOG_MOST\n\
         \x20   │     ▼\n\
         \x20   │   socket\n\
         \x20   │     │ socket.rs:5  listen uses Stream::{self, new}\n\
         \x20   └─────┘\n"
    ));
    assert_eq!(
        variant_keys("module_cycle", Some("reexported")),
        ["module-cycle net::kinds,net::socket"]
    );
    assert_eq!(
        variant_keys("module_cycle", Some("relayed")),
        ["module-cycle net::kinds,net::limits,net::socket"]
    );
    assert_eq!(
        variant_keys("module_cycle", Some("moved")),
        Vec::<String>::new()
    );
}

#[test]
fn a_module_built_only_for_tests_is_test_code_whatever_its_name() {
    // `kinds` declares `#[cfg(test)] mod harness;`, whose `fixtures` call
    // `socket`, and `#[cfg(all(test, not(miri)))] mod probe { .. }`, which
    // does too. Test code makes no circle with `socket`.
    let workspace = workspace("module_cycle", Some("for_tests"), "module_cycle-for_tests");
    assert_eq!(keys(&workspace), Vec::<String>::new());
    // Built for more than the tests, `harness` is code of `kinds` that uses `socket`.
    let kinds = workspace.join("src/kinds.rs");
    let text = std::fs::read_to_string(&kinds).unwrap();
    std::fs::write(
        &kinds,
        text.replace("#[cfg(test)]", "#[cfg(any(test, miri))]"),
    )
    .unwrap();
    assert_eq!(
        keys(&workspace),
        ["module-cycle net::kinds,net::socket"],
        "#[cfg(any(test, miri))]"
    );

    // Removing `#[cfg(all(test, not(miri)))]` leaves `#[test]` on `listens`, which
    // is still a test function; removing `#[test]` too turns it into production code.
    let uncfg = text.replace("#[cfg(all(test, not(miri)))]", "");
    std::fs::write(&kinds, &uncfg).unwrap();
    assert_eq!(keys(&workspace), Vec::<String>::new());
    std::fs::write(&kinds, uncfg.replace("#[test]", "")).unwrap();
    assert_eq!(
        keys(&workspace),
        ["module-cycle net::kinds,net::socket"],
        "unattributed probe::listens"
    );

    // An example builds a module at the same path for itself: the module is
    // not test code, the library's code in it included.
    std::fs::write(&kinds, &text).unwrap();
    let demo = workspace.join("examples/demo");
    std::fs::create_dir_all(demo.join("kinds")).unwrap();
    std::fs::write(
        demo.join("main.rs"),
        "mod kinds;\nfn main() {\n    kinds::harness::run();\n}\n",
    )
    .unwrap();
    std::fs::write(demo.join("kinds.rs"), "pub mod harness;\n").unwrap();
    std::fs::write(demo.join("kinds/harness.rs"), "pub fn run() {}\n").unwrap();
    assert_eq!(keys(&workspace), ["module-cycle net::kinds,net::socket"]);
}

#[test]
fn a_tangle_stays_one_however_it_is_laid_out_until_it_is_one_module_or_untied() {
    let tasks_and_timers = "tangle boot::kernel::tasks::Tasks,boot::kernel::timers::Timers";
    let cycle = "module-cycle boot::kernel::tasks,boot::kernel::timers";
    let boot = run(&workspace("tangle", None, "tangle"), &[]);
    assert!(
        boot.stdout
            .contains("error[tangle]: 2 things know each other in a circle, across 2 modules")
    );
    assert!(boot.stdout.contains(
        "    ┌─▶ boot::kernel::tasks::Tasks\n\
         \x20   │     ┃ tasks.rs:17   Tasks::spawn uses Timers::{self, arm}\n\
         \x20   │     ▼\n\
         \x20   │   boot::kernel::timers::Timers\n\
         \x20   │     │ timers.rs:16  Timers::fire uses Tasks::{self, wake}\n\
         \x20   └─────┘\n"
    ));
    assert!(
        boot.stdout.contains(
            "error[module-cycle]: 2 modules in `boot::kernel` use each other in a circle"
        )
    );
    // Moving an `impl` block or lifting a type into the parent's file puts the
    // modules in order, and leaves the tangle.
    assert_eq!(
        variant_keys("tangle", Some("impl_moved")),
        [tasks_and_timers]
    );
    assert_eq!(
        variant_keys("tangle", Some("lifted")),
        ["tangle boot::kernel::Tasks,boot::kernel::timers::Timers"]
    );
    // The figure's fix: `Tasks` stays lifted, and `tick` unties it from `Timers`.
    for variant in ["merged", "real", "lifted_untied"] {
        assert_eq!(
            variant_keys("tangle", Some(variant)),
            Vec::<String>::new(),
            "{variant}"
        );
    }

    let ring = workspace("tangle", Some("ring"), "tangle-ring");
    let result = run(&ring, &[]);
    assert!(
        result
            .stdout
            .contains("error[tangle]: 8 things know each other in a circle, all in `boot::ring`")
    );
    let ring_key = "tangle boot::ring::A,boot::ring::B,boot::ring::C,boot::ring::D,\
                    boot::ring::E,boot::ring::F,boot::ring::G,boot::ring::H";
    assert_eq!(keys(&ring), [cycle, tasks_and_timers, ring_key]);
}

#[test]
fn a_shallow_module_stays_shallow_however_it_is_dressed_until_it_does_more_with_less() {
    let store = run(&workspace("shallow", None, "shallow"), &[]);
    assert!(store.stdout.contains(
        "error[shallow-module]: `inventory::store` is shallow: it shows 9 of its 15 functions"
    ));
    assert!(store.stdout.contains(
        "= note: `Store` shows 9 functions: Store::contains, Store::get, Store::insert, \
         Store::is_full, Store::largest, Store::new, Store::remove, +2 more"
    ));
    assert!(store.stdout.contains(
        "                  7\n\
         \x20   shows  ███████│██ 9\n\
         \x20   hides  ██████ │ 6\n\
         \x20   Store  ███████│██ 9\n"
    ));
    let shallow = ["shallow-module inventory::store"];
    // Some or all of its methods made free functions that use the store:
    // they are still the store's functions.
    for variant in [
        "padded",
        "impls_moved",
        "pub_field",
        "private_modules",
        "some_free_functions",
        "free_functions",
    ] {
        assert_eq!(variant_keys("shallow", Some(variant)), shallow, "{variant}");
    }
    // `is_full` names the store only in its signature.
    let free = run(
        &workspace("shallow", Some("free_functions"), "shallow-free"),
        &[],
    );
    assert!(free.stdout.contains(
        "= note: `Store` shows 9 functions: Store::new, contains, get, insert, is_full, \
         largest, remove, +2 more"
    ));
    assert_eq!(variant_keys("shallow", Some("deep")), Vec::<String>::new());
}

#[test]
fn small_types_that_each_show_a_few_functions_are_not_shallow_however_many_they_show_in_all() {
    let stats = run(&workspace("small_types", None, "small_types"), &[]);
    assert!(stats.stdout.contains(&format!("{TOOL}: ok")));
    assert_eq!(stats.code, Some(0));
}

#[test]
fn work_is_repeated_when_one_result_would_do_for_both_times() {
    let workspace = workspace("repeated_work", None, "repeated_work");
    let report = run(&workspace, &[]);
    assert!(report.stdout.contains(
        "error[repeated-work]: `repeated_work::twice::after_a_check` has `repeated_work::work::words` \
         done twice on `text`\n\
         \x20 --> src/twice.rs:11:1\n\
         \x20 = note: src/twice.rs:8:1: `is_short`, which calls `words` at src/work.rs:29:1\n\
         \x20 = note: src/twice.rs:11:1: `words`\n\
         \x20   repeated_work::twice::after_a_check\n\
         \x20     ┣━▶  8  is_short ━▶ words\n\
         \x20     ┗━▶ 11  words\n"
    ));
    // Every function of `twice`, and none of `once`.
    let twice = [
        "after_a_check",
        "before_a_change",
        "by_itself",
        "for_each_line",
        "in_a_match",
        "through_two_helpers",
    ];
    let twice = twice.map(|caller| {
        format!("repeated-work repeated_work::twice::{caller} -> repeated_work::work::words")
    });
    assert_eq!(
        configured_keys(&workspace, &["--ignore", "repeated-logic"]),
        twice
    );
}

#[test]
fn logic_is_repeated_when_one_name_would_do_for_each_place_it_is_written() {
    let workspace = workspace("repeated_logic", None, "repeated_logic");
    let report = run(&workspace, &[]);
    assert!(report.stdout.contains(
        "error[repeated-logic]: `repeated_logic::repeated::page_of` is `at - at % PAGE`, \
         which is written out in 2 places more\n\
         \x20 --> src/repeated.rs:23:1\n\
         \x20 = note: src/repeated.rs:13:1: `repeated_logic::repeated::page_of`\n\
         \x20 = note: src/repeated.rs:17:1: `repeated_logic::repeated::of_a_field`\n\
         \x20 = note: src/repeated.rs:23:1: `repeated_logic::repeated::through_a_local`\n\
         \x20   at - at % PAGE\n\
         \x20     ┣━▶ 13  page_of\n\
         \x20     ┣━▶ 17  of_a_field\n\
         \x20     ┗━▶ 23  through_a_local\n"
    ));
    // All of `repeated`, and nothing of `apart`.
    assert_eq!(
        keys(&workspace),
        [
            "repeated-logic a - a % PAGE",
            "repeated-logic a.state == State::Idle && a.owner.is_none() && a.left > 0",
            "repeated-logic if a.closing && a.queue.is_empty() \
             { self.by_id.remove(&b); self.gone.push(b) }",
            "repeated-logic let a = b.first()?.trim(); a.split(' ').next().map(str::to_lowercase)",
            "repeated-logic match a { Some(a) => self.until(a), None => self.for_good() }",
            "repeated-logic matches!(a, State::Idle | State::Failed(_) | State::Done)",
        ]
    );
}

#[test]
fn a_long_file_and_a_wide_directory_are_reported_until_they_are_split() {
    let workspace = workspace("clean", None, "layout");
    let kinds = workspace.join("src/kinds.rs");
    let original = std::fs::read_to_string(&kinds).unwrap();
    let padded = original.clone() + &"\n".repeat(2_000 - original.lines().count());
    std::fs::write(&kinds, &padded).unwrap();
    let socket = workspace.join("src/socket");
    let mod_rs = socket.join("mod.rs");
    let socket_mod = std::fs::read_to_string(&mod_rs).unwrap();
    let parts = |count: usize| {
        let declared: String = (1..=count).map(|n| format!("mod part{n};\n")).collect();
        std::fs::write(&mod_rs, declared + &socket_mod).unwrap();
        for n in 1..=count {
            let part = format!("pub struct Part{n};\n");
            std::fs::write(socket.join(format!("part{n}.rs")), part).unwrap();
        }
    };
    // 2,000 lines, and 15 files: at the most, not past it.
    parts(13);
    assert_eq!(keys(&workspace), Vec::<String>::new());

    parts(14);
    std::fs::write(&kinds, padded + "pub struct Late;\n").unwrap();
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(result.stdout.contains(
        "error[wide-directory]: `src/socket/` is wide: it holds 16 files and directories, \
         more than 15\n\
         \x20 --> src/socket/mod.rs:1:1\n\
         \x20 = note: 16 files: datagram.rs, mod.rs, part1.rs, part10.rs, part11.rs, \
         part12.rs, part13.rs, +9 more\n\
         \x20                        15\n\
         \x20   holds  ███████████████│█ 16\n"
    ));
    assert!(result.stdout.contains(
        "error[long-file]: `src/kinds.rs` is long: it has 2001 lines, more than 2000\n\
         \x20 --> src/kinds.rs:1:1\n"
    ));
    assert_eq!(
        keys(&workspace),
        ["long-file src/kinds.rs", "wide-directory src/socket/"]
    );

    let ignored = run(&workspace, &["--ignore=wide-directory"]);
    assert_eq!(ignored.code, Some(1));
    assert!(ignored.stdout.contains("error[long-file]"));
    assert!(!ignored.stdout.contains("error[wide-directory]"));

    let json = run(&workspace, &["--ignore", "wide-directory", "--json"]);
    assert_eq!(json.code, Some(1));
    let value: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!(value["count"], 1);
    assert_eq!(value["diagnostics"][0]["lint"], "long-file");

    let sarif = run(
        &workspace,
        &["--ignore", "wide-directory,long-file", "--sarif"],
    );
    assert_eq!(sarif.code, Some(0));
    let value: serde_json::Value = serde_json::from_str(&sarif.stdout).unwrap();
    assert_eq!(value["runs"][0]["results"], serde_json::json!([]));

    let ignored_both = run(
        &workspace,
        &["--ignore", "wide-directory", "--ignore", "long-file"],
    );
    assert_eq!(ignored_both.code, Some(0));
    assert_eq!(ignored_both.stdout.trim(), format!("{TOOL}: ok"));
    assert_eq!(
        configured_keys(&workspace, &["--ignore", "wide-directory"]),
        ["long-file src/kinds.rs"]
    );

    let allow = workspace.with_extension("allow");
    std::fs::write(&allow, "wide-directory src/no-longer-present/\n").unwrap();
    let allowed = run(
        &workspace,
        &[
            "--allow",
            allow.to_str().unwrap(),
            "--ignore",
            "wide-directory,long-file",
        ],
    );
    assert_eq!(allowed.code, Some(0));
    assert_eq!(allowed.stdout.trim(), format!("{TOOL}: ok"));
}

#[test]
fn a_flat_cargo_workspace_of_many_members_is_not_wide() {
    let workspace = Path::new(env!("CARGO_TARGET_TMPDIR")).join("flat_workspace");
    if workspace.exists() {
        std::fs::remove_dir_all(&workspace).unwrap();
    }
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n",
    )
    .unwrap();
    for n in 1..=16 {
        let member = workspace.join(format!("crates/member{n}"));
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            format!("[package]\nname = \"member{n}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        )
        .unwrap();
        std::fs::write(member.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    }
    let result = run(&workspace, &["--lang", "rust"]);
    assert_eq!(result.code, Some(0), "{}", result.stdout);
    assert!(result.stdout.contains(&format!("{TOOL}: ok")));

    // A wide directory inside one member is still reported.
    let src = workspace.join("crates/member1/src");
    let declared: String = (1..=15).map(|n| format!("mod part{n};\n")).collect();
    std::fs::write(src.join("lib.rs"), declared).unwrap();
    for n in 1..=15 {
        std::fs::write(
            src.join(format!("part{n}.rs")),
            format!("pub struct Part{n};\n"),
        )
        .unwrap();
    }
    assert_eq!(
        configured_keys(&workspace, &["--lang", "rust"]),
        ["wide-directory crates/member1/src/"]
    );
}

#[test]
fn the_allow_file_suppresses_only_existing_entries_and_notes_what_is_fixed() {
    let workspace = workspace("field_leak", None, "allow");
    let allow = workspace.with_extension("allow");
    let allow = allow.to_str().unwrap();
    assert_eq!(run(&workspace, &["--update-allow", allow]).code, Some(0));
    let allowed = run(&workspace, &["--allow", allow]);
    assert_eq!(allowed.code, Some(0));
    assert!(allowed.stdout.contains(&format!("{TOOL}: ok")));

    let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/variants/field_leak/real");
    copy_directory(&real, &workspace);
    let fixed = run(&workspace, &["--allow", allow]);
    assert_eq!(fixed.code, Some(0));
    assert!(fixed.stdout.contains("3 allowed entries"));
    assert!(fixed.stdout.contains("now fixed"));

    let lib = workspace.join("src/lib.rs");
    let ring = "\npub mod ring {\n    pub struct A(pub Option<Box<B>>);\n    pub struct B(pub Option<Box<C>>);\n\
                pub struct C(pub Option<Box<D>>);\n    pub struct D(pub Option<Box<E>>);\n\
                pub struct E(pub Option<Box<F>>);\n    pub struct F(pub Option<Box<G>>);\n\
                pub struct G(pub Option<Box<H>>);\n    pub struct H(pub Option<Box<A>>);\n}\n";
    let with_ring = std::fs::read_to_string(&lib).unwrap() + ring;
    std::fs::write(&lib, with_ring).unwrap();
    let new = run(&workspace, &["--allow", allow]);
    assert_eq!(new.code, Some(1));
    assert!(new.stdout.contains("error[tangle]: 8 things"));
    assert!(!new.stdout.contains("field-leak"));
}

#[test]
fn across_crates_a_field_leaks_and_test_code_is_left_out() {
    let workspace = workspace("two_crates", None, "two_crates");
    assert_eq!(run(&workspace, &[]).code, Some(0));

    let lib = workspace.join("crates/lib/src/lib.rs");
    let vault = "\npub struct Plain { pub x: u32, pub y: u32 }\n\
                 pub struct Vault { secret: u32, pub leaked: u32 }\n\
                 impl Vault {\n    pub fn new() -> Self { Self { secret: 1, leaked: 2 } }\n    \
                 pub fn next(&self) -> u32 { self.secret + 1 }\n}\n\
                 #[cfg(test)]\nmod tests {\n    #[test]\n    fn peeks() { let _ = super::Vault::new().leaked; }\n}\n";
    std::fs::write(&lib, std::fs::read_to_string(&lib).unwrap() + vault).unwrap();
    let it = workspace.join("app/tests/it.rs");
    let peeks = "\n#[test]\nfn peeks() {\n    let _ = lib::Vault::new().leaked;\n}\n";
    std::fs::write(&it, std::fs::read_to_string(&it).unwrap() + peeks).unwrap();

    let main = workspace.join("app/src/main.rs");
    let original = std::fs::read_to_string(&main).unwrap();
    let plain = format!("{original}\nfn bump_plain(p: &mut lib::Plain) {{ p.x += 1; }}\n");
    std::fs::write(&main, plain).unwrap();
    assert_eq!(keys(&workspace), Vec::<String>::new());
    let read = format!("{original}\nfn read_vault(v: &lib::Vault) -> u32 {{ v.leaked }}\n");
    std::fs::write(&main, read).unwrap();
    assert_eq!(keys(&workspace), Vec::<String>::new());

    let leak = format!("{original}\nfn bump_vault(v: &mut lib::Vault) {{ v.leaked += 1; }}\n");
    std::fs::write(&main, leak).unwrap();
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(result.stdout.contains(
        "error[field-leak]: `Vault::leaked` is known outside `Vault`: 1 place in 1 module"
    ));
    assert_eq!(keys(&workspace), ["field-leak lib::Vault::leaked"]);
}

#[test]
fn integration_test_submodules_named_after_a_library_module_do_not_make_it_shallow() {
    let workspace = workspace("clean", None, "test_target_same_name");
    let lib = workspace.join("src/lib.rs");
    std::fs::write(
        &lib,
        "pub mod queue;\npub fn run() -> u32 {\n    \
         queue::f1() + queue::f2() + queue::f3() + queue::f4() \
         + queue::f5() + queue::f6() + queue::f7() + queue::f8()\n}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/queue.rs"),
        "pub fn f1() -> u32 { 1 }\npub fn f2() -> u32 { 2 }\n\
         pub fn f3() -> u32 { 3 }\npub fn f4() -> u32 { 4 }\n\
         pub fn f5() -> u32 { 5 }\npub fn f6() -> u32 { 6 }\n\
         pub fn f7() -> u32 { 7 }\npub fn f8() -> u32 { 8 }\n",
    )
    .unwrap();
    // Leaf module `src/queue.rs` is not judged by `shallow-module`.
    assert_eq!(keys(&workspace), Vec::<String>::new());

    // An integration test target declaring `mod queue;` with child module `part`
    // and an inline `mod helper` must not turn `src/queue.rs` into a parent
    // module judged by `shallow-module`, while layout checks still see test files.
    std::fs::create_dir_all(workspace.join("tests/queue")).unwrap();
    std::fs::write(workspace.join("tests/main.rs"), "mod queue;\n").unwrap();
    std::fs::write(
        workspace.join("tests/queue/mod.rs"),
        "mod part;\nmod helper {\n    pub fn expected() -> u32 { 36 }\n}\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("tests/queue/part.rs"),
        "#[test]\nfn runs() { assert_eq!(clean::run(), super::helper::expected()); }\n",
    )
    .unwrap();
    assert_eq!(keys(&workspace), Vec::<String>::new());

    // Layout checks still apply to files inside `tests/queue/`.
    let long = "#[test]\nfn runs() { assert_eq!(clean::run(), super::helper::expected()); }\n"
        .to_owned()
        + &"\n".repeat(2000);
    std::fs::write(workspace.join("tests/queue/part.rs"), long).unwrap();
    assert_eq!(keys(&workspace), ["long-file tests/queue/part.rs"]);
}

#[test]
fn a_binary_that_includes_another_binarys_root_changes_nothing_however_the_two_sort() {
    // `git-wt` sorts before `wt`, and `include!`s its root, `src/main.rs`.
    let wt = run(&workspace("included_root", None, "included_root"), &[]);
    assert_eq!(wt.code, Some(1));
    assert!(wt.stdout.contains(
        "error[field-leak]: `Args::verbose` is known outside `Args`: 1 place in 1 module\n\
         \x20 --> src/main.rs:5:1\n"
    ));
    let leaked = ["field-leak wt::cli::Args::verbose"];
    assert_eq!(variant_keys("included_root", None), leaked);
    assert_eq!(variant_keys("included_root", Some("renamed")), leaked);
}

#[test]
fn a_path_in_a_crate_root_reaches_its_own_private_imports() {
    // With an integration test, `src/lib.rs` is one of two crate roots.
    let workspace = workspace("clean", None, "private_import_of_its_own_root");
    write(&workspace, "tests/it.rs", "#[test]\nfn runs() {}\n");
    write(
        &workspace,
        "src/vault.rs",
        "pub struct Vault {\n    secret: u32,\n    pub leaked: u32,\n}\n\n\
         impl Vault {\n    pub fn next(&self) -> u32 {\n        self.secret + 1\n    }\n}\n",
    );
    write(
        &workspace,
        "src/lib.rs",
        "mod vault;\nuse crate::vault::Vault;\n\n\
         pub fn bump(vault: &mut crate::Vault) {\n    vault.leaked += 1;\n}\n",
    );
    assert_eq!(keys(&workspace), ["field-leak clean::vault::Vault::leaked"]);
}

#[test]
fn a_path_does_not_reach_a_private_import_of_another_crate_root() {
    // `src/main.rs` and `src/lib.rs` are two crates, so the binary's private
    // `use clean::second::Store` names nothing in the library. Read through
    // it, `make` would use `second` and close a circle with it.
    let workspace = workspace("clean", None, "private_import_of_another_root");
    write(
        &workspace,
        "src/main.rs",
        "use clean::second::Store;\n\nfn main() {\n    let _ = Store::new();\n}\n",
    );
    write(
        &workspace,
        "src/first.rs",
        "pub struct Store;\n\nimpl Store {\n    pub fn new() -> Self {\n        Store\n    }\n}\n",
    );
    write(
        &workspace,
        "src/second.rs",
        "pub struct Store(pub u32);\n\nimpl Store {\n    pub fn new() -> Self {\n        \
         Store(crate::make::seed())\n    }\n}\n",
    );
    let seed = "pub fn seed() -> u32 {\n    7\n}\n";

    // `crate::Store` is the library's re-export of `first::Store`.
    write(
        &workspace,
        "src/lib.rs",
        "pub mod first;\npub mod make;\npub mod second;\npub use crate::first::*;\n",
    );
    write(
        &workspace,
        "src/make.rs",
        &format!("{seed}\npub fn store() -> crate::Store {{\n    crate::Store::new()\n}}\n"),
    );
    assert_eq!(keys(&workspace), Vec::<String>::new());

    // `super::Store` is the library's private import of `first::Store`.
    write(
        &workspace,
        "src/lib.rs",
        "pub mod first;\npub mod make;\npub mod second;\nuse crate::first::*;\n",
    );
    write(
        &workspace,
        "src/make.rs",
        &format!("use super::Store;\n\n{seed}\npub fn store() -> Store {{\n    Store::new()\n}}\n"),
    );
    assert_eq!(keys(&workspace), Vec::<String>::new());
}

#[test]
fn a_file_included_inside_a_module_is_that_module() {
    let flags = run(&workspace("included_module", None, "included_module"), &[]);
    assert_eq!(flags.code, Some(1));
    assert!(flags.stdout.contains(
        "error[field-leak]: `Flags::names` is known outside `Flags`: 1 place in 1 module\n\
         \x20 --> build.rs:6:1\n"
    ));
    assert!(flags.stdout.contains("kept: target"));
    assert_eq!(
        variant_keys("included_module", None),
        ["field-leak flags::flags::Flags::names"]
    );
}

#[test]
fn a_target_features_or_rustflags_bring_in_the_code_behind_their_cfg() {
    let workspace = workspace("gated", None, "gated");
    let console = "module-cycle gated::console::handle,gated::console::modes";
    let export = "module-cycle gated::export::csv,gated::export::rows";
    let metrics = "module-cycle gated::metrics::counter,gated::metrics::sink";
    let host_has_console = cfg!(any(windows, target_arch = "aarch64"));
    let mut host_default = vec![metrics];
    let mut with_export = vec![export, metrics];
    let mut all_features = vec![export, metrics];
    let mut no_default_features = Vec::new();
    let mut export_only = vec![export];
    if host_has_console {
        host_default.push(console);
        with_export.push(console);
        all_features.push(console);
        no_default_features.push(console);
        export_only.push(console);
    }
    host_default.sort();
    with_export.sort();
    all_features.sort();
    export_only.sort();

    assert_eq!(keys(&workspace), host_default);
    assert_eq!(
        configured_keys(&workspace, &["--target", "x86_64-pc-windows-msvc"]),
        [console, metrics]
    );
    assert_eq!(
        configured_keys(&workspace, &["--features", "export"]),
        with_export
    );
    assert_eq!(
        configured_keys(&workspace, &["--all-features"]),
        all_features
    );
    assert_eq!(
        configured_keys(&workspace, &["--no-default-features"]),
        no_default_features
    );
    assert_eq!(
        configured_keys(&workspace, &["-F", "export", "--no-default-features"]),
        export_only
    );

    let rustflags = run_with(&workspace, &[("RUSTFLAGS", "--cfg rustflags_console")], &[]);
    assert_eq!(rustflags.code, Some(1));
    assert!(rustflags.stdout.contains("2 modules in `gated::console`"));
}

#[test]
fn a_field_named_in_a_destructuring_pattern_leaks_like_a_field_that_is_read() {
    let workspace = workspace("destructured_fields", None, "destructured-fields");
    assert_eq!(
        keys(&workspace),
        [
            "field-leak fx::q::Q::count",
            "field-leak fx::q::Q::flag",
            "field-leak fx::q::Q::inner",
            "field-leak fx::q::Q::items",
            "field-leak fx::q::Q::log",
            "field-leak fx::q::Q::tag",
        ]
    );
}

#[test]
fn a_field_reached_through_a_slice_or_an_array_leaks_like_one_reached_through_the_element() {
    let workspace = workspace("slice_receivers", None, "slice-receivers");
    assert_eq!(
        keys(&workspace),
        [
            "field-leak fx::q::Q::count",
            "field-leak fx::q::Q::inner",
            "field-leak fx::q::Q::items",
            "field-leak fx::q::Q::tag",
        ]
    );
}

#[test]
fn a_path_dependency_inside_the_workspace_is_a_member_unless_it_is_excluded() {
    let workspace = workspace("implicit_members", None, "implicit-members");
    assert_eq!(
        keys(&workspace),
        [
            "module-cycle deep::left,deep::right",
            "module-cycle inner::left,inner::right",
            "module-cycle shared::left,shared::right",
        ]
    );
}

#[test]
fn a_getter_that_hands_out_a_slice_of_a_field_is_an_accessor_not_a_user_of_it() {
    let workspace = workspace("slice_getters", None, "slice-getters");
    assert_eq!(keys(&workspace), ["field-leak fx::q::Q::tag"]);
}

#[test]
fn a_typescript_workspace_reports_its_cycles_tangles_and_leaks() {
    let workspace = workspace("typescript", None, "typescript");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    // The `clock` and `queue` cycle exists only through both a `tsconfig`
    // path (`@/clock`) and a barrel: `queue/index.ts` re-exports `ring`,
    // `ring` imports `@/clock`, and `clock` imports `./queue`.
    assert!(
        result
            .stdout
            .contains("error[module-cycle]: 2 modules in `web/src` use each other in a circle")
    );
    assert!(
        result
            .stdout
            .contains("error[tangle]: 2 things know each other in a circle, across 2 modules")
    );
    // The two leaks are read through `@/queue/ring`, so they need the alias too.
    assert!(result.stdout.contains(
        "error[field-leak]: `Ring::items` is known outside `Ring`: 2 places in 2 modules"
    ));
    assert!(result.stdout.contains(
        "    web/src/queue/ring/Ring\n\
         \x20     items ◀━┳━ 1  web/src/sched/policy\n\
         \x20             ┗━ 1  web/src/sched/report\n\
         \x20     also known outside: head\n\
         \x20     kept: limit\n"
    ));
    assert_eq!(
        keys(&workspace),
        [
            "field-leak web/src/queue/ring/Ring::head",
            "field-leak web/src/queue/ring/Ring::items",
            "module-cycle web/src/clock,web/src/queue",
            "module-cycle web/src/kernel/tasks,web/src/kernel/timers",
            "repeated-logic a.items.length - a.head",
            "tangle web/src/clock/tick,web/src/queue/ring/Ring",
        ]
    );
}

#[test]
fn a_typescript_config_that_cannot_be_loaded_is_warned_about_and_its_files_still_checked() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("unresolved-tsconfig");
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    let app = root.join("app");
    std::fs::create_dir_all(app.join("src/a")).unwrap();
    std::fs::create_dir_all(app.join("src/b")).unwrap();
    std::fs::create_dir_all(root.join("healthy")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"private":true,"workspaces":["app","healthy"]}"#,
    )
    .unwrap();
    std::fs::write(app.join("package.json"), r#"{"name":"app"}"#).unwrap();
    std::fs::write(root.join("healthy/package.json"), r#"{"name":"healthy"}"#).unwrap();
    std::fs::write(root.join("healthy/index.ts"), "export const version = 1;").unwrap();
    std::fs::write(
        app.join("src/a/a.ts"),
        "import { b } from '../b/b'; export const a = (): number => b() + 1;",
    )
    .unwrap();
    std::fs::write(
        app.join("src/b/b.ts"),
        "import { a } from '../a/a'; export const b = (): number => a() - 1;",
    )
    .unwrap();

    let check = || run(&root, &["--lang", "ts"]);
    let config = app.join("tsconfig.json");
    for missing in ["./missing.json", "@scope/config/tsconfig"] {
        std::fs::write(
            &config,
            format!(r#"{{"extends":"{missing}","include":["src/**/*"]}}"#),
        )
        .unwrap();
        // As on a fresh checkout, with no `node_modules` to resolve from.
        let unloaded = check();
        assert_eq!(unloaded.code, Some(1), "{}", unloaded.stderr);
        assert!(unloaded.stdout.contains("error[module-cycle]"));
        let warnings: Vec<&str> = unloaded
            .stderr
            .lines()
            .filter(|line| line.contains("warning: cannot load the TypeScript config of `app/src/"))
            .collect();
        assert_eq!(warnings.len(), 1, "{}", unloaded.stderr);
        assert!(warnings[0].contains(missing.trim_start_matches("./")));
    }

    std::fs::write(app.join("base.json"), "{}").unwrap();
    std::fs::write(
        &config,
        r#"{"extends":"./base.json","include":["src/**/*"]}"#,
    )
    .unwrap();
    let cycle = check();
    assert_eq!(cycle.code, Some(1));
    assert!(cycle.stdout.contains("error[module-cycle]"));
    assert!(!cycle.stderr.contains("warning"), "{}", cycle.stderr);

    std::fs::write(app.join("src/b/b.ts"), "export const b = (): number => 0;").unwrap();
    let clean = check();
    assert_eq!(clean.code, Some(0));
    assert!(clean.stdout.contains("deslop-please: ok"));
}

#[test]
fn typescript_array_mutation_untyped_getters_and_default_class_leaks_are_caught() {
    let workspace = workspace("typescript", None, "typescript-regressions");
    // Mutating an array field via `.push()` leaks `items`, and an untyped getter
    // returning an array field leaks `items` too.
    std::fs::write(
        workspace.join("src/queue/ring.ts"),
        "export default class Ring {\n\
           items: number[] = [];\n\
           limit: number = 8;\n\
           full(): boolean { return this.items.length >= this.limit; }\n\
           get itemsRef() { return this.items; }\n\
         }\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/queue/index.ts"),
        "export { default as Ring } from './ring';\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/clock.ts"),
        "export function tick(): number { return 1; }\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/sched/policy.ts"),
        "import Ring from '@/queue/ring';\n\
         export function admit(ring: Ring): void { ring.items.push(1); }\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("src/sched/report.ts"),
        "import Ring from '@/queue/ring';\n\
         export function peek(ring: Ring): number[] { return ring.itemsRef; }\n",
    )
    .unwrap();
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(
        result.stdout.contains(
            "error[field-leak]: `Ring::items` is known outside `Ring`: 2 places in 2 modules"
        ),
        "{}",
        result.stdout
    );
}

#[test]
fn a_supertype_or_a_thrown_type_is_a_use_of_its_module() {
    // `Alpha` calls `Beta()`; each `Beta` names its module only in its header.
    let cycle = "module-cycle demo.com.example.a,demo.com.example.b";
    let a = "src/main/java/com/example/a";
    let java = "src/main/java/com/example/b/Beta.java";
    let header = "package com.example.b;\n\nimport com.example.a.*;\n\n";
    let variants = [
        (
            "extends",
            java,
            format!("{header}public class Beta extends Alpha {{}}\n"),
        ),
        (
            "implements",
            java,
            format!(
                "{header}public class Beta implements Api {{\n    public void call() {{}}\n}}\n"
            ),
        ),
        (
            "throws",
            java,
            format!("{header}public class Beta {{\n    void check() throws Fault {{}}\n}}\n"),
        ),
        (
            "kotlin",
            "src/main/kotlin/com/example/b/Beta.kt",
            "package com.example.b\n\nimport com.example.a.Api\n\n\
             class Beta : Api {\n    override fun call() {}\n}\n"
                .to_owned(),
        ),
    ];
    for (name, path, source) in variants {
        let workspace = workspace("jvm", None, &format!("jvm_supertype_{name}"));
        std::fs::remove_file(workspace.join(java)).unwrap();
        std::fs::create_dir_all(workspace.join(a)).unwrap();
        std::fs::write(
            workspace.join(a).join("Api.java"),
            "package com.example.a;\n\npublic interface Api {\n    void call();\n}\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join(a).join("Fault.java"),
            "package com.example.a;\n\npublic class Fault extends Exception {}\n",
        )
        .unwrap();
        let file = workspace.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, source).unwrap();
        assert!(keys(&workspace).iter().any(|key| key == cycle), "{name}");
    }
}

#[test]
fn a_go_workspace_reports_a_field_leak_and_a_tangle_and_skips_test_files() {
    let workspace = workspace("go", None, "go");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(result.stdout.contains(
        "error[field-leak]: `Queue::Items` is known outside `Queue`: 1 place in 1 module"
    ));
    assert!(result.stdout.contains(
        "    example.com/demo/queue/Queue\n\
         \x20     Items ◀━━━ 1  example.com/demo/app\n\
         \x20     kept: limit\n"
    ));
    assert!(result.stdout.contains(
        "error[tangle]: 8 things know each other in a circle, all in `example.com/demo/ring`"
    ));
    // `app_test.go` writes the field too, but test code never counts.
    assert!(!result.stdout.contains("app_test.go"), "{}", result.stdout);
    assert_eq!(
        keys(&workspace),
        [
            "field-leak example.com/demo/queue/Queue::Items",
            "tangle example.com/demo/ring/A,example.com/demo/ring/B,\
             example.com/demo/ring/C,example.com/demo/ring/D,example.com/demo/ring/E,\
             example.com/demo/ring/F,example.com/demo/ring/G,example.com/demo/ring/H",
        ]
    );
}

#[test]
fn a_go_file_that_is_not_utf8_keeps_its_diagnostics() {
    let workspace = workspace("go", None, "go-invalid-utf8");
    let expected = keys(&workspace);
    assert_eq!(expected.len(), 2);

    let path = workspace.join("app/app.go");
    let mut source = std::fs::read(&path).unwrap();
    source.extend_from_slice(b"\n// caf\xe9\n");
    std::fs::write(&path, source).unwrap();

    // A file that a decoder rejects is read lossily, so it still reports.
    assert_eq!(keys(&workspace), expected);
}

#[test]
fn a_python_workspace_reports_its_cycle_tangle_property_leak_and_skips_test_files() {
    let workspace = workspace("python", None, "python");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(
        result
            .stdout
            .contains("error[module-cycle]: 2 modules in `app` use each other in a circle")
    );
    assert!(
        result
            .stdout
            .contains("error[tangle]: 2 things know each other in a circle, across 2 modules")
    );
    assert!(result.stdout.contains(
        "error[field-leak]: `RunQueue::items` is known outside `RunQueue`: 1 place in 1 module"
    ));
    // The property getter hands the list out: `app/queue/__init__.py` and
    // `app/__init__.py` re-export the class the consumer imports it from.
    assert!(result.stdout.contains(
        "    app.queue.ring.RunQueue\n\
         \x20     items ◀━━━ 1  app.consumer\n\
         \x20     kept: _limit\n"
    ));
    assert!(
        result.stdout.contains("through `contents`"),
        "{}",
        result.stdout
    );
    // `tests/test_queue.py` writes the field too, but test code never counts.
    assert!(
        !result.stdout.contains("test_queue.py"),
        "{}",
        result.stdout
    );
    assert_eq!(
        keys(&workspace),
        [
            "field-leak app.queue.ring.RunQueue::items",
            "module-cycle app.a,app.b",
            "tangle app.a.Alpha,app.b.Beta",
        ]
    );
}

#[test]
fn a_java_and_kotlin_build_is_one_workspace_whose_languages_use_each_other() {
    let cycle = "module-cycle demo.com.example.a,demo.com.example.b";
    let tangle = "tangle demo.com.example.a.Alpha,demo.com.example.b.Beta";
    let leak = "field-leak demo.com.example.queue.Queue::items";
    let kotlin_clock = "time-in-test demo.com.example.app.AppTest::clearsTheQueue";
    let java_clock = "time-in-test demo.com.example.queue.QueueTest::fillsUp";
    let workspace = workspace("jvm", None, "jvm");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    // A Kotlin class and a Java class import each other.
    assert!(result.stdout.contains(
        "error[module-cycle]: 2 modules in `demo.com.example` use each other in a circle"
    ));
    // Kotlin code writes the list a Java getter hands out.
    assert!(result.stdout.contains(
        "error[field-leak]: `Queue::items` is known outside `Queue`: 1 place in 1 module"
    ));
    assert!(result.stdout.contains(
        "    demo.com.example.queue.Queue\n\
         \x20     items ◀━━━ 1  demo.com.example.app\n\
         \x20     kept: limit\n"
    ));
    // The tests write it too, but test code never counts.
    assert!(!result.stdout.contains("AppTest.kt:8"), "{}", result.stdout);
    assert!(
        !result.stdout.contains("QueueTest.java:7"),
        "{}",
        result.stdout
    );
    let mut all = vec![leak, cycle, tangle, kotlin_clock, java_clock];
    all.sort_unstable();
    assert_eq!(keys(&workspace), all);
    assert_eq!(
        configured_keys(&workspace, &["--lang", "java"]),
        [java_clock]
    );
    assert_eq!(
        configured_keys(&workspace, &["--lang", "kt"]),
        [kotlin_clock]
    );
}

#[test]
fn an_import_of_a_class_several_builds_declare_takes_the_importing_build_or_none() {
    // `backend` and `frontend` each declare `com.example.service.Application`.
    // `frontend` writes its own; `tools` declares none, so its import could
    // mean either, and binds to nothing rather than to a guess.
    let workspace = workspace("jvm_builds", None, "jvm_builds");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1), "{}", result.stderr);
    assert!(
        result.stdout.contains(
            "    frontend.com.example.service.Application\n\
             \x20     items ◀━━━ 1  frontend.com.example.engine\n"
        ),
        "{}",
        result.stdout
    );
    assert!(!result.stdout.contains("backend"), "{}", result.stdout);
    assert!(!result.stdout.contains("Cli.java"), "{}", result.stdout);
    assert_eq!(
        keys(&workspace),
        ["field-leak frontend.com.example.service.Application::items"]
    );
}

#[test]
fn an_expression_nested_thousands_deep_is_read_to_its_end() {
    let workspace = workspace("jvm", None, "jvm_deep");
    // A thread's own stack ends about a thousand levels down.
    let terms = vec!["1"; 5_000].join(" + ");
    let java = workspace.join("src/main/java/com/example/b/Deep.java");
    std::fs::write(
        &java,
        format!(
            "package com.example.b;\n\nclass Deep {{\n    int sum() {{ return {terms}; }}\n}}\n"
        ),
    )
    .unwrap();
    let kotlin = workspace.join("src/main/kotlin/com/example/a/Deep.kt");
    std::fs::write(
        &kotlin,
        format!("package com.example.a\n\nfun sum(): Int = {terms}\n"),
    )
    .unwrap();
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1), "{}", result.stderr);
    assert!(result.stdout.contains("error[module-cycle]"));
}

#[test]
fn a_byte_order_mark_before_the_package_keeps_a_file_in_its_package() {
    // Editors on Windows start a UTF-8 file with U+FEFF.
    let workspace = workspace("jvm", None, "jvm_bom");
    start_with_byte_order_mark(
        &workspace,
        &[
            "settings.gradle.kts",
            "src/main/kotlin/com/example/a/Alpha.kt",
            "src/main/java/com/example/b/Beta.java",
        ],
    );
    let keys = keys(&workspace);
    assert!(
        keys.iter()
            .any(|key| key == "module-cycle demo.com.example.a,demo.com.example.b"),
        "{keys:?}"
    );
    assert!(
        keys.iter()
            .any(|key| key == "tangle demo.com.example.a.Alpha,demo.com.example.b.Beta"),
        "{keys:?}"
    );
}

#[test]
fn a_byte_order_mark_before_a_manifest_changes_no_finding() {
    for (fixture, files) in [
        ("go", &["go.mod"][..]),
        ("typescript", &["package.json"][..]),
        ("mixed", &["go.mod", "package.json", "web/package.json"][..]),
    ] {
        let plain = keys(&workspace(
            fixture,
            None,
            &format!("manifest_{fixture}_plain"),
        ));
        assert!(!plain.is_empty(), "{fixture}");
        let marked = workspace(fixture, None, &format!("manifest_{fixture}_bom"));
        start_with_byte_order_mark(&marked, files);
        assert_eq!(keys(&marked), plain, "{fixture}");
    }
}

/// Start each of `files` in `workspace` with U+FEFF, as editors on Windows
/// start a UTF-8 file.
fn start_with_byte_order_mark(workspace: &Path, files: &[&str]) {
    for file in files {
        let path = workspace.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("\u{feff}{text}")).unwrap();
    }
}

#[test]
fn a_member_no_one_can_place_may_be_the_field_however_it_is_reached() {
    // `RunQueue` keeps `_limit` to itself, so handing out `items` is a leak.
    let leak = "field-leak app.queue.ring.RunQueue::items";
    let untouched = workspace("python", None, "python_unplaced_untouched");
    assert!(keys(&untouched).iter().any(|key| key == leak));
    // Code that reads a `_limit` from a value of unknown type may be reading
    // the field: through a local or through a subscript alike.
    for (name, read) in [("local", "queue._limit"), ("subscript", "queue[0]._limit")] {
        let workspace = workspace("python", None, &format!("python_unplaced_{name}"));
        let consumer = workspace.join("app/consumer.py");
        let mut source = std::fs::read_to_string(&consumer).unwrap();
        source.push_str(&format!("\n\ndef first_limit(queue):\n    return {read}\n"));
        std::fs::write(consumer, source).unwrap();
        assert!(!keys(&workspace).iter().any(|key| key == leak), "{read}");
    }
}

#[test]
fn a_mixed_workspace_reports_every_language_and_lang_chooses_one() {
    let go = "field-leak example.com/mixed/gosvc/Queue::Items";
    let rust = "field-leak core::ring::Ring::items";
    let python = "module-cycle pysvc.a,pysvc.b";
    let typescript = "module-cycle web/src/a,web/src/b";
    let workspace = workspace("mixed", None, "mixed");
    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(
        result
            .stdout
            .contains("error[field-leak]: `Ring::items` is known outside `Ring`")
    );
    assert!(
        result
            .stdout
            .contains("error[field-leak]: `Queue::Items` is known outside `Queue`")
    );
    assert!(
        result
            .stdout
            .contains("error[module-cycle]: 2 modules in `web/src` use each other in a circle")
    );
    assert!(
        result
            .stdout
            .contains("error[module-cycle]: 2 modules in `pysvc` use each other in a circle")
    );
    assert_eq!(keys(&workspace), [rust, go, python, typescript]);
    assert_eq!(configured_keys(&workspace, &["--lang", "rust"]), [rust]);
    assert_eq!(configured_keys(&workspace, &["--lang", "go"]), [go]);
    assert_eq!(configured_keys(&workspace, &["--lang", "python"]), [python]);
    assert_eq!(configured_keys(&workspace, &["--lang", "ts"]), [typescript]);
    assert_eq!(
        configured_keys(&workspace, &["--lang", "javascript"]),
        [typescript]
    );
    assert_eq!(
        configured_keys(&workspace, &["--lang=rs,ts"]),
        [rust, typescript]
    );
    assert_eq!(configured_keys(&workspace, &["--lang=go,py"]), [go, python]);
}

/// Writes `text` at `path` in `workspace`, and the directories it is in.
fn write(workspace: &Path, path: &str, text: &str) {
    let path = workspace.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn a_test_that_waits_on_or_reads_the_real_clock_is_reported_in_every_language() {
    let workspace = workspace("mixed", None, "time-in-test");
    let before = keys(&workspace);
    // Rust: a test that sleeps and reads the clock. One that yields, two on
    // tokio's paused clock, one calling a `sleep` of its own, a benchmark,
    // and code that is not a test, are not reported.
    write(
        &workspace,
        "rs/tests/waits.rs",
        "use std::thread::{self, sleep};\n\
         use std::time::{Duration, Instant};\n\
         \n\
         #[test]\n\
         fn waits() {\n\
         \x20   let start = Instant::now();\n\
         \x20   thread::sleep(Duration::from_millis(10));\n\
         \x20   sleep(Duration::from_millis(10));\n\
         \x20   assert!(start.elapsed() >= Duration::from_millis(20));\n\
         }\n\
         \n\
         #[test]\n\
         fn yields() {\n\
         \x20   thread::sleep(Duration::ZERO);\n\
         }\n\
         \n\
         #[tokio::test(start_paused = true)]\n\
         async fn starts_paused() {\n\
         \x20   tokio::time::sleep(Duration::from_secs(60)).await;\n\
         }\n\
         \n\
         #[tokio::test]\n\
         async fn pauses() {\n\
         \x20   tokio::time::pause();\n\
         \x20   tokio::time::sleep(Duration::from_secs(60)).await;\n\
         }\n\
         \n\
         mod own {\n\
         \x20   fn sleep() {}\n\
         \n\
         \x20   #[test]\n\
         \x20   fn calls_its_own() {\n\
         \x20       sleep();\n\
         \x20   }\n\
         }\n",
    );
    write(
        &workspace,
        "rs/benches/timing.rs",
        "fn main() {\n    let start = std::time::Instant::now();\n    \
         println!(\"{:?}\", start.elapsed());\n}\n",
    );
    write(
        &workspace,
        "rs/src/lib.rs",
        "mod ring;\nmod use_it;\n\n\
         pub fn stamp() -> std::time::Instant {\n    std::time::Instant::now()\n}\n",
    );
    // Go: a sleep is reported; a timeout in a `select`, a fake clock and a
    // benchmark are not.
    write(
        &workspace,
        "gosvc/queue_test.go",
        "package gosvc\n\n\
         import (\n\t\"testing\"\n\t\"testing/synctest\"\n\t\"time\"\n)\n\n\
         func TestWaits(t *testing.T) {\n\
         \ttime.Sleep(10 * time.Millisecond)\n\
         \tselect {\n\tcase <-time.After(time.Second):\n\tdefault:\n\t}\n\
         }\n\n\
         func TestBubble(t *testing.T) {\n\
         \tsynctest.Test(t, func(t *testing.T) { time.Sleep(time.Hour) })\n\
         }\n\n\
         func BenchmarkPush(b *testing.B) {\n\
         \tstart := time.Now()\n\
         \tb.ReportMetric(float64(time.Since(start)), \"ns\")\n\
         }\n",
    );
    // Python: a read of the clock is reported; a wait of zero and a frozen
    // clock are not.
    write(
        &workspace,
        "pysvc/test_clock.py",
        "import asyncio\nfrom datetime import datetime\n\n\n\
         def test_reads():\n    assert datetime.now().year > 2000\n\n\n\
         async def test_yields():\n    await asyncio.sleep(0)\n",
    );
    write(
        &workspace,
        "pysvc/test_frozen.py",
        "import time\n\nfrom freezegun import freeze_time\n\n\n\
         @freeze_time(\"2020-01-01\")\n\
         def test_frozen():\n    assert time.time() > 0\n",
    );
    // TypeScript: a test written in no function is its file. A timer of
    // zero and fake timers are not reported.
    write(
        &workspace,
        "web/src/clock.test.ts",
        "test(\"waits\", async () => {\n  \
         await new Promise((done) => setTimeout(done, 10));\n  \
         expect(Date.now()).toBeGreaterThan(0);\n});\n",
    );
    write(
        &workspace,
        "web/src/yields.test.ts",
        "test(\"yields\", async () => {\n  \
         await new Promise((done) => setTimeout(done, 0));\n});\n",
    );
    write(
        &workspace,
        "web/src/fake.test.ts",
        "import { vi } from \"vitest\";\n\n\
         beforeEach(() => {\n  vi.useFakeTimers();\n});\n\n\
         test(\"fakes\", () => {\n  setTimeout(() => {}, 1000);\n  \
         vi.advanceTimersByTime(1000);\n});\n",
    );

    let result = run(&workspace, &[]);
    assert_eq!(result.code, Some(1));
    assert!(result.stdout.contains(
        "error[time-in-test]: `core::waits` uses the real clock: `std::thread::sleep`, \
         `std::time::Instant::now`\n\
         \x20 --> rs/tests/waits.rs:6:1\n\
         \x20 = note: rs/tests/waits.rs:6:1: `std::time::Instant::now`\n\
         \x20 = note: rs/tests/waits.rs:7:1: `std::thread::sleep`\n\
         \x20 = note: rs/tests/waits.rs:8:1: `std::thread::sleep`\n\
         \x20   core::waits\n\
         \x20     ┣━▶ 2  std::thread::sleep\n\
         \x20     ┗━▶ 1  std::time::Instant::now\n"
    ));
    let mut expected = before;
    expected.extend(
        [
            "time-in-test core::waits",
            "time-in-test example.com/mixed/gosvc/TestWaits",
            "time-in-test pysvc.test_clock.test_reads",
            "time-in-test web/src/clock.test.ts",
        ]
        .map(String::from),
    );
    assert_eq!(keys(&workspace), expected);
}

#[test]
fn a_typescript_fake_clock_stays_in_its_callback_or_setup_suite() {
    let workspace = workspace("typescript", None, "fake-clock-callback");
    write(
        &workspace,
        "src/fake-clock.test.ts",
        r#"import { beforeEach as setup, describe, test, vi } from 'vitest';
test('local fake timer', () => { vi.useFakeTimers(); setTimeout(() => {}, 20); }); test('real clock', () => { Date.now(); });
describe('fake timers for this suite', () => {
    setup(() => { vi.useFakeTimers(); });
    test('suite fake timer', () => { setTimeout(() => {}, 30); });
});
test('an independent timer', () => { setInterval(() => {}, 40); });
"#,
    );
    let run = run(&workspace, &["--json"]);
    let report: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
    let clocks: Vec<_> = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|diagnostic| diagnostic["lint"] == "time-in-test")
        .collect();
    assert_eq!(clocks.len(), 1);
    assert_eq!(clocks[0]["file"], "src/fake-clock.test.ts");
    assert_eq!(
        clocks[0]["notes"],
        serde_json::json!([
            "src/fake-clock.test.ts:2:1: `Date.now`",
            "src/fake-clock.test.ts:7:1: `setInterval`",
        ])
    );
}

#[test]
fn outside_a_workspace_or_with_a_missing_language_reports_error() {
    let empty = std::env::temp_dir().join(format!("{TOOL}-not-a-workspace-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let outside = run(&empty, &[]);
    std::fs::remove_dir_all(&empty).unwrap();
    assert_eq!(outside.code, Some(2));
    assert!(
        outside.stderr.contains(
            "no Rust, TypeScript, Go, Python, Swift, Java, Kotlin or C++ workspace found"
        ),
        "{}",
        outside.stderr
    );

    let typescript = workspace("typescript", None, "typescript-errors");
    let missing = run(&typescript, &["--lang", "rust"]);
    assert_eq!(missing.code, Some(2));
    assert!(
        missing.stderr.contains("no rust workspace found"),
        "{}",
        missing.stderr
    );

    let unknown = run(&typescript, &["--lang", "cobol"]);
    assert_eq!(unknown.code, Some(2));
    assert!(
        unknown.stderr.contains("'cobol' is not a language"),
        "{}",
        unknown.stderr
    );
}

#[test]
fn swift_workspace_reports_field_leaks_and_time_in_test_without_spawning_swift() {
    let swift = workspace("swift", None, "swift-end-to-end");
    let result = run_without_path(&swift, &["--lang", "swift"]);
    assert_eq!(result.code, Some(1), "stderr: {}", result.stderr);
    assert_eq!(
        keys(&swift),
        [
            "field-leak Core/Queue/Queue::buffer",
            "field-leak Core/Queue/Queue::items",
            "time-in-test ShopTests/ShopTests::testPushWaits",
        ]
    );
}

#[test]
fn xcode_project_fallback_lints_swift_directories_end_to_end() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("swift-xcode-end-to-end");
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(dir.join("Demo.xcodeproj")).unwrap();
    std::fs::write(
        dir.join("Demo.xcodeproj/project.pbxproj"),
        "// !$*UTF8*$!\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("Demo/Alpha")).unwrap();
    std::fs::create_dir_all(dir.join("Demo/Beta")).unwrap();
    std::fs::write(
        dir.join("Demo/Alpha/Alpha.swift"),
        "struct Alpha { let beta: Beta }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("Demo/Beta/Beta.swift"),
        "struct Beta { let alpha: Alpha }\n",
    )
    .unwrap();

    let result = run_without_path(&dir, &[]);
    assert_eq!(result.code, Some(1), "stderr: {}", result.stderr);
    assert_eq!(
        keys(&dir),
        [
            "module-cycle Demo/Alpha,Demo/Beta",
            "tangle Demo/Alpha/Alpha,Demo/Beta/Beta",
        ]
    );
}

#[test]
fn cpp_calls_bind_to_their_out_of_line_method_definitions() {
    let root = workspace("cpp", None, "cpp-methods");
    let ir = root.join("program.jsonl");
    let path = ir.to_str().unwrap();
    let write = run_without_path(&root, &["--lang", "c++", "--write-ir", path]);
    assert_eq!(write.code, Some(0), "{}", write.stderr);
    let defs: Vec<_> = std::fs::read_to_string(ir.as_path())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter_map(|mut record| record.get_mut("def").map(serde_json::Value::take))
        .collect();
    for (owner, caller, line) in [("Queue", "queued", 3), ("Batch", "batched", 4)] {
        let name = format!("{owner}::size");
        let methods: Vec<_> = defs.iter().filter(|d| d["name"] == name).collect();
        assert_eq!(methods.len(), 1, "{name}");
        let method = methods[0];
        assert_eq!(method["file"], "queue/queue.cpp");
        assert_eq!(method["line"], line);
        let class = defs.iter().find(|d| d["name"] == owner).unwrap();
        assert_eq!(method["of"], class["symbol"]);
        let body = &defs.iter().find(|d| d["name"] == caller).unwrap()["body"];
        let call = &body["children"][0]["children"][0];
        assert_eq!(call["kind"], "call");
        assert_eq!(call["children"][0]["symbol"], method["symbol"]);
    }
}

#[test]
fn cpp_module_cycles_require_item_references() {
    let root = workspace("cpp", None, "cpp-cycle");
    let api = root.join("app/api.hpp");
    std::fs::write(
        &api,
        "#pragma once\n#include \"../queue/queue.hpp\"\nint capacity(int n);\n",
    )
    .unwrap();
    let header = root.join("queue/queue.hpp");
    let queue = std::fs::read_to_string(&header).unwrap();
    std::fs::write(header, format!("{queue}\n#include \"../app/api.hpp\"\n")).unwrap();
    std::fs::write(
        root.join("app/capacity.cpp"),
        "#include \"api.hpp\"\nint capacity(int n) { Queue q; return n > 0 ? q.size() : 0; }\n",
    )
    .unwrap();
    let flags = ["--lang", "cpp"];
    let cycles = || {
        configured_keys(&root, &flags)
            .into_iter()
            .filter_map(|key| key.split_once(' ').map(|(lint, _)| lint.to_owned()))
            .filter(|lint| matches!(lint.as_str(), "module-cycle" | "tangle"))
            .collect::<Vec<_>>()
    };
    assert!(cycles().is_empty(), "mutual includes alone create no cycle");
    let implementation = root.join("queue/queue.cpp");
    let source = std::fs::read_to_string(&implementation).unwrap();
    std::fs::write(
        implementation,
        source.replace("return 1;", "return capacity(0);"),
    )
    .unwrap();
    assert_eq!(cycles(), ["module-cycle", "tangle"]);
}

#[test]
fn cpp_time_in_test_recognizes_standard_clocks_in_test_files() {
    let root = workspace("cpp", None, "cpp-clocks");
    let source = r#"#include <chrono>
#include <thread>
void sample() { std::chrono::steady_clock::now(); }
void sample_in_lambda() { [] { std::chrono::steady_clock::now(); }(); }
void keep_callback() { auto clock = &std::chrono::steady_clock::now; }
void wait() { std::this_thread::sleep_for(std::chrono::milliseconds(5)); }
void yield_only() { std::this_thread::sleep_for(std::chrono::milliseconds(0)); }
"#;
    std::fs::write(root.join("app/sample.cpp"), source).unwrap();
    let clock_keys = || {
        configured_keys(&root, &["--lang", "cpp"])
            .into_iter()
            .filter(|key| key.starts_with("time-in-test "))
            .collect::<Vec<_>>()
    };
    assert!(clock_keys().is_empty());
    std::fs::rename(
        root.join("app/sample.cpp"),
        root.join("app/sample_test.cpp"),
    )
    .unwrap();
    // A clock passed on is a clock used, as in every other language.
    let keys = clock_keys();
    assert_eq!(keys.len(), 4, "{keys:?}");
    assert!(keys.iter().any(|key| key.ends_with("/sample")));
    assert!(keys.iter().any(|key| key.ends_with("/sample_in_lambda")));
    assert!(keys.iter().any(|key| key.ends_with("/keep_callback")));
    assert!(keys.iter().any(|key| key.ends_with("/wait")));
}

#[test]
fn features_that_a_dependent_requests_enable_the_code_behind_them() {
    let workspace = workspace("requested_features", None, "requested_features");
    assert_eq!(
        keys(&workspace),
        ["module-cycle a::p,a::q", "module-cycle a::x,a::y",]
    );
}

#[test]
fn features_that_a_dependent_requests_for_another_target_stay_off() {
    let workspace = workspace(
        "requested_features",
        Some("target_tables"),
        "requested_features-target_tables",
    );
    assert_eq!(
        configured_keys(&workspace, &["--target", "x86_64-unknown-linux-gnu"]),
        ["module-cycle a::p,a::q"]
    );
    assert_eq!(
        configured_keys(&workspace, &["--target", "x86_64-pc-windows-msvc"]),
        ["module-cycle a::x,a::y"]
    );
}

#[test]
fn resolver_1_unifies_the_features_that_a_dependent_requests_for_every_target() {
    let workspace = workspace(
        "requested_features",
        Some("target_tables_resolver_1"),
        "requested_features-target_tables_resolver_1",
    );
    assert_eq!(
        configured_keys(&workspace, &["--target", "x86_64-unknown-linux-gnu"]),
        ["module-cycle a::p,a::q", "module-cycle a::x,a::y"]
    );
}

#[test]
fn features_requested_of_a_registry_crate_do_not_reach_a_member_of_the_same_name() {
    assert_eq!(
        variant_keys("requested_features", Some("registry_namesake")),
        Vec::<String>::new()
    );
}

#[test]
fn features_requested_of_a_crate_that_a_patch_points_at_a_member_reach_that_member() {
    assert_eq!(
        variant_keys("requested_features", Some("patched_namesake")),
        ["module-cycle a::p,a::q", "module-cycle a::x,a::y"]
    );
}

#[test]
fn a_feature_named_like_an_optional_dependency_that_dep_names_does_not_turn_it_on() {
    let workspace = workspace(
        "requested_features",
        Some("dep_prefix"),
        "requested_features-dep_prefix",
    );
    assert_eq!(keys(&workspace), Vec::<String>::new());
    assert_eq!(
        configured_keys(&workspace, &["--features", "internal"]),
        ["module-cycle a::x,a::y"]
    );
}

#[test]
fn a_path_dependency_for_another_target_is_a_member_all_the_same() {
    assert_eq!(
        variant_keys("implicit_members", Some("target_table")),
        [
            "module-cycle deep::left,deep::right",
            "module-cycle inner::left,inner::right",
            "module-cycle native::left,native::right",
            "module-cycle shared::left,shared::right",
        ]
    );
}
