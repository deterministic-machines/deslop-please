use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use ignore::{Walk, WalkBuilder};

use super::{include_path, is_source, lower};
use crate::Error;
use crate::tree::NodeKind;
use crate::treesitter::lang::{
    DiscoveredFile, Language, WorkspaceLayout, read_text, relative_path,
};

fn foreign_build(dir: &Path) -> bool {
    [
        "Cargo.toml",
        "package.json",
        "tsconfig.json",
        "jsconfig.json",
        "pnpm-workspace.yaml",
        "go.mod",
        "go.work",
        "pyproject.toml",
        "setup.py",
        "setup.cfg",
        "Package.swift",
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
    ]
    .iter()
    .any(|manifest| dir.join(manifest).is_file())
}

fn declares_project(manifest: &Path) -> bool {
    // shortcut: recognize a project command at the start of a line, use a CMake parser for build evaluation.
    read_text(manifest).is_ok_and(|text| {
        text.lines().any(|line| {
            line.split_once('(')
                .is_some_and(|(command, _)| command.trim().eq_ignore_ascii_case("project"))
        })
    })
}

pub(crate) fn cmake_root(first: &Path) -> &Path {
    let mut root = first;
    for dir in first.ancestors() {
        let manifest = dir.join("CMakeLists.txt");
        if manifest.is_file() {
            root = dir;
            if declares_project(&manifest) {
                break;
            }
        }
        if dir.join(".git").exists() || foreign_build(dir) {
            break;
        }
    }
    root
}

fn files(root: &Path) -> Walk {
    let cmake = root.join("CMakeLists.txt").is_file();
    WalkBuilder::new(root)
        .follow_links(false)
        .filter_entry(move |entry| {
            if entry.depth() == 0 || !entry.file_type().is_some_and(|kind| kind.is_dir()) {
                return true;
            }
            let name = entry.file_name().to_str().unwrap_or_default();
            if matches!(
                name,
                "build" | "CMakeFiles" | "target" | "vendor" | "node_modules" | "_deps"
            ) || name.starts_with("cmake-build-")
            {
                return false;
            }
            let dir = entry.path();
            let manifest = dir.join("CMakeLists.txt");
            !dir.join(".git").exists()
                && !dir.join("CMakeCache.txt").is_file()
                && (!manifest.is_file() || (cmake && !declares_project(&manifest)))
                && !foreign_build(dir)
        })
        .build()
}

pub(super) fn contains_source(root: &Path) -> bool {
    files(root).flatten().any(|entry| {
        entry.file_type().is_some_and(|kind| kind.is_file()) && is_source(entry.path())
    })
}

