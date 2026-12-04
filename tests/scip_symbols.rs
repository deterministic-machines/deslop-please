use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

const PROGRAM: &str = env!("CARGO_BIN_EXE_deslop-please");

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/symbols/locks")
}

fn scratch(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn run(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(PROGRAM)
        .args(arguments)
        .current_dir(directory)
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

fn callee_symbols(path: &Path) -> Vec<(u64, String, Option<String>)> {
    fn collect(value: &Value, calls: &mut Vec<(u64, String, Option<String>)>) {
        if value["kind"] == "call" {
            let callee = &value["children"][0];
            if let Some(name) = callee["name"].as_str() {
                calls.push((
                    callee["line"].as_u64().unwrap(),
                    name.to_owned(),
                    callee["symbol"].as_str().map(str::to_owned),
                ));
            }
        }
        match value {
            Value::Object(fields) => fields.values().for_each(|value| collect(value, calls)),
            Value::Array(values) => values.iter().for_each(|value| collect(value, calls)),
            _ => {}
        }
    }

    let mut calls = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        collect(&serde_json::from_str(line).unwrap(), &mut calls);
    }
    calls
}

#[test]
fn fills_lock_methods_and_lints_the_filled_ir_from_anywhere() {
    let fixture = fixture();
    let scratch = scratch("scip_symbols_locks");
    let index = fixture.join("index.scip");
    let plain = scratch.join("plain.ir");
    let filled = scratch.join("filled.ir");
    let output = run(&fixture, &["--write-ir", plain.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!stderr(&output).contains("SCIP symbols:"));
    let output = run(
        &fixture,
        &[
            "--write-ir",
            filled.to_str().unwrap(),
            "--symbols=index.scip",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let summary = stderr(&output).lines().next().unwrap();
    assert!(summary.contains("1 documents matched"), "{summary}");
    assert!(summary.contains("0 documents skipped"), "{summary}");

    let plain_calls = callee_symbols(&plain);
    assert!(plain_calls.contains(&(15, "lock".into(), None)));
    assert!(plain_calls.contains(&(44, "lock".into(), None)));
    let filled_calls = callee_symbols(&filled);
    for (line, name, symbol) in [
        (15, "lock", "std::sync::poison::mutex::Mutex::lock"),
        (21, "write", "std::sync::poison::rwlock::RwLock::write"),
        (26, "read", "std::sync::poison::rwlock::RwLock::read"),
        (36, "lock", "std::sync::poison::mutex::Mutex::lock"),
        (37, "drop", "core::mem::drop"),
        (39, "lock", "spike::Table::lock"),
        (44, "lock", "std::sync::poison::mutex::Mutex::lock"),
    ] {
        assert!(
            filled_calls.contains(&(line, name.into(), Some(symbol.into()))),
            "line {line} {name}: expected {symbol} in {filled_calls:?}",
        );
    }

    let convert = std::fs::read_to_string(&filled)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|row| row["def"]["name"] == "convert")
        .unwrap();
    let label = &convert["def"]["body"]["children"][0]["children"][0];
    let member = &label["children"][0];
    assert_eq!(label["line"], 56);
    assert_eq!(label["column"], 14);
    assert_eq!(label["symbol"], "spike::Target::value");
    assert_eq!(member["line"], 56);
    assert_eq!(member["column"], 50);
    assert_eq!(member["symbol"], "spike::Source::value");

    let direct = run(&fixture, &["--symbols", "index.scip", "--json"]);
    assert!(
        matches!(direct.status.code(), Some(0 | 1)),
        "{}",
        stderr(&direct)
    );
    assert_eq!(stderr(&direct).trim(), summary);
    let reopened = run(&scratch, &["--from-ir", filled.to_str().unwrap(), "--json"]);
    let enriched = run(
        &scratch,
        &[
            "--from-ir",
            plain.to_str().unwrap(),
            "--symbols",
            index.to_str().unwrap(),
            "--json",
        ],
    );
    for output in [&reopened, &enriched] {
        assert_eq!(output.status, direct.status, "{}", stderr(output));
        assert_eq!(output.stdout, direct.stdout);
    }
    assert_eq!(stderr(&enriched).trim(), summary);
}

#[test]
fn rejects_an_unreadable_malformed_or_unrelated_index() {
    let scratch = scratch("scip_symbols_errors");
    let malformed = scratch.join("malformed.scip");
    let unrelated = scratch.join("unrelated.scip");
    std::fs::write(&malformed, [0x12, 0x05, 0x00]).unwrap();
    std::fs::write(&unrelated, b"\x12\x0a\x0a\x08other.rs").unwrap();

    for (path, message) in [
        (scratch.join("missing.scip"), "cannot read"),
        (malformed, "malformed protobuf"),
        (unrelated, "no SCIP documents match"),
    ] {
        let output = run(&fixture(), &["--symbols", path.to_str().unwrap(), "--json"]);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(stderr(&output).contains(path.to_str().unwrap()));
        assert!(stderr(&output).contains(message), "{}", stderr(&output));
    }
}
