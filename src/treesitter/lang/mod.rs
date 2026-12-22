//! Language frontend abstraction and workspace layout discovery types.

pub mod cpp;
pub mod go;
pub(crate) mod jvm;
pub mod python;
pub mod rust;
pub mod swift;
pub mod typescript;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::Error;
use crate::configuration::Configuration;
pub use crate::language::Language;
use crate::tree::{NodeId, Tree};
use crate::treesitter::lowered::{Import, Lowered};

#[derive(Debug, Clone)]
pub struct DiscoveredFile {
    /// Absolute path on disk.
    pub abs_path: PathBuf,
    /// Workspace-relative `/`-separated path.
    pub rel_path: String,
    /// Owning module in `WorkspaceLayout::tree`.
    pub module_id: NodeId,
    /// Owning package in `WorkspaceLayout::tree`.
    pub package_id: NodeId,
    pub language: Language,
    pub is_test: bool,
}

#[derive(Debug, Clone)]
pub struct WorkspaceLayout {
    /// The workspace root every `rel_path` is relative to.
    pub root: PathBuf,
    pub tree: Tree,
    pub files: Vec<DiscoveredFile>,
    /// By workspace-relative path, the module a file belongs to.
    pub file_to_module: HashMap<String, NodeId>,
    /// Map from package name (and crate-normalized snake_case name for Rust) to package `NodeId`.
    pub package_names: HashMap<String, NodeId>,
    /// The files of benchmark targets, by workspace-relative path: test
    /// code whose work is to time what it runs.
    pub benchmarks: HashSet<String>,
    /// By workspace-relative path, the root file of the Rust crate a file is
    /// part of. A package's crate roots share its node but not their imports.
    pub crate_roots: HashMap<String, String>,
}

impl WorkspaceLayout {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            tree: Tree::new(),
            files: Vec::new(),
            file_to_module: HashMap::new(),
            package_names: HashMap::new(),
            benchmarks: HashSet::new(),
            crate_roots: HashMap::new(),
        }
    }
}

/// Result of resolving a language-specific import statement to a workspace target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedImport {
    /// Includes a workspace-relative file before the declaration at `position`.
    File { path: String, position: usize },
    /// Resolves to a target module; optionally names a specific exported item inside it.
    Module {
        module: NodeId,
        /// If `Some`, imports this named symbol from `module` (e.g. `Foo`).
        /// If `None` and `ImportKind::Namespace`, binds `module` itself.
        item_name: Option<String>,
        /// True when the import names a default-exported item.
        is_default: bool,
        /// True when wildcard glob import (`use a::*`, `export * from './a'`).
        is_glob: bool,
    },
    /// Names a member of a class of `module`: a Java static import, or a
    /// Kotlin import of what a class holds. `path` leads from the class to
    /// the member, or, `is_glob`, to the class whose members it all names.
    Member {
        module: NodeId,
        class: String,
        path: Vec<String>,
        is_glob: bool,
    },
}

/// Language frontend trait implemented by the Rust, TypeScript, Go, Python,
/// Swift, Java, Kotlin and C++ frontends.
pub trait LanguageFrontend: Sync {
    fn language(&self) -> Language;

    /// Check if `root` contains a project of this language.
    fn detect(&self, root: &std::path::Path) -> bool;

    /// Check if `root` holds nested standalone sources for an explicit
    /// `--lang` selection when no root manifest is present.
    fn detect_standalone(&self, _root: &std::path::Path) -> bool {
        false
    }

    /// Populate packages, module hierarchy, and discovered source files into `layout`.
    fn discover(
        &self,
        root: &std::path::Path,
        configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error>;

    /// A file lowered to the IR.
    fn lower_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        configuration: &Configuration,
    ) -> Lowered;

