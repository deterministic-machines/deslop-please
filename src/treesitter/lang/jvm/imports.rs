//! What a Java or Kotlin import names: the module of the workspace whose
//! segments are the import's package, and a class, function or property
//! there. When two builds hold the package, the importing file's own build
//! wins if it has a file of the name a named import takes, then the one
//! other build that has one, then the importing file's own build. When the
//! importing build has no such file and more than one other build does, the
//! import binds to nothing: discovery reads no dependencies between builds,
//! so any pick among them would be a guess.
//!
//! An import of a member of a class (`import static a.Queue.LIMIT`,
//! `import a.Queue.Inner`) names the longest start of its path that is a
//! module, and the class there that the rest leads through.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use crate::language::Language;
use crate::tree::{NodeId, Tree};
use crate::treesitter::lang::{DiscoveredFile, ResolvedImport, WorkspaceLayout};
use crate::treesitter::lowered::{Import, ImportKind};

/// How a frontend binds Java or Kotlin imports, with what it learns of the
/// workspace the first time it needs it.
#[derive(Default)]
pub(in crate::treesitter::lang) struct Imports {
    /// What each module's files are called, extension left off: a Java
    /// file is named for its public class.
    stems: OnceLock<HashMap<NodeId, HashSet<String>>>,
}

impl Imports {
    pub fn bind(
        &self,
        layout: &WorkspaceLayout,
        from: &DiscoveredFile,
        import: &Import,
    ) -> Option<ResolvedImport> {
        let (name, is_glob) = match &import.kind {
            ImportKind::Named { name, .. } => (Some(name), false),
            ImportKind::Glob => (None, true),
            _ => return None,
        };
        let packages = packages(layout);
        for split in (1..=import.path.len()).rev() {
            let (modules, rest) = import.path.split_at(split);
            let candidates: Vec<NodeId> = packages
                .iter()
                .filter_map(|&package| descend(&layout.tree, package, modules))
                .collect();
            if candidates.is_empty() {
                continue;
            }
            let Some((class, members)) = rest.split_first() else {
                return Some(ResolvedImport::Module {
                    module: self.choose(layout, from, &candidates, name)?,
                    item_name: name.cloned(),
                    is_default: false,
                    is_glob,
                });
            };
            return Some(ResolvedImport::Member {
                module: self.choose(layout, from, &candidates, Some(class))?,
                class: class.clone(),
                path: members.iter().chain(name).cloned().collect(),
                is_glob,
            });
        }
        None
    }

    /// Which of the modules `candidates` an import of `name` means: the one
    /// of the importing file's build if it has a file of that name, else
    /// the only other one with one, else the one of the importing file's
    /// build. None when several other builds have a file of that name.
    fn choose(
        &self,
        layout: &WorkspaceLayout,
        from: &DiscoveredFile,
        candidates: &[NodeId],
        name: Option<&String>,
    ) -> Option<NodeId> {
        if let [only] = candidates {
            return Some(*only);
        }
        let stems = self.stems.get_or_init(|| stems(layout));
        let declares = |module: &&NodeId| {
            name.is_some_and(|name| stems.get(*module).is_some_and(|in_it| in_it.contains(name)))
        };
        let own = |module: &&NodeId| layout.tree.package_of(**module) == Some(from.package_id);
        if let Some(module) = candidates
            .iter()
            .find(|module| declares(module) && own(module))
        {
            return Some(*module);
        }
        let mut declaring = candidates.iter().filter(declares);
        if let Some(module) = declaring.next() {
            return declaring.next().is_none().then_some(*module);
        }
        Some(*candidates.iter().find(own).unwrap_or(&candidates[0]))
    }
}

/// The Java and Kotlin builds of the workspace, in the order they were
/// found.
fn packages(layout: &WorkspaceLayout) -> Vec<NodeId> {
    let mut packages: Vec<NodeId> = layout
        .package_names
        .values()
        .copied()
        .filter(|&package| {
            layout
                .tree
                .node(package)
                .language
                .is_some_and(Language::is_jvm)
        })
        .collect();
    packages.sort_unstable();
    packages.dedup();
    packages
}

/// The module `segments` lead to from `package`.
fn descend(tree: &Tree, package: NodeId, segments: &[String]) -> Option<NodeId> {
    segments.iter().try_fold(package, |module, segment| {
        tree.find_child_by_name(module, segment)
    })
}

