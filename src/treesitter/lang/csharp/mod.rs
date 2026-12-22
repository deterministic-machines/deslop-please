//! C# frontend: a workspace of projects, a module for each namespace its files
//! declare, and `tree-sitter-c-sharp`.
//!
//! A directory with a `.csproj` is a `Package`, named by that file. Below it the
//! modules are the segments of the namespaces its files declare, not its
//! directories, past the project's root namespace: in the project `Shop.Core`,
//! `namespace Shop.Core.Queue` is the module `Queue`, which reads
//! `Shop.Core.Queue`. What is in the root namespace, or in none, is in the
//! package's own module.
//!
//! No import binds to one module: a namespace may be written in several
//! projects, and code sees those around its own with no import. Binding looks
//! names up by namespace instead, among the projects that a project refers to.

mod discovery;
mod lower;
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::Path;

use crate::Error;
use crate::configuration::Configuration;
use crate::language::Language;
use crate::tree::{NodeId, NodeKind, Tree};
use crate::treesitter::lang::{DiscoveredFile, LanguageFrontend, ResolvedImport, WorkspaceLayout};
use crate::treesitter::lowered::{Import, Lowered};

pub(crate) use discovery::{has_source, is_project, workspace_root};

pub struct CSharpFrontend;

/// What a project's file says that its code is read by.
#[derive(Debug, Clone, Default)]
pub struct Project {
    /// The namespace its modules leave out of their paths.
    pub root_namespace: String,
    /// The packages whose types its code can name, itself among them; none
    /// for files of no project, which may be compiled into any.
    pub sees: Option<HashSet<NodeId>>,
    /// The namespaces every file of it uses: `<Using Include="Xunit" />`.
    pub usings: Vec<String>,
}

impl Project {
    /// The module of `namespace` in the project's `package`, made if it is
    /// new.
    pub fn module(&self, tree: &mut Tree, package: NodeId, namespace: &str) -> NodeId {
        let below = match namespace.strip_prefix(self.root_namespace.as_str()) {
            Some("") => "",
            Some(rest) if self.root_namespace.is_empty() => rest,
            Some(rest) => rest.strip_prefix('.').unwrap_or(namespace),
            None => namespace,
        };
        below
            .split('.')
            .filter(|segment| !segment.is_empty())
            .fold(package, |module, segment| {
                tree.child(module, NodeKind::Module, segment)
            })
    }
}

impl LanguageFrontend for CSharpFrontend {
    fn language(&self) -> Language {
        Language::CSharp
    }

    /// Whether `root` itself holds a solution or a project.
    fn detect(&self, root: &Path) -> bool {
        discovery::is_project(root)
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

    /// None: a `using` names a namespace, which binding looks names up in.
    fn bind_import(
        &self,
        _layout: &WorkspaceLayout,
        _from_file: &DiscoveredFile,
        _from_module: NodeId,
        _import: &Import,
    ) -> Option<ResolvedImport> {
        None
    }
}
