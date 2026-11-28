//! Language frontend abstraction and workspace layout discovery types.

pub mod go;
pub mod python;
pub mod rust;
pub mod typescript;

use std::collections::HashMap;
use std::path::PathBuf;

use crate::Error;
use crate::configuration::Configuration;
use crate::model::NodeId;
use crate::model::Tree;
use crate::treesitter::summary::{FileSummary, RawImport};

pub use crate::model::Language;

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
}

impl WorkspaceLayout {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            tree: Tree::new(),
            files: Vec::new(),
            file_to_module: HashMap::new(),
            package_names: HashMap::new(),
        }
    }
}

/// Result of resolving a language-specific import statement to a workspace target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedImport {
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
}

/// Language frontend trait implemented by the Rust, TypeScript, Go and Python
/// frontends.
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

    /// Parse a single source file with Tree-sitter and extract its `FileSummary`.
    fn extract_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        configuration: &Configuration,
    ) -> FileSummary;

    /// Resolve a `RawImport` written in `from_module` (inside `from_file`) to a workspace target.
    fn resolve_import(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        from_module: NodeId,
        import: &RawImport,
    ) -> Option<ResolvedImport>;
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
