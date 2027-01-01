//! Language frontend abstraction and workspace layout discovery types.

pub mod cpp;
pub mod go;
pub(crate) mod jvm;
mod members;
pub mod python;
pub mod rust;
pub mod swift;
pub mod typescript;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use ignore::WalkBuilder;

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
    /// By depending package, the name a renamed dependency is written
    /// under (`a = { package = "aa", .. }` lets that package write `a::`)
    /// and the package it names. A rename is local to the depending
    /// package, so it cannot live in `package_names`.
    pub package_aliases: HashMap<NodeId, HashMap<String, NodeId>>,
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
            package_aliases: HashMap::new(),
            benchmarks: HashSet::new(),
            crate_roots: HashMap::new(),
        }
    }

    /// The package `name` names as code in package `from` writes it: a
    /// dependency that package renamed wins over the workspace-wide name.
    pub fn package_named(&self, from: NodeId, name: &str) -> Option<NodeId> {
        self.package_aliases
            .get(&from)
            .and_then(|aliases| aliases.get(name))
            .copied()
            .or_else(|| self.package_names.get(name).copied())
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

/// A walk of `directory` that leaves out what version control ignores and
/// takes the paths in their order.
pub(crate) fn walker(directory: &std::path::Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(directory);
    walk.standard_filters(true);
    walk.follow_links(false);
    walk.sort_by_file_path(|a, b| a.cmp(b));
    walk
}

/// A file's name without what is after its last dot.
pub(crate) fn file_stem(file_name: &str) -> &str {
    let parts = file_name.rsplit_once('.');
    parts.map_or(file_name, |(stem, _)| stem)
}

/// Whether `name`, a module's or a directory's, is what most languages call
/// the one that holds tests.
pub(crate) fn names_tests(name: &str) -> bool {
    matches!(name, "test" | "tests")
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
