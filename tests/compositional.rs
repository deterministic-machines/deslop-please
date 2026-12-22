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
    assert_ir_parity_with(workspace, name, &[]);
}

fn assert_ir_parity_with(workspace: &Path, name: &str, extra_args: &[&str]) {
    let direct = diagnostics(workspace, extra_args);
    let ir_path = workspace.join(format!("{name}.jsonl"));
    let mut write_args = extra_args.to_vec();
    write_args.extend(["--write-ir", ir_path.to_str().unwrap()]);
    let write_run = run(workspace, &write_args);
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

#[test]
fn state_soup_catches_fsm_fields_across_rust_typescript_and_python() {
    let toml = cargo_toml("soup");
    let before = temp_workspace(
        "state_soup_before",
        &[
            ("Cargo.toml", &toml),
            (
                "src/lib.rs",
                r#"
pub struct Vitality {
    pub crisis: Option<u32>,
    pub dead: bool,
}

impl Vitality {
    pub fn can_act(&self) -> bool {
        self.crisis.is_none() && !self.dead
    }

    pub fn enter_crisis(&mut self, code: u32) {
        self.crisis = Some(code);
        self.dead = false;
    }

    pub fn die(&mut self) {
        self.crisis = None;
        self.dead = true;
    }
}

pub struct Record {
    pub ty: Option<u32>,
    pub body: Option<u32>,
}

pub fn check_record(r: &Record) -> bool {
    r.ty.is_some() && r.body.is_some()
}

pub fn fill_a(r: &mut Record, ty: Option<u32>, body: Option<u32>) {
    r.ty = ty;
    r.body = body;
}

pub fn fill_b(r: &mut Record, ty: Option<u32>, body: Option<u32>) {
    r.ty = ty;
    r.body = body;
}
"#,
            ),
        ],
    );
    assert_eq!(
        lint_keys(&before, "state-soup", &[]),
        vec!["soup::Vitality"]
    );
    assert_ir_parity(&before, "state_soup");

    let after = temp_workspace(
        "state_soup_after",
        &[
            ("Cargo.toml", &toml),
            (
                "src/lib.rs",
                r#"
pub enum VitalityState { Alive, Crisis(u32), Dead }
pub struct Vitality { pub state: VitalityState }
impl Vitality {
    pub fn can_act(&self) -> bool { matches!(self.state, VitalityState::Alive) }
    pub fn enter_crisis(&mut self, code: u32) { self.state = VitalityState::Crisis(code); }
    pub fn die(&mut self) { self.state = VitalityState::Dead; }
}
"#,
            ),
        ],
    );
    assert!(lint_keys(&after, "state-soup", &[]).is_empty());

    let ts_ws = temp_workspace(
        "state_soup_ts",
        &[(
            "src/popover.ts",
            r#"
export class PopoverState {
    open: boolean = false;
    anchor: string | null = null;
    isVisible(): boolean { return this.open && this.anchor !== null; }
    show(el: string): void { this.open = true; this.anchor = el; }
    hide(): void { this.open = false; this.anchor = null; }
}
"#,
        )],
    );
    assert_eq!(
        lint_keys(&ts_ws, "state-soup", &["--lang", "ts"]),
        vec!["state_soup_ts/src/popover/PopoverState"]
    );
    assert_ir_parity_with(&ts_ws, "state_soup_ts", &["--lang", "ts"]);

    let py_ws = temp_workspace(
        "state_soup_py",
        &[(
            "pkg/pool.py",
            r#"
from typing import Optional
class ModelPool:
    active: bool
    model: Optional[str]
    def ready(self) -> bool:
        return self.active and self.model is not None
    def load(self, m: str) -> None:
        self.active = True
        self.model = m
    def unload(self) -> None:
        self.active = False
        self.model = None
"#,
        )],
    );
    let py_keys = lint_keys(&py_ws, "state-soup", &["--lang", "py"]);
    assert_eq!(py_keys.len(), 1);
    assert!(py_keys[0].ends_with("ModelPool"), "{py_keys:?}");
    assert_ir_parity_with(&py_ws, "state_soup_py", &["--lang", "py"]);
}
