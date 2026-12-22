//! End-to-end positive, refactored, negative-control, and IR round-trip tests
//! for the compositional lints.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROGRAM: &str = env!("CARGO_BIN_EXE_deslop-please");

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn temp_workspace(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("compositional")
        .join(name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    for (rel, content) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, content).unwrap();
    }
    dir
}

fn run(workspace: &Path, args: &[&str]) -> Run {
    let Output {
        status,
        stdout,
        stderr,
    } = Command::new(PROGRAM)
        .args(args)
        .current_dir(workspace)
        .env("CARGO_TERM_COLOR", "never")
        .output()
        .unwrap();
    Run {
        code: status.code(),
        stdout: String::from_utf8(stdout).unwrap(),
        stderr: String::from_utf8(stderr).unwrap(),
    }
}

fn diagnostics(workspace: &Path, extra_args: &[&str]) -> Vec<(String, String)> {
    let mut args = vec!["--json"];
    args.extend_from_slice(extra_args);
    let out = run(workspace, &args);
    assert!(
        matches!(out.code, Some(0 | 1)),
        "unexpected exit {:?}: {}",
        out.code,
        out.stderr
    );
    assert!(out.stderr.is_empty(), "unexpected stderr: {}", out.stderr);
    let value: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
    let mut pairs: Vec<(String, String)> = value["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            (
                d["lint"].as_str().unwrap().to_owned(),
                d["key"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    pairs.sort();
    pairs
}

fn lint_keys(workspace: &Path, lint: &str, extra_args: &[&str]) -> Vec<String> {
    diagnostics(workspace, extra_args)
        .into_iter()
        .filter(|(l, _)| l == lint)
        .map(|(_, k)| k)
        .collect()
}

fn assert_ir_parity(workspace: &Path, name: &str) {
    let direct = diagnostics(workspace, &[]);
    let ir_path = workspace.join(format!("{name}.jsonl"));
    let write_run = run(workspace, &["--write-ir", ir_path.to_str().unwrap()]);
    assert_eq!(write_run.code, Some(0), "{}", write_run.stderr);
    let from_ir = diagnostics(workspace, &["--from-ir", ir_path.to_str().unwrap()]);
    assert_eq!(from_ir, direct, "IR round-trip parity mismatch for {name}");
}

fn cargo_toml(pkg: &str) -> String {
    format!("[package]\nname = \"{pkg}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
}

#[test]
fn distributive_sum_catches_repeated_fields_and_clears_after_factoring() {
    let toml = cargo_toml("dist");
    let before = temp_workspace(
        "distributive_before",
        &[
            ("Cargo.toml", &toml),
            (
                "src/lib.rs",
                r#"
pub enum DragEvent {
    Started { node: u32, before: (f32, f32), anchor: f32 },
    Committed { node: u32, before: (f32, f32), after: f32 },
    Cancelled { node: u32, before: (f32, f32) },
}

pub enum TwoVariantsOnly {
    A { node: u32, before: f32 },
    B { node: u32, before: f32 },
}

pub enum TupleVariants {
    A(u32, f32),
    B(u32, f32),
    C(u32, f32),
}
"#,
            ),
        ],
    );
    assert_eq!(
        lint_keys(&before, "distributive-sum", &[]),
        vec!["dist::DragEvent"]
    );
    assert_ir_parity(&before, "distributive");

    let after = temp_workspace(
        "distributive_after",
        &[
            ("Cargo.toml", &toml),
            (
                "src/lib.rs",
                r#"
pub struct DragEvent {
    pub node: u32,
    pub before: (f32, f32),
    pub kind: DragEventKind,
}

pub enum DragEventKind {
    Started { anchor: f32 },
    Committed { after: f32 },
    Cancelled,
}
"#,
            ),
        ],
    );
    assert!(lint_keys(&after, "distributive-sum", &[]).is_empty());
}
