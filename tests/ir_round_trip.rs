//! The IR written to a file and linted from it reports what linting the
//! workspace itself does, from anywhere: the file holds all the lints read.

use std::path::{Path, PathBuf};
use std::process::Command;

const PROGRAM: &str = env!("CARGO_BIN_EXE_deslop-please");

/// The fixtures whose every file a producer of the IR reads.
const FIXTURES: [&str; 18] = [
    "clean",
    "cpp",
    "field_leak",
    "gated",
    "gdscript",
    "go",
    "included_module",
    "included_root",
    "jvm",
    "mixed",
    "module_cycle",
    "python",
    "shallow",
    "small_types",
    "swift",
    "tangle",
    "two_crates",
    "typescript",
];

/// A copy of `fixture` to run in, so the IR file lands outside the source.
fn workspace(fixture: &str) -> PathBuf {
    let copy = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("ir_round_trip")
        .join(fixture);
    if copy.exists() {
        std::fs::remove_dir_all(&copy).unwrap();
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(fixture);
    copy_directory(&source, &copy);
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

/// The exit code and stdout of a run in `directory`.
fn run(directory: &Path, arguments: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(PROGRAM)
        .args(arguments)
        .current_dir(directory)
        .env("CARGO_TERM_COLOR", "never")
        .output()
        .unwrap();
    assert!(
        output.status.code() != Some(2),
        "{arguments:?} in {}: {}",
        directory.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
    )
}

#[test]
fn linting_the_written_ir_reports_what_linting_the_workspace_does() {
    let elsewhere = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ir_round_trip_elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    for fixture in FIXTURES {
        let workspace = workspace(fixture);
        let file = workspace.with_extension("ir");
        let file = file.to_str().unwrap();
        run(&workspace, &["--write-ir", file]);
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains("\"property\":"), "{fixture} writes property");
        for kind in ["template", "lookup", "slice", "declare", "remove"] {
            assert!(
                !text.contains(&format!("\"kind\":\"{kind}\"")),
                "{fixture} writes {kind}"
            );
        }
        for format in [&[][..], &["--json"][..]] {
            let direct = run(&workspace, format);
            let mut arguments = vec!["--from-ir", file];
            arguments.extend(format);
            assert_eq!(run(&elsewhere, &arguments), direct, "{fixture} {format:?}");
        }
    }
}

#[test]
fn an_ir_file_that_is_not_one_is_an_error() {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ir_round_trip_bad");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("bad.ir"), "{\"producer\":\"x\"}\n").unwrap();
    let output = Command::new(PROGRAM)
        .args(["--from-ir", "bad.ir"])
        .current_dir(&directory)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no version"));
}
