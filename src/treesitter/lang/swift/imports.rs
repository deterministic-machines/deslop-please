//! What a Swift `import` names: a Swift target (`Package`) of the workspace,
//! or one named declaration inside that target (`import struct Core.Queue`).

use crate::language::Language;
use crate::tree::NodeKind;
use crate::treesitter::lang::{ResolvedImport, WorkspaceLayout};
use crate::treesitter::lowered::{Import, ImportKind};

/// The workspace target (and optionally single item) that `import` names.
pub(crate) fn bind_import(layout: &WorkspaceLayout, import: &Import) -> Option<ResolvedImport> {
    if import.kind == ImportKind::SideEffect {
        return None;
    }
    let module_name = import.path.first()?;
    let &package = layout.package_names.get(module_name)?;
    let node = layout.tree.node(package);
    if node.kind != NodeKind::Package || node.language != Some(Language::Swift) {
        return None;
    }
    let item_name = match &import.kind {
        ImportKind::Named { name, .. } => Some(name.clone()),
        _ => None,
    };
    Some(ResolvedImport::Module {
        module: package,
        item_name,
        is_default: false,
        is_glob: import.kind == ImportKind::Glob,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::super::SwiftFrontend;
    use super::*;
    use crate::configuration::Configuration;
    use crate::treesitter::lang::{LanguageFrontend, TempWorkspace};
    use crate::treesitter::lowered::Scope;

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write fixture file");
    }

    #[test]
    fn resolves_workspace_targets_and_skips_external_frameworks() {
        let temp = TempWorkspace::new("swift-imports");
        let root = temp.path();
        write(
            root,
            "Package.swift",
            r#"
import PackageDescription
let package = Package(
    name: "Shop",
    targets: [
        .target(name: "Core"),
        .target(name: "App", dependencies: ["Core"]),
    ]
)
"#,
        );
        write(root, "Sources/Core/Queue.swift", "public struct Queue {}\n");
        write(root, "Sources/App/App.swift", "import Core\n");

        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        SwiftFrontend
            .discover(root, &Configuration::default(), &mut layout)
            .expect("discover succeeds");

        let glob = bind_import(
            &layout,
            &Import {
                scope: Scope::File,
                path: vec!["Core".to_owned()],
                specifier: Some("Core".to_owned()),
                kind: ImportKind::Glob,
                reexport: false,
            },
        );
        assert!(matches!(
            glob,
            Some(ResolvedImport::Module {
                item_name: None,
                is_glob: true,
                ..
            })
        ));

        let named = bind_import(
            &layout,
            &Import {
                scope: Scope::File,
                path: vec!["Core".to_owned(), "Queue".to_owned()],
                specifier: Some("Core.Queue".to_owned()),
                kind: ImportKind::Named {
                    name: "Queue".to_owned(),
                    alias: None,
                },
                reexport: false,
            },
        );
        assert!(matches!(
            named,
            Some(ResolvedImport::Module {
                item_name: Some(ref name),
                is_glob: false,
                ..
            }) if name == "Queue"
        ));

        let external = bind_import(
            &layout,
            &Import {
                scope: Scope::File,
                path: vec!["Foundation".to_owned()],
                specifier: Some("Foundation".to_owned()),
                kind: ImportKind::Glob,
                reexport: false,
            },
        );
        assert!(external.is_none());
    }
}
