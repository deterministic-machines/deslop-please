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

#[test]
fn split_product_catches_parallel_maps_and_disconnected_clusters() {
    let toml = cargo_toml("split_prod");
    let before = temp_workspace(
        "split_before",
        &[
            ("Cargo.toml", &toml),
            (
                "src/lib.rs",
                r#"
use std::collections::HashMap;

pub struct SymTab {
    kinds: HashMap<String, u32>,
    slots: HashMap<String, u32>,
    flags: HashMap<String, bool>,
}

impl SymTab {
    pub fn insert_all(&mut self, name: String, k: u32, s: u32, f: bool) {
        self.kinds.insert(name.clone(), k);
        self.slots.insert(name.clone(), s);
        self.flags.insert(name, f);
    }
}

pub struct TwoMaps {
    a: HashMap<String, u32>,
    b: HashMap<String, u32>,
}

impl TwoMaps {
    pub fn put(&mut self, key: String, x: u32, y: u32) {
        self.a.insert(key.clone(), x);
        self.b.insert(key, y);
    }
}

// Sparse per-kind side-tables indexed in mutually exclusive match arms must not
// chain into a parallel-map diagnostic.
pub enum EntryKind { Field, Func, Type }
pub struct SparseIndex {
    field_ty: HashMap<usize, u32>,
    func_ret: HashMap<usize, u32>,
    type_super: HashMap<usize, u32>,
}

impl SparseIndex {
    pub fn record(&mut self, id: usize, kind: EntryKind, val: u32) {
        match kind {
            EntryKind::Field => { self.field_ty.insert(id, val); }
            EntryKind::Func => { self.func_ret.insert(id, val); }
            EntryKind::Type => { self.type_super.insert(id, val); }
        }
    }
}

// Distinct struct instances in one function must not merge their map fields.
pub struct ScopeMaps {
    decls: HashMap<String, u32>,
    exports: HashMap<String, u32>,
    package_decls: HashMap<String, u32>,
}

pub fn record_across_two_scopes(a: &mut ScopeMaps, b: &mut ScopeMaps, name: String, id: u32) {
    a.decls.insert(name.clone(), id);
    a.exports.insert(name.clone(), id);
    b.package_decls.insert(name, id);
}

// Chained early-return fallback probes across disjoint tables are mutually
// exclusive lookups, rather than parallel columns for the same entry.
impl ScopeMaps {
    pub fn lookup(&self, name: &str) -> Option<u32> {
        if let Some(&v) = self.decls.get(name) {
            return Some(v);
        }
        if let Some(&v) = self.exports.get(name) {
            return Some(v);
        }
        if let Some(&v) = self.package_decls.get(name) {
            return Some(v);
        }
        None
    }
}

pub struct SplitGod {
    a1: i32, a2: i32, a3: i32, a4: i32, a5: i32, a6: i32,
    b1: i32, b2: i32, b3: i32, b4: i32, b5: i32, b6: i32,
}

impl SplitGod {
    pub fn sum_a1(&self) -> i32 { self.a1 + self.a2 + self.a3 }
    pub fn sum_a2(&self) -> i32 { self.a3 + self.a4 + self.a5 }
    pub fn sum_a3(&self) -> i32 { self.a5 + self.a6 + self.a1 }
    pub fn sum_b1(&self) -> i32 { self.b1 + self.b2 + self.b3 }
    pub fn sum_b2(&self) -> i32 { self.b3 + self.b4 + self.b5 }
    pub fn sum_b3(&self) -> i32 { self.b5 + self.b6 + self.b1 }
}
"#,
            ),
        ],
    );

    assert_eq!(
        lint_keys(&before, "split-product", &[]),
        vec![
            "split_prod::SplitGod:cohesion",
            "split_prod::SymTab:parallel:map:String:flags",
        ]
    );
    assert_ir_parity(&before, "split_product");

    let after = temp_workspace(
        "split_after",
        &[
            ("Cargo.toml", &toml),
            (
                "src/lib.rs",
                r#"
use std::collections::HashMap;
pub struct SymEntry { pub kind: u32, pub slot: u32, pub flag: bool }
pub struct SymTab { entries: HashMap<String, SymEntry> }
impl SymTab {
    pub fn insert_all(&mut self, name: String, entry: SymEntry) {
        self.entries.insert(name, entry);
    }
}
pub struct PartA { a1: i32, a2: i32, a3: i32, a4: i32, a5: i32, a6: i32 }
impl PartA {
    pub fn sum_a1(&self) -> i32 { self.a1 + self.a2 + self.a3 }
    pub fn sum_a2(&self) -> i32 { self.a3 + self.a4 + self.a5 }
    pub fn sum_a3(&self) -> i32 { self.a5 + self.a6 + self.a1 }
}
pub struct PartB { b1: i32, b2: i32, b3: i32, b4: i32, b5: i32, b6: i32 }
impl PartB {
    pub fn sum_b1(&self) -> i32 { self.b1 + self.b2 + self.b3 }
    pub fn sum_b2(&self) -> i32 { self.b3 + self.b4 + self.b5 }
    pub fn sum_b3(&self) -> i32 { self.b5 + self.b6 + self.b1 }
}
"#,
            ),
        ],
    );
    assert!(lint_keys(&after, "split-product", &[]).is_empty());

    let go_ws = temp_workspace(
        "split_go",
        &[
            ("go.mod", "module example.com/symtab\n\ngo 1.22\n"),
            (
                "symtab.go",
                r#"
package symtab

type SymTab struct {
	kinds map[string]int
	slots map[string]int
	flags map[string]bool
}

func (t *SymTab) Set(name string, k int, s int, f bool) {
	t.kinds[name] = k
	t.slots[name] = s
	t.flags[name] = f
}
"#,
            ),
        ],
    );
    assert_eq!(
        lint_keys(&go_ws, "split-product", &[]),
        vec!["example.com/symtab/SymTab:parallel:map:string:flags"]
    );
    assert_ir_parity(&go_ws, "split_go");

    let ts_ws = temp_workspace(
        "split_ts",
        &[(
            "src/symtab.ts",
            r#"
export class SymTab {
    kinds: Map<string, number> = new Map();
    slots: Map<string, number> = new Map();
    flags: Map<string, boolean> = new Map();

    set(name: string, k: number, s: number, f: boolean): void {
        this.kinds.set(name, k);
        this.slots.set(name, s);
        this.flags.set(name, f);
    }
}
"#,
        )],
    );
    assert_eq!(
        lint_keys(&ts_ws, "split-product", &["--lang", "ts"]),
        vec!["split_ts/src/symtab/SymTab:parallel:map:string:flags"]
    );
    assert_ir_parity_with(&ts_ws, "split_ts", &["--lang", "ts"]);
}

