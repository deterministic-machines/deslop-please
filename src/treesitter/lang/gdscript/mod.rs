//! GDScript frontend: a Godot project, its scripts, and the names Godot makes
//! global, lowered by Tree-sitter into the IR.
//!
//! A Godot project is the directory holding `project.godot`. Each of its
//! top-level directories is a package, the directories below are modules, and
//! each script is a module of its own holding one class: the type the file
//! is. A `class_name` makes that type's name global, and so does an autoload
//! of `project.godot`; `preload` and `load` of a script in a constant, and an
//! `extends` by path, name it from one file. The lowering turns each such
//! use into an import of the type, so binding finds it as it finds any.

mod discovery;
mod lower;

use std::collections::HashMap;
use std::path::Path;
use std::sync::RwLock;

use crate::Error;
use crate::configuration::Configuration;
use crate::tree::NodeId;
use crate::treesitter::lang::{
    DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout,
};
use crate::treesitter::lowered::{Import, ImportKind, Lowered};

/// What the whole project tells about each script, which one file alone does
/// not: the name of the type it is, and which names are global.
#[derive(Debug, Default)]
pub(crate) struct Project {
    /// By workspace-relative path, the name of the type a script is.
    types: HashMap<String, String>,
    /// By the name Godot makes global (`class_name`, autoload), the
    /// workspace-relative path of the script.
    globals: HashMap<String, String>,
}

impl Project {
    /// The workspace-relative path a `res://` path names.
    fn script(&self, res: &str) -> Option<&str> {
        let relative = res.strip_prefix("res://")?;
        self.types
            .get_key_value(relative)
            .map(|(path, _)| path.as_str())
    }

    /// The name of the type the script at `path` is.
    fn type_of(&self, path: &str) -> Option<&str> {
        self.types.get(path).map(String::as_str)
    }
}

/// Godot projects: `project.godot`, its autoloads, and its `.gd` scripts.
#[derive(Default)]
pub struct GDScriptFrontend {
    project: RwLock<Project>,
}

impl LanguageFrontend for GDScriptFrontend {
    fn language(&self) -> Language {
        Language::GDScript
    }

    fn detect(&self, root: &Path) -> bool {
        root.join("project.godot").is_file()
    }

    fn discover(
        &self,
        root: &Path,
        _configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        let project = discovery::discover(root, layout)?;
        *self
            .project
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = project;
        Ok(())
    }

    fn lower_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        _configuration: &Configuration,
    ) -> Lowered {
        let project = self
            .project
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        lower::lower(file, source, &project)
    }

    /// A lowered import names the script by its workspace-relative path, and
    /// the type it is by name.
    fn bind_import(
        &self,
        layout: &WorkspaceLayout,
        _from_file: &DiscoveredFile,
        _from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        let module = *layout.file_to_module.get(import.specifier.as_deref()?)?;
        let ImportKind::Named { name, .. } = &import.kind else {
            return None;
        };
        Some(ResolvedImport::Module {
            module,
            item_name: Some(name.clone()),
            is_default: false,
            is_glob: false,
        })
    }
}

#[cfg(test)]
mod tests;