    /// What a lowered `import`, written in `from_module` inside `from_file`,
    /// names in the workspace.
    fn bind_import(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport>;

    /// What `import` names when its path may cross a name another import
    /// binds, for an import `bind_import` left unbound. `through(module,
    /// name)` is the module `name` reaches in `module`, as far as the
    /// imports bound so far tell. A language whose paths cannot cross an
    /// import names nothing more.
    fn bind_import_through(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        from_module: NodeId,
        import: &Import,
        through: &dyn Fn(NodeId, &str) -> Option<NodeId>,
    ) -> Option<ResolvedImport> {
        let _ = (layout, from_file, from_module, import, through);
        None
    }
}

/// The text of a source file. A file that is not valid UTF-8 is read
/// lossily, not dropped as empty: a decode error must not cost it its
/// diagnostics.
pub(crate) fn read_source(path: &std::path::Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    let text = String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    without_byte_order_mark(text)
}

/// True when `root` holds at least one non-fixture, non-ignored file matched
/// by `matches_file` within a shallow walk (respecting `.gitignore` even
/// outside a `.git` repository).
pub(crate) fn has_standalone_files(
    root: &std::path::Path,
    skip_dirs: &'static [&'static str],
    skip_suffixes: &'static [&'static str],
    matches_file: impl Fn(&str) -> bool,
) -> bool {
    const EXTRA_SKIP: &[&str] = &[
        "fixtures",
        "testdata",
        "docs",
        "book",
        "reference",
        "references",
    ];
    let mut walk = ignore::WalkBuilder::new(root);
    walk.standard_filters(true);
    walk.require_git(false);
    walk.follow_links(false);
    walk.max_depth(Some(5));
    walk.filter_entry(move |entry| {
        if entry.file_type().is_some_and(|kind| kind.is_dir()) {
            let name = entry.file_name().to_string_lossy();
            if skip_dirs.contains(&name.as_ref())
                || EXTRA_SKIP.contains(&name.as_ref())
                || skip_suffixes.iter().any(|suffix| name.ends_with(suffix))
            {
                return false;
            }
        }
        true
    });
    walk.build().flatten().any(|entry| {
        entry.file_type().is_some_and(|kind| kind.is_file())
            && matches_file(&entry.file_name().to_string_lossy())
    })
}

/// The text of a manifest or other file a frontend reads by hand.
pub(crate) fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    std::fs::read_to_string(path).map(without_byte_order_mark)
}

/// `text` past the byte-order mark an editor may start a UTF-8 file with.
/// U+FEFF is not whitespace, so it would hide the `package`, `module` or
/// `{` that opens the file from a reader that matches text by hand.
fn without_byte_order_mark(mut text: String) -> String {
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    text
}

/// A path relative to `base`, `/`-separated, with `.` components removed.
/// Empty when `path` is not under `base` or climbs out with `..`.
pub(crate) fn relative_path(base: &std::path::Path, path: &std::path::Path) -> String {
    let Ok(relative) = path.strip_prefix(base) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            std::path::Component::CurDir => {}
            _ => return String::new(),
        }
    }
    parts.join("/")
}

/// Whether `/`-separated `relative` matches any glob pattern (`*`, `?`, `**`).
pub(crate) fn matches_any_glob(relative: &str, patterns: &[String]) -> bool {
    let parts: Vec<&str> = relative.split('/').filter(|p| !p.is_empty()).collect();
    patterns.iter().any(|pattern| {
        let pat: Vec<&str> = pattern.split('/').filter(|p| !p.is_empty()).collect();
        path_glob_match(&pat, &parts)
    })
}

/// Whether `/`-separated `relative` is excluded by any pattern or directory prefix.
pub(crate) fn matches_any_exclude(relative: &str, excludes: &[String]) -> bool {
    matches_any_glob(relative, excludes)
        || excludes.iter().any(|pattern| {
            !pattern.contains(['*', '?'])
                && relative
                    .strip_prefix(pattern.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

fn path_glob_match(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.first(), path.first()) {
        (None, None) => true,
        (Some(&"**"), _) => {
            path_glob_match(&pattern[1..], path)
                || (!path.is_empty() && path_glob_match(pattern, &path[1..]))
        }
        (Some(p), Some(s)) => wildcard_match(p, s) && path_glob_match(&pattern[1..], &path[1..]),
        _ => false,
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut at, mut in_text) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while in_text < text.len() {
        match pattern.get(at) {
            Some('*') => {
                star = Some(at);
                mark = in_text;
                at += 1;
            }
            Some('?') => {
                at += 1;
                in_text += 1;
            }
            Some(ch) if *ch == text[in_text] => {
                at += 1;
                in_text += 1;
            }
            _ => match star {
                Some(star) => {
                    at = star + 1;
                    mark += 1;
                    in_text = mark;
                }
                None => return false,
            },
        }
    }
    pattern[at..].iter().all(|ch| *ch == '*')
}

#[cfg(test)]
pub(crate) struct TempWorkspace(PathBuf);

#[cfg(test)]
impl TempWorkspace {
    pub(crate) fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("deslop-ts-{name}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What the lints read of the workspace at `root`, as `frontend` alone
/// lowers it.
#[cfg(test)]
pub(crate) fn program_of(
    root: &std::path::Path,
    frontend: &dyn LanguageFrontend,
    configuration: &Configuration,
) -> crate::analysis::Program {
    let mut layout = WorkspaceLayout::new(root.to_path_buf());
    frontend
        .discover(root, configuration, &mut layout)
        .expect("discovery succeeds");
    let lowered = layout
        .files
        .iter()
        .map(|file| {
            let source = std::fs::read_to_string(&file.abs_path).expect("read source");
            frontend.lower_file(file, &source, configuration)
        })
        .collect();
    let workspace = crate::treesitter::bind::bind(layout, lowered, &[frontend]);
    crate::analysis::analyze(&workspace)
}