pub(super) fn discover(root: &Path, layout: &mut WorkspaceLayout) -> Result<(), Error> {
    let mut sources = BTreeSet::new();
    let mut headers = HashSet::new();
    for entry in files(root) {
        let entry =
            entry.map_err(|e| Error::new(format!("cannot walk `{}`: {e}", root.display())))?;
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if is_source(path) {
            sources.insert(relative_path(root, path));
        } else if path.extension().is_some_and(|ext| ext == "h") {
            headers.insert(relative_path(root, path));
        }
    }
    // A plain .h belongs to C++ only when reached from a known C++ file.
    let mut pending: Vec<_> = sources.iter().cloned().collect();
    while !headers.is_empty()
        && let Some(file) = pending.pop()
    {
        let path = root.join(&file);
        let bytes = fs::read(&path)
            .map_err(|e| Error::new(format!("cannot read `{}`: {e}", path.display())))?;
        for specifier in lower::includes(&String::from_utf8_lossy(&bytes)) {
            if let Some(path) = include_path(&file, &specifier)
                && headers.remove(&path)
            {
                sources.insert(path.clone());
                pending.push(path);
            }
        }
    }

    let name = root.file_name().and_then(|s| s.to_str()).unwrap_or(".");
    let name = format!("{name} (C++)");
    let package = layout.tree.child_with_lang(
        layout.tree.root(),
        NodeKind::Package,
        &name,
        Some(Language::Cpp),
    );
    for relative in sources {
        let mut module = package;
        let mut test = false;
        let mut parts = relative.split('/');
        let file_name = parts.next_back().expect("source file has a name");
        for part in parts {
            module = layout.tree.child(module, NodeKind::Module, part);
            test |= matches!(part, "test" | "tests");
        }
        let stem = file_name
            .rsplit_once('.')
            .map_or(file_name, |(stem, _)| stem);
        let is_test = test
            || stem.starts_with("test_")
            || stem.ends_with("_test")
            || stem.ends_with("_tests");
        layout.file_to_module.insert(relative.clone(), module);
        layout.files.push(DiscoveredFile {
            abs_path: root.join(&relative),
            rel_path: relative,
            module_id: module,
            package_id: package,
            language: Language::Cpp,
            is_test,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::treesitter::lang::TempWorkspace;

    fn write(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn discovers_directory_modules_and_only_reachable_plain_headers() {
        let temp = TempWorkspace::new("cpp-discovery");
        let root = temp.path();
        write(
            root,
            "core/queue.cpp",
            "#include \"../api/queue.h\"\n#include <foreign.h>\n",
        );
        write(root, "api/queue.h", "#include \"./item.h\"\n");
        write(root, "api/item.h", "#include \"queue.h\"\n");
        write(root, "api/foreign.h", "");
        write(root, "api/c_only.h", "");
        write(root, "api/c.c", "#include \"c_only.h\"\n");
        write(root, "core/queue_test.cc", "");
        write(root, "tests/api.cxx", "");
        write(root, "vendor/some.cpp", "");
        write(root, "nested/Cargo.toml", "");
        write(root, "nested/other.cpp", "");
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        discover(root, &mut layout).unwrap();
        let paths: Vec<_> = layout
            .files
            .iter()
            .map(|file| (file.rel_path.as_str(), file.is_test))
            .collect();
        assert_eq!(
            paths,
            [
                ("api/item.h", false),
                ("api/queue.h", false),
                ("core/queue.cpp", false),
                ("core/queue_test.cc", true),
                ("tests/api.cxx", true)
            ]
        );
        assert_eq!(
            layout.file_to_module["api/item.h"],
            layout.file_to_module["api/queue.h"]
        );
        assert_ne!(
            layout.file_to_module["api/item.h"],
            layout.file_to_module["core/queue.cpp"]
        );
        assert_eq!(include_path("core/file.cpp", "../../outside.h"), None);
    }

    #[test]
    fn a_cmake_project_above_the_invocation_is_a_root_only_if_it_has_cpp() {
        let temp = TempWorkspace::new("cpp-root");
        let root = temp.path();
        write(root, "CMakeLists.txt", "");
        write(root, "src/helper.c", "");
        write(root, "src/helper.h", "");
        assert!(!contains_source(root));
        write(root, "src/helper.cpp", "");
        assert_eq!(
            crate::treesitter::workspace_root(&root.join("src"), &[Language::Cpp]),
            root
        );
    }

    #[test]
    fn explicit_cpp_scan_uses_the_cmake_project_in_a_cargo_member() {
        let temp = TempWorkspace::new("cpp-cargo-member");
        let root = temp.path();
        write(root, "Cargo.toml", "[workspace]\nmembers = ['native']\n");
        write(
            root,
            "native/Cargo.toml",
            "[package]\nname = 'native'\nversion = '0.1.0'\n",
        );
        write(root, "native/CMakeLists.txt", "project(native)\n");
        write(root, "native/src/ffi.cpp", "void ffi() {}\n");
        let start = root.join("native/src");
        let paths = crate::treesitter::load(
            &start,
            &Default::default(),
            &[Language::Cpp],
            |layout, _| {
                layout
                    .files
                    .into_iter()
                    .map(|file| file.rel_path)
                    .collect::<Vec<_>>()
            },
        )
        .unwrap();
        assert_eq!(paths, ["src/ffi.cpp"]);
        assert_eq!(crate::treesitter::workspace_root(&start, &[]), root);
    }

    #[test]
    fn cmake_fragments_share_the_project_root_and_nested_projects_are_independent() {
        let temp = TempWorkspace::new("cpp-cmake-fragments");
        let root = temp.path();
        write(
            root,
            "CMakeLists.txt",
            "project(outer)\nadd_subdirectory(src)\n",
        );
        write(
            root,
            "src/CMakeLists.txt",
            "# project(example)\nadd_library(queue queue.cpp)\n",
        );
        write(root, "src/queue.cpp", "#include \"../include/queue.h\"\n");
        write(root, "include/queue.h", "");
        write(
            root,
            "tools/CMakeLists.txt",
            "PROJECT (inner LANGUAGES CXX)\n",
        );
        write(root, "tools/src/main.cpp", "");
        write(root, "nested/.git", "");
        write(
            root,
            "nested/src/CMakeLists.txt",
            "add_library(other other.cpp)",
        );
        write(root, "nested/src/other.cpp", "");
        write(root, "python/pyproject.toml", "");
        write(
            root,
            "python/ext/CMakeLists.txt",
            "add_library(ext ext.cpp)",
        );
        write(root, "python/ext/ext.cpp", "");

        let discovered = |start: &Path| {
            crate::treesitter::load(start, &Default::default(), &[Language::Cpp], |layout, _| {
                let paths: Vec<_> = layout.files.into_iter().map(|f| f.rel_path).collect();
                (layout.root, paths)
            })
            .unwrap()
        };
        assert_eq!(discovered(&root.join("src")), discovered(root));
        assert_eq!(discovered(root).1, ["include/queue.h", "src/queue.cpp"]);
        assert_eq!(
            discovered(&root.join("tools/src")),
            (root.join("tools"), vec!["src/main.cpp".to_owned()])
        );
        for path in ["nested/src", "python/ext"] {
            assert_eq!(discovered(&root.join(path)).0, root.join(path));
        }
    }

    #[test]
    fn nested_fixtures_do_not_activate_cpp_in_a_foreign_workspace() {
        use crate::configuration::Configuration;
        let temp = TempWorkspace::new("cpp-mixed");
        let root = temp.path();
        write(root, "go.mod", "module mixed\n");
        write(root, "src/main.go", "package main");
        write(root, "fixtures/data.cpp", "");
        let langs = || {
            crate::treesitter::load(
                &root.join("src"),
                &Configuration::default(),
                &[],
                |layout, _| {
                    assert_eq!(layout.root, root);
                    layout
                        .files
                        .into_iter()
                        .map(|file| file.language)
                        .collect::<Vec<_>>()
                },
            )
            .unwrap()
        };
        assert_eq!(langs(), [Language::Go]);
        write(root, "CMakeLists.txt", "");
        assert_eq!(langs(), [Language::Go, Language::Cpp]);
    }
}
