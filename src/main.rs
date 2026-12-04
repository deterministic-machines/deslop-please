//! Architectural linter for Rust, TypeScript/JavaScript, Go, and Python
//! workspaces: enforces deep modules and narrow interfaces.

mod allow;
mod analysis;
mod configuration;
mod format;
mod graph;
mod ir;
mod language;
mod lint;
mod scip;
mod tree;
mod treesitter;

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;

use allow::AllowList;
use configuration::Configuration;
use language::Language;
use lint::Lint;

pub const TOOL: &str = env!("CARGO_BIN_NAME");

#[derive(Debug)]
pub struct Error(String);

impl Error {
    pub fn new(message: impl Into<String>) -> Error {
        Error(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Text,
    Json,
    Sarif,
}

struct Options {
    scope: Option<String>,
    allow: Option<PathBuf>,
    update_allow: Option<PathBuf>,
    format: OutputFormat,
    /// The languages to read; every one the workspace has, if empty.
    languages: Vec<Language>,
    /// Lint classes to leave out of the results.
    ignored_lints: Vec<Lint>,
    configuration: Configuration,
    /// Write the workspace's IR here instead of linting it.
    write_ir: Option<PathBuf>,
    /// Lint the IR this file holds instead of reading a workspace.
    from_ir: Option<PathBuf>,
    /// Fill Rust symbols from this SCIP index.
    symbols: Option<PathBuf>,
}

fn usage() -> String {
    format!(
        "\
usage: {TOOL} [crate_or_mod] [--allow <path>] [--update-allow <path>]
       [--ignore <lint>]
       [--lang <rust|typescript|go|python>] [--target <triple>]
       [-F, --features <features>] [--all-features] [--no-default-features]
       [--json | --sarif] [--write-ir <path> | --from-ir <path>]
       [--symbols <index.scip>]

Runs the lints (module-cycle, tangle, field-leak, shallow-module,
wide-directory, long-file, time-in-test) on the Rust, TypeScript/JavaScript,
Go and Python workspace.

options:
  <crate_or_mod>               check only one crate, package, or module
  --allow <path>               suppress listed existing debt; new errors still fail
  --update-allow <path>        write current diagnostics to <path>
  --ignore <lint>              ignore a lint class; may be given more than once
                               or as a comma-separated list (e.g. wide-directory)
  --lang <lang>                read only this language: `rust`, `typescript`
                               (`ts`, `js`, `javascript`), `go`, or `python`
                               (`py`); may be given more than once; the default
                               reads every language found
  --json                       write diagnostics as JSON to stdout
  --sarif                      write diagnostics as SARIF 2.1.0 to stdout
  --write-ir <path>            write the workspace's IR to <path> (see
                               docs/ir.md) instead of linting it
  --from-ir <path>             lint the IR in <path> instead of reading the
                               workspace
  --symbols <index.scip>       fill Rust symbols in the IR from a SCIP index
  -V, --version                print the version and exit
  -h, --help                   print this help and exit

Rust configuration, as `cargo check --workspace` takes it:
  --target <triple>            check for the target triple, not the host's
  -F, --features <features>    space or comma separated list of features to
                               activate; may be given more than once
  --all-features               activate all features of every member
  --no-default-features        do not activate the `default` feature

A run checks one Rust configuration: the host's target with default features,
unless these flags or `RUSTFLAGS` / `CARGO_ENCODED_RUSTFLAGS` choose another.
Code behind a `cfg` that it leaves off, such as a `#[cfg(windows)]` module on
Linux, is not checked: run once for each configuration that matters.

A flag's value is the next word, or follows `=`: `--target=<triple>`.
"
    )
}

/// The flags, and whether each takes a value. `-F` is `--features`.
const FLAGS: [(&str, bool); 13] = [
    ("--allow", true),
    ("--update-allow", true),
    ("--ignore", true),
    ("--lang", true),
    ("--target", true),
    ("--features", true),
    ("--all-features", false),
    ("--no-default-features", false),
    ("--json", false),
    ("--sarif", false),
    ("--write-ir", true),
    ("--from-ir", true),
    ("--symbols", true),
];

/// Reads the command line as cargo reads its own: a flag's value is the next
/// word, or follows `=` in the flag's own (`--target=<triple>`, `-F=a,b`) or
/// `-F` (`-Fa,b`); only `--target`, `--features`, `--lang` and `--ignore`
/// may be given more than once.
fn parse_arguments(arguments: &[String]) -> Result<Options, String> {
    let mut options = Options {
        scope: None,
        allow: None,
        update_allow: None,
        format: OutputFormat::Text,
        languages: Vec::new(),
        ignored_lints: Vec::new(),
        configuration: Configuration::default(),
        write_ir: None,
        from_ir: None,
        symbols: None,
    };
    let mut given = Vec::new();
    let mut words = arguments.iter().map(String::as_str).peekable();
    while let Some(word) = words.next() {
        if !word.starts_with('-') {
            if options.scope.replace(word.to_owned()).is_some() {
                return Err(format!("unexpected argument '{word}'"));
            }
            continue;
        }
        let (flag, attached) = split_flag(word);
        let Some(&(flag, takes_value)) = FLAGS.iter().find(|(name, _)| *name == flag) else {
            return Err(format!("unexpected argument '{word}'"));
        };
        if given.contains(&flag)
            && !matches!(flag, "--target" | "--features" | "--lang" | "--ignore")
        {
            return Err(format!("'{flag}' cannot be given more than once"));
        }
        given.push(flag);
        let value = match (takes_value, attached) {
            (true, Some(value)) => value,
            (true, None) => words
                .next_if(|next| !next.starts_with('-'))
                .ok_or_else(|| format!("'{flag}' needs a value"))?,
            (false, Some(value)) => return Err(format!("'{flag}' takes no value: '{value}'")),
            (false, None) => "",
        };
        let configuration = &mut options.configuration;
        match flag {
            "--allow" => {
                if value.is_empty() {
                    return Err("'--allow' needs a path".to_owned());
                }
                options.allow = Some(PathBuf::from(value));
            }
            "--update-allow" => {
                if value.is_empty() {
                    return Err("'--update-allow' needs a path".to_owned());
                }
                options.update_allow = Some(PathBuf::from(value));
            }
            "--ignore" => {
                if value.is_empty() {
                    return Err("'--ignore' needs a lint name".to_owned());
                }
                for name in value.split(',').map(str::trim) {
                    let lint = Lint::parse(name).ok_or_else(|| {
                        format!(
                            "'{name}' is not a lint: use 'module-cycle', 'tangle', \
                             'field-leak', 'shallow-module', 'wide-directory', \
                             'long-file' or 'time-in-test'"
                        )
                    })?;
                    if !options.ignored_lints.contains(&lint) {
                        options.ignored_lints.push(lint);
                    }
                }
            }
            "--lang" => {
                if value.is_empty() {
                    return Err("'--lang' needs a language".to_owned());
                }
                for name in value.split(',').filter(|name| !name.is_empty()) {
                    let language = Language::parse(name).ok_or_else(|| {
                        format!(
                            "'{name}' is not a language: use 'rust', 'typescript', 'go' or 'python'"
                        )
                    })?;
                    if !options.languages.contains(&language) {
                        options.languages.push(language);
                    }
                }
            }
            "--target" => configuration.target(value)?,
            "--features" => configuration.features(value),
            "--all-features" => configuration.all_features(),
            "--no-default-features" => configuration.no_default_features(),
            "--json" => {
                if options.format == OutputFormat::Sarif {
                    return Err("'--json' and '--sarif' cannot be given together".to_owned());
                }
                options.format = OutputFormat::Json;
            }
            "--sarif" => {
                if options.format == OutputFormat::Json {
                    return Err("'--json' and '--sarif' cannot be given together".to_owned());
                }
                options.format = OutputFormat::Sarif;
            }
            "--write-ir" | "--from-ir" | "--symbols" => {
                if value.is_empty() {
                    return Err(format!("'{flag}' needs a path"));
                }
                let path = Some(PathBuf::from(value));
                match flag {
                    "--write-ir" => options.write_ir = path,
                    "--from-ir" => options.from_ir = path,
                    _ => options.symbols = path,
                }
            }
            _ => unreachable!("{flag} has no meaning"),
        }
    }
    if options.write_ir.is_some() && options.from_ir.is_some() {
        return Err("'--write-ir' and '--from-ir' cannot be given together".to_owned());
    }
    // An IR file is read as written: what reads a workspace has no say in it.
    if options.from_ir.is_some()
        && let Some(flag) = given.iter().find(|flag| {
            matches!(
                **flag,
                "--lang" | "--target" | "--features" | "--all-features" | "--no-default-features"
            )
        })
    {
        return Err(format!("'--from-ir' and '{flag}' cannot be given together"));
    }
    if options.allow.is_some() && options.update_allow.is_some() {
        return Err("'--allow' and '--update-allow' cannot be given together".to_owned());
    }
    if options.update_allow.is_some() {
        match options.format {
            OutputFormat::Text => {}
            OutputFormat::Json => {
                return Err("'--json' and '--update-allow' cannot be given together".to_owned());
            }
            OutputFormat::Sarif => {
                return Err("'--sarif' and '--update-allow' cannot be given together".to_owned());
            }
        }
    }
    Ok(options)
}

/// The flag `word` names, and the value written in it: `--target=<triple>`,
/// and `-F<features>` or `-F=<features>`.
fn split_flag(word: &str) -> (&str, Option<&str>) {
    if let Some(value) = word.strip_prefix("-F") {
        let value = (!value.is_empty()).then(|| value.strip_prefix('=').unwrap_or(value));
        return ("--features", value);
    }
    match word.split_once('=') {
        Some((flag, value)) => (flag, Some(value)),
        None => (word, None),
    }
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if matches!(
        arguments.as_slice(),
        [help] if help == "-h" || help == "--help" || help == "help"
    ) {
        print!("{}", usage());
        return ExitCode::SUCCESS;
    }
    if matches!(
        arguments.as_slice(),
        [version] if version == "-V" || version == "--version" || version == "version"
    ) {
        println!("{TOOL} {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let options = match parse_arguments(&arguments) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{TOOL}: {message}");
            eprint!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match run(options) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{TOOL}: {error}");
            ExitCode::from(2)
        }
    }
}