#[test]
fn exploded_call_catches_unpacked_locals_and_ignores_constructors_and_self() {
    let toml = cargo_toml("exploded");
    let before = temp_workspace(
        "exploded_before",
        &[
            ("Cargo.toml", &toml),
            (
                "src/lib.rs",
                r#"
pub struct Pending {
    pub id: u32,
    pub addr: String,
    pub token: String,
    pub timeout: u64,
}

pub struct Session {
    pub id: u32,
}

impl Session {
    pub fn from_parts(id: u32, _addr: &str, _token: &str, _timeout: u64) -> Self {
        Self { id }
    }
}

pub fn begin_session(id: u32, _addr: String, _token: &str, _timeout: u64) -> u32 {
    id
}

pub fn connect(pending: &Pending) -> u32 {
    begin_session(
        pending.id,
        pending.addr.clone(),
        pending.token.as_str(),
        pending.timeout,
    )
}

// Associated constructors/factories returning Self stay quiet.
pub fn construct_session(pending: &Pending) -> Session {
    Session::from_parts(pending.id, &pending.addr, &pending.token, pending.timeout)
}

// Splitting fields of `self` inside a method is idiomatic borrow-splitting.
impl Pending {
    pub fn start(&self) -> u32 {
        begin_session(self.id, self.addr.clone(), self.token.as_str(), self.timeout)
    }
}
"#,
            ),
        ],
    );

    assert_eq!(
        lint_keys(&before, "exploded-call", &[]),
        vec!["exploded::connect->exploded::begin_session:pending"]
    );
    assert_ir_parity(&before, "exploded");

    let after = temp_workspace(
        "exploded_after",
        &[
            ("Cargo.toml", &toml),
            (
                "src/lib.rs",
                r#"
pub struct Pending {
    pub id: u32,
    pub addr: String,
    pub token: String,
    pub timeout: u64,
}

pub fn begin_session(pending: &Pending) -> u32 {
    pending.id
}

pub fn connect(pending: &Pending) -> u32 {
    begin_session(pending)
}
"#,
            ),
        ],
    );
    assert!(lint_keys(&after, "exploded-call", &[]).is_empty());

    let ts_ws = temp_workspace(
        "exploded_ts",
        &[(
            "src/conn.ts",
            r#"
export interface Pending {
    id: number;
    addr: string;
    token: string;
    timeout: number;
}

export function beginSession(
    id: number,
    addr: string,
    token: string,
    timeout: number,
): number {
    return id + timeout + addr.length + token.length;
}

export function connect(pending: Pending): number {
    return beginSession(pending.id, pending.addr, pending.token, pending.timeout);
}
"#,
        )],
    );
    assert_eq!(
        lint_keys(&ts_ws, "exploded-call", &["--lang", "ts"]),
        vec!["exploded_ts/src/conn/connect->exploded_ts/src/conn/beginSession:pending"]
    );
    assert_ir_parity_with(&ts_ws, "exploded_ts", &["--lang", "ts"]);

    let go_ws = temp_workspace(
        "exploded_go",
        &[
            ("go.mod", "module example.com/conn\n\ngo 1.22\n"),
            (
                "conn.go",
                r#"
package conn

type Pending struct {
	ID      int
	Addr    string
	Token   string
	Timeout int
}

func BeginSession(id int, addr string, token string, timeout int) int {
	return id + timeout
}

func Connect(pending Pending) int {
	return BeginSession(pending.ID, pending.Addr, pending.Token, pending.Timeout)
}
"#,
            ),
        ],
    );
    assert_eq!(
        lint_keys(&go_ws, "exploded-call", &[]),
        vec!["example.com/conn/Connect->example.com/conn/BeginSession:pending"]
    );
    assert_ir_parity(&go_ws, "exploded_go");
}