fn stems(layout: &WorkspaceLayout) -> HashMap<NodeId, HashSet<String>> {
    let mut stems: HashMap<NodeId, HashSet<String>> = HashMap::new();
    for file in &layout.files {
        if let Some(stem) = file.abs_path.file_stem() {
            stems
                .entry(file.module_id)
                .or_default()
                .insert(stem.to_string_lossy().into_owned());
        }
    }
    stems
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::treesitter::lang::TempWorkspace;
    use crate::treesitter::lang::jvm::discover;
    use crate::treesitter::lowered::Scope;

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn import(path: &str, kind: ImportKind) -> Import {
        Import {
            scope: Scope::File,
            path: path.split('.').map(str::to_owned).collect(),
            specifier: Some(path.to_owned()),
            kind,
            reexport: false,
        }
    }

    fn named(name: &str) -> ImportKind {
        ImportKind::Named {
            name: name.to_owned(),
            alias: None,
        }
    }

    #[test]
    fn an_import_names_the_package_that_declares_the_class() {
        let temp = TempWorkspace::new("jvm-imports");
        let root = temp.path();
        write(root, "settings.gradle", "");
        write(root, "core/build.gradle", "");
        write(
            root,
            "core/src/main/java/a/shared/Ring.java",
            "package a.shared;\n",
        );
        write(root, "app/build.gradle", "");
        write(
            root,
            "app/src/main/java/a/shared/Util.java",
            "package a.shared;\n",
        );
        write(
            root,
            "app/src/main/java/a/app/Main.java",
            "package a.app;\n",
        );
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        discover(root, &mut layout, Language::Java, ".java").unwrap();
        let main = layout
            .files
            .iter()
            .find(|file| file.rel_path.ends_with("Main.java"))
            .unwrap()
            .clone();
        let imports = Imports::default();
        let display = |resolved: Option<ResolvedImport>| match resolved {
            Some(ResolvedImport::File { path, .. }) => path,
            Some(ResolvedImport::Module {
                module, item_name, ..
            }) => format!(
                "{} {}",
                layout.tree.display(module),
                item_name.unwrap_or_default()
            ),
            Some(ResolvedImport::Member {
                module,
                class,
                path,
                is_glob,
            }) => format!(
                "{} {class}.{}{}",
                layout.tree.display(module),
                path.join("."),
                if is_glob { "*" } else { "" }
            ),
            None => "none".to_owned(),
        };
        assert_eq!(
            display(imports.bind(&layout, &main, &import("a.shared", named("Ring")))),
            "core.a.shared Ring"
        );
        assert_eq!(
            display(imports.bind(&layout, &main, &import("a.shared", named("Util")))),
            "app.a.shared Util"
        );
        assert_eq!(
            display(imports.bind(&layout, &main, &import("a.shared", ImportKind::Glob))),
            "app.a.shared ",
            "a glob of a package two builds hold takes the importing build's"
        );
        assert_eq!(
            display(imports.bind(&layout, &main, &import("java.util", named("List")))),
            "none"
        );
        assert_eq!(
            display(imports.bind(&layout, &main, &import("a.shared.Ring", named("Inner")))),
            "core.a.shared Ring.Inner",
            "a class's member is reached through the class"
        );
        assert_eq!(
            display(imports.bind(&layout, &main, &import("a.shared.Ring", ImportKind::Glob))),
            "core.a.shared Ring.*"
        );
    }

    #[test]
    fn a_class_two_builds_declare_is_taken_from_the_importing_build() {
        let temp = TempWorkspace::new("jvm-imports-twice");
        let root = temp.path();
        write(root, "settings.gradle", "");
        for build in ["backend", "frontend"] {
            write(root, &format!("{build}/build.gradle"), "");
            write(
                root,
                &format!("{build}/src/main/java/a/service/Application.java"),
                "package a.service;\n",
            );
        }
        write(
            root,
            "frontend/src/main/java/a/engine/Engine.java",
            "package a.engine;\n",
        );
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        discover(root, &mut layout, Language::Java, ".java").unwrap();
        let engine = layout
            .files
            .iter()
            .find(|file| file.rel_path.ends_with("Engine.java"))
            .unwrap()
            .clone();
        let imports = Imports::default();
        let module = |resolved: Option<ResolvedImport>| match resolved {
            Some(ResolvedImport::Module { module, .. } | ResolvedImport::Member { module, .. }) => {
                layout.tree.display(module)
            }
            Some(ResolvedImport::File { path, .. }) => path,
            None => "none".to_owned(),
        };
        assert_eq!(
            module(imports.bind(&layout, &engine, &import("a.service", named("Application")))),
            "frontend.a.service"
        );
        assert_eq!(
            module(imports.bind(
                &layout,
                &engine,
                &import("a.service.Application", named("start"))
            )),
            "frontend.a.service",
            "a member is reached through the importing build's class"
        );
    }

    #[test]
    fn a_class_more_than_one_other_build_declares_binds_to_nothing() {
        let temp = TempWorkspace::new("jvm-imports-ambiguous");
        let root = temp.path();
        write(root, "settings.gradle", "");
        for build in ["backend", "frontend", "tools"] {
            write(root, &format!("{build}/build.gradle"), "");
        }
        for build in ["backend", "frontend"] {
            write(
                root,
                &format!("{build}/src/main/java/a/service/Application.java"),
                "package a.service;\n",
            );
        }
        write(
            root,
            "backend/src/main/java/a/service/Billing.java",
            "package a.service;\n",
        );
        // The importing build holds the package too, but not the class.
        write(
            root,
            "tools/src/main/java/a/service/Settings.java",
            "package a.service;\n",
        );
        write(
            root,
            "tools/src/main/java/a/cli/Cli.java",
            "package a.cli;\n",
        );
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        discover(root, &mut layout, Language::Java, ".java").unwrap();
        let cli = layout
            .files
            .iter()
            .find(|file| file.rel_path.ends_with("Cli.java"))
            .unwrap()
            .clone();
        let imports = Imports::default();
        let module = |resolved: Option<ResolvedImport>| match resolved {
            Some(ResolvedImport::Module { module, .. } | ResolvedImport::Member { module, .. }) => {
                layout.tree.display(module)
            }
            Some(ResolvedImport::File { path, .. }) => path,
            None => "none".to_owned(),
        };
        assert_eq!(
            module(imports.bind(&layout, &cli, &import("a.service", named("Application")))),
            "none",
            "neither build is the importing file's, and nothing says which it uses"
        );
        assert_eq!(
            module(imports.bind(
                &layout,
                &cli,
                &import("a.service.Application", named("start"))
            )),
            "none"
        );
        assert_eq!(
            module(imports.bind(&layout, &cli, &import("a.service", named("Billing")))),
            "backend.a.service",
            "a class only one other build declares is still taken from it"
        );
        assert_eq!(
            module(imports.bind(&layout, &cli, &import("a.service", named("Settings")))),
            "tools.a.service"
        );
    }
}