/// The IR the file at `path` holds, when it is one this reader takes.
fn read_ir(path: &std::path::Path) -> Result<ir::Workspace, Error> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Error::new(format!("cannot read {}: {e}", path.display())))?;
    let workspace = ir::read(&text).map_err(|e| Error::new(format!("{}: {e}", path.display())))?;
    let problems = ir::validate(&workspace);
    if let Some(first) = problems.first() {
        return Err(Error::new(format!(
            "{}: {first}{}",
            path.display(),
            match problems.len() {
                1 => String::new(),
                more => format!(" (and {} more problems)", more - 1),
            }
        )));
    }
    Ok(workspace)
}

fn run(options: Options) -> Result<bool, Error> {
    let directory = std::env::current_dir()
        .map_err(|e| Error::new(format!("cannot read current directory: {e}")))?;
    let mut workspace = match &options.from_ir {
        Some(path) => read_ir(path)?,
        None => treesitter::ir(&directory, &options.configuration, &options.languages)?,
    };
    if let Some(path) = &options.symbols {
        let bytes = std::fs::read(path)
            .map_err(|e| Error::new(format!("cannot read {}: {e}", path.display())))?;
        let index =
            scip::read(&bytes).map_err(|e| Error::new(format!("{}: {e}", path.display())))?;
        let counts = scip::fill(&mut workspace, &index).ok_or_else(|| {
            Error::new(format!(
                "{}: no SCIP documents match the workspace's Rust files",
                path.display()
            ))
        })?;
        eprintln!("{TOOL}: {counts}");
    }
    if let Some(path) = &options.write_ir {
        std::fs::write(path, ir::write(&workspace))
            .map_err(|e| Error::new(format!("cannot write {}: {e}", path.display())))?;
        eprintln!(
            "{TOOL}: wrote the IR of {} files and {} defs to {}",
            workspace.files.len(),
            workspace.defs.len(),
            path.display()
        );
        return Ok(true);
    }
    let program = analysis::analyze(&workspace);
    let scope = match &options.scope {
        Some(query) => Some(
            lint::resolve_node(&program, query)
                .ok_or_else(|| Error::new(format!("{query}: no such crate or module")))?,
        ),
        None => None,
    };
    let mut all = lint::check(&program, scope);
    all.retain(|diagnostic| !options.ignored_lints.contains(&diagnostic.lint));

    if let Some(path) = options.update_allow {
        let allow = AllowList::from_diagnostics(&all);
        allow.write(&path)?;
        eprintln!("{TOOL}: wrote {} entries to {}", all.len(), path.display());
        return Ok(true);
    }

    let (reported, fixed_allowed, allow_shown) = match &options.allow {
        Some(path) => {
            let allow = AllowList::read(path)?;
            let fixed = allow.fixed_count(&all, &options.ignored_lints);
            let active: Vec<_> = all.into_iter().filter(|d| !allow.is_allowed(d)).collect();
            (active, fixed, Some(path.display().to_string()))
        }
        None => (all, 0, None),
    };

    match options.format {
        OutputFormat::Text => print!(
            "{}",
            format::render(&reported, fixed_allowed, allow_shown.as_deref())
        ),
        OutputFormat::Json => print!(
            "{}",
            format::render_json(&reported, fixed_allowed, allow_shown.as_deref())
        ),
        OutputFormat::Sarif => print!("{}", format::render_sarif(&reported)),
    }
    Ok(reported.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(words: &[&str]) -> Result<Options, String> {
        let arguments: Vec<String> = words.iter().map(|&word| word.to_owned()).collect();
        parse_arguments(&arguments)
    }

    fn configuration(words: &[&str]) -> Configuration {
        parsed(words).unwrap().configuration
    }

    #[test]
    fn no_flags_choose_the_default_configuration() {
        let options = parsed(&["my-crate"]).unwrap();
        assert_eq!(options.scope.as_deref(), Some("my-crate"));
        assert_eq!((options.allow, options.update_allow), (None, None));
        assert_eq!(options.format, OutputFormat::Text);
        assert!(options.ignored_lints.is_empty());
        assert!(options.configuration.is_default());
    }

    #[test]
    fn a_value_follows_its_flag_or_an_equals_sign_in_it() {
        let spaced = [
            "my-crate",
            "--allow",
            "a.allow",
            "--target",
            "aarch64-apple-darwin",
        ];
        let joined = [
            "--allow=a.allow",
            "--target=aarch64-apple-darwin",
            "my-crate",
        ];
        for words in [&spaced[..], &joined[..]] {
            let options = parsed(words).unwrap();
            assert_eq!(options.scope.as_deref(), Some("my-crate"));
            assert_eq!(options.allow, Some(PathBuf::from("a.allow")));
            assert_eq!(
                options.configuration.to_string(),
                "--target aarch64-apple-darwin"
            );
        }
        for words in [
            &["--update-allow", "b.allow"][..],
            &["--update-allow=b.allow"],
        ] {
            let options = parsed(words).unwrap();
            assert_eq!(options.update_allow, Some(PathBuf::from("b.allow")));
        }
    }

    #[test]
    fn features_are_written_as_cargo_takes_them() {
        let expected = configuration(&["--features", "a,b"]);
        for words in [
            &["--features", "a b"][..],
            &["--features= a , b "],
            &["--features", "a", "--features", "b"],
            &["-F", "a", "-Fb"],
            &["-F=a,b"],
        ] {
            assert_eq!(configuration(words), expected, "{words:?}");
        }
        assert!(configuration(&["--features="]).is_default());
        assert_eq!(
            configuration(&["--no-default-features", "--all-features"]).to_string(),
            "--all-features --no-default-features"
        );
    }

    #[test]
    fn languages_are_named_by_flag_aliases() {
        assert!(parsed(&["my-crate"]).unwrap().languages.is_empty());
        assert_eq!(
            parsed(&["--lang=javascript"]).unwrap().languages,
            [Language::TypeScript]
        );
        let both = parsed(&["--lang", "rs,ts"]).unwrap();
        assert_eq!(both.languages, [Language::Rust, Language::TypeScript]);
        assert_eq!(
            parsed(&["--lang", "rust", "--lang", "rs"])
                .unwrap()
                .languages,
            [Language::Rust]
        );
        assert_eq!(
            parsed(&["--lang=golang,py"]).unwrap().languages,
            [Language::Go, Language::Python]
        );
        assert_eq!(
            parsed(&["--lang", "go", "--lang", "python"])
                .unwrap()
                .languages,
            [Language::Go, Language::Python]
        );
    }

    #[test]
    fn ignored_lints_can_be_repeated_or_comma_separated() {
        let options = parsed(&[
            "--ignore",
            "wide-directory",
            "--ignore=long-file, wide-directory",
        ])
        .unwrap();
        assert_eq!(options.ignored_lints, [Lint::WideDirectory, Lint::LongFile]);
    }

    #[test]
    fn json_and_sarif_flags_are_parsed() {
        let options = parsed(&["--json", "my-crate"]).unwrap();
        assert_eq!(options.format, OutputFormat::Json);
        assert_eq!(options.scope.as_deref(), Some("my-crate"));
        assert!(parsed(&["--json", "--json"]).is_err());

        let options = parsed(&["--sarif", "my-crate"]).unwrap();
        assert_eq!(options.format, OutputFormat::Sarif);
        assert_eq!(options.scope.as_deref(), Some("my-crate"));
        assert!(parsed(&["--sarif", "--sarif"]).is_err());
        assert!(parsed(&["--json", "--sarif"]).is_err());
        assert!(parsed(&["--sarif", "--json"]).is_err());
    }

    #[test]
    fn the_lock_workspace_fills_the_same_symbols_after_an_ir_round_trip() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/symbols/locks");
        let mut lowered =
            treesitter::ir(&fixture, &Configuration::default(), &[Language::Rust]).unwrap();
        let mut reopened = ir::read(&ir::write(&lowered)).unwrap();
        let bytes = std::fs::read(fixture.join("index.scip")).unwrap();
        let index = scip::read(&bytes).unwrap();
        let counts = scip::fill(&mut lowered, &index).unwrap();
        assert_eq!(scip::fill(&mut reopened, &index), Some(counts));
        assert_eq!(reopened, lowered);
    }

    #[test]
    fn two_targets_are_an_error() {
        let two = [
            "--target",
            "aarch64-apple-darwin",
            "--target=x86_64-pc-windows-msvc",
        ];
        let error = parsed(&two).err().unwrap();
        assert!(error.contains("one target per run"), "{error}");
        let same = [
            "--target",
            "aarch64-apple-darwin",
            "--target=aarch64-apple-darwin",
        ];
        assert_eq!(
            configuration(&same).to_string(),
            "--target aarch64-apple-darwin"
        );
    }

    #[test]
    fn invalid_flags_are_an_error() {
        for words in [
            &["--target"][..],
            &["--target="],
            &["--features"],
            &["--target", "--features", "a"],
            &["--all-features", "--all-features"],
            &["--no-default-features=true"],
            &["--allow", "a", "--allow", "b"],
            &["--allow", "a", "--update-allow", "b"],
            &["--allow="],
            &["--update-allow="],
            &["--json", "--update-allow", "a"],
            &["--sarif", "--update-allow", "a"],
            &["--sarif=true"],
            &["--symbols"],
            &["--symbols="],
            &["--symbols", "a.scip", "--symbols=b.scip"],
            &["--release"],
            &["-p", "my-crate"],
            &["my-crate", "other-crate"],
            &["--backend", "tree-sitter"],
            &["--lang"],
            &["--lang="],
            &["--lang", "cobol"],
            &["--lang", "auto"],
            &["--ignore"],
            &["--ignore="],
            &["--ignore", "wide-directory,"],
            &["--ignore", "not-a-lint"],
        ] {
            assert!(parsed(words).is_err(), "{words:?}");
        }
        assert!(
            parsed(&["--ignore", "not-a-lint"])
                .err()
                .unwrap()
                .contains("'not-a-lint' is not a lint")
        );
    }
}
