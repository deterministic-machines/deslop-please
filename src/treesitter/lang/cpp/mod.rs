//! A C++ source tree has one architectural module per directory.

mod discovery;
mod lower;
pub(crate) use discovery::cmake_root;

#[cfg(test)]
mod tests;

use std::path::{Component, Path};

use super::{DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout};
use crate::Error;
use crate::configuration::Configuration;
use crate::tree::NodeId;
use crate::treesitter::lowered::{Import, ImportKind, Lowered};

pub(crate) struct CppFrontend;

pub(crate) const ANONYMOUS_NAMESPACE: &str = "(anonymous namespace)";

impl LanguageFrontend for CppFrontend {
    fn language(&self) -> Language {
        Language::Cpp
    }

    fn detect(&self, root: &Path) -> bool {
        discovery::contains_source(root)
    }

    fn discover(
        &self,
        root: &Path,
        _configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        discovery::discover(root, layout)
    }

    fn lower_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        _configuration: &Configuration,
    ) -> Lowered {
        lower::lower(file, source)
    }

    fn bind_import(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        _from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        let ImportKind::Include { position } = import.kind else {
            return None;
        };
        let path = include_path(&from_file.rel_path, import.specifier.as_deref()?)?;
        layout
            .file_to_module
            .contains_key(&path)
            .then_some(ResolvedImport::File { path, position })
    }
}

pub(crate) fn has_root_source(root: &Path) -> bool {
    root.read_dir().is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file()) && is_source(&entry.path())
        })
    })
}

fn is_source(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx")
    )
}

/// Resolve a quoted include from its own file, within the scanned tree.
fn include_path(from_file: &str, specifier: &str) -> Option<String> {
    let mut components: Vec<_> = from_file.split('/').collect();
    components.pop()?;
    for component in Path::new(specifier).components() {
        match component {
            Component::Normal(name) => components.push(name.to_str()?),
            Component::CurDir => {}
            Component::ParentDir => {
                components.pop()?;
            }
            _ => return None,
        }
    }
    Some(components.join("/"))
}
