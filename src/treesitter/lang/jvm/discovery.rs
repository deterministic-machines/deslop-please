//! Java and Kotlin discovery: the builds of the workspace, and for each
//! source file the build it belongs to, the package it declares, and whether
//! it is test code.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

use super::{BUILD_FILES, is_build, is_build_root};
use crate::Error;
use crate::tree::{NodeId, NodeKind};
use crate::treesitter::lang::{DiscoveredFile, Language, WorkspaceLayout, relative_path};

/// Directories a build writes its output to. Discovery skips them when they sit
/// in a build.
const OUTPUT_DIRECTORIES: [&str; 6] =
    ["build", "target", "out", ".gradle", "node_modules", ".idea"];

/// The source set JMH benchmarks are written in. Its files are benchmarks,
/// which may read the clock.
const BENCHMARKS: &str = "jmh";

/// Register every file of `language` under `root`, whose names end in
/// `extension`, with the builds and packages they are in.
pub(in crate::treesitter::lang) fn discover(
    root: &Path,
    layout: &mut WorkspaceLayout,
    language: Language,
    extension: &str,
) -> Result<(), Error> {
    let names = build_names(root, layout);
    let mut builds: HashMap<PathBuf, NodeId> = HashMap::new();
    for entry in walker(root).build() {
        let entry =
            entry.map_err(|e| Error::new(format!("cannot walk `{}`: {e}", root.display())))?;
        if !entry.file_type().is_some_and(|kind| kind.is_file())
            || !entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.len() > extension.len() && name.ends_with(extension))
        {
            continue;
        }
        let path = entry.path();
        let build_dir = path
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(root))
            .find(|dir| names.contains_key(*dir))
            .unwrap_or(root)
            .to_path_buf();
        let package = match builds.get(&build_dir) {
            Some(&package) => package,
            None => {
                let name = names[&build_dir].clone();
                let package = layout.tree.child_with_lang(
                    layout.tree.root(),
                    NodeKind::Package,
                    &name,
                    Some(language),
                );
                layout.package_names.entry(name).or_insert(package);
                builds.insert(build_dir.clone(), package);
                package
            }
        };
        // Read lossily, as lowering reads it, so a file that is not UTF-8
        // keeps its package.
        let bytes = fs::read(path).unwrap_or_default();
        let source = String::from_utf8_lossy(&bytes);
        let mut module = package;
        for segment in declared_package(&source) {
            module = layout.tree.child(module, NodeKind::Module, &segment);
        }
        let relative = relative_path(root, path);
        let inside_build = relative_path(&build_dir, path);
        let directories: Vec<&str> = inside_build.split('/').collect();
        let directories = &directories[..directories.len().saturating_sub(1)];
        let source_set = source_set(directories);
        let benchmark = source_set == Some(BENCHMARKS);
        if benchmark {
            layout.benchmarks.insert(relative.clone());
        }
        layout.file_to_module.insert(relative.clone(), module);
        layout.files.push(DiscoveredFile {
            abs_path: path.to_path_buf(),
            rel_path: relative,
            module_id: module,
            package_id: package,
            language,
            is_test: benchmark || is_test(directories, source_set),
        });
    }
    Ok(())
}

/// A walk of the workspace's files, in order, that skips each build's output.
fn walker(root: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root);
    walk.standard_filters(true);
    walk.git_global(false);
    walk.git_exclude(false);
    walk.follow_links(false);
    walk.sort_by_file_path(|a, b| a.cmp(b));
    walk.filter_entry(|entry| {
        let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
        let output = entry
            .file_name()
            .to_str()
            .is_some_and(|name| OUTPUT_DIRECTORIES.contains(&name));
        // Only a build's own output: `com/example/build` is a package.
        !(is_dir
            && output
            && entry
                .path()
                .parent()
                .is_some_and(|parent| is_build(parent) || is_build_root(parent)))
    });
    walk
}

/// The package name of `root` and of each build under it: the build's name, or
/// its path from `root` when another build or a package of another language has
/// that name.
fn build_names(root: &Path, layout: &WorkspaceLayout) -> HashMap<PathBuf, String> {
    let mut directories = vec![root.to_path_buf()];
    for entry in walker(root).build().flatten() {
        if entry.file_type().is_some_and(|kind| kind.is_dir())
            && entry.path() != root
            && is_build(entry.path())
        {
            directories.push(entry.into_path());
        }
    }
    let named: Vec<(PathBuf, String)> = directories
        .into_iter()
        .map(|directory| {
            let name = build_name(root, &directory);
            (directory, name)
        })
        .collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (_, name) in &named {
        *counts.entry(name.as_str()).or_default() += 1;
    }
    let other_language = |name: &str| {
        layout.package_names.get(name).is_some_and(|&package| {
            !matches!(
                layout.tree.node(package).language,
                Some(Language::Java | Language::Kotlin)
            )
        })
    };
    named
        .iter()
        .map(|(directory, name)| {
            let taken = counts[name.as_str()] > 1 || other_language(name);
            let mut resolved = if taken && directory != root {
                relative_path(root, directory)
            } else {
                name.clone()
            };
            if other_language(&resolved) {
                let base = format!("{resolved}-jvm");
                resolved = base.clone();
                let mut suffix = 2;
                while other_language(&resolved) {
                    resolved = format!("{base}-{suffix}");
                    suffix += 1;
                }
            }
            (directory.clone(), resolved)
        })
        .collect()
}

/// What a build is called: Maven's `artifactId`, Gradle's
/// `rootProject.name` for the root, or its directory's name.
fn build_name(root: &Path, build_dir: &Path) -> String {
    let artifact = fs::read_to_string(build_dir.join("pom.xml"))
        .ok()
        .and_then(|pom| artifact_id(&pom));
    let project = || {
        (build_dir == root)
            .then(|| {
                ["settings.gradle.kts", "settings.gradle"]
                    .iter()
                    .find_map(|file| fs::read_to_string(root.join(file)).ok())
                    .and_then(|settings| root_project_name(&settings))
            })
            .flatten()
    };
    let directory = || {
        build_dir
            .canonicalize()
            .unwrap_or_else(|_| build_dir.to_path_buf())
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    };
    artifact
        .or_else(project)
        .or_else(directory)
        .unwrap_or_else(|| BUILD_FILES[0].to_owned())
}

/// The project's own `<artifactId>`, not its parent's.
fn artifact_id(pom: &str) -> Option<String> {
    let own = match (pom.find("<parent>"), pom.find("</parent>")) {
        (Some(start), Some(end)) if start < end => {
            format!("{}{}", &pom[..start], &pom[end + "</parent>".len()..])
        }
        _ => pom.to_owned(),
    };
    let start = own.find("<artifactId>")? + "<artifactId>".len();
    let length = own[start..].find("</artifactId>")?;
    let name = own[start..start + length].trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// `rootProject.name = "shop"` in a settings file.
fn root_project_name(settings: &str) -> Option<String> {
    without_byte_order_mark(settings).lines().find_map(|line| {
        let rest = line.trim().strip_prefix("rootProject.name")?;
        let value = rest.trim_start().strip_prefix('=')?.trim();
        let value = value.trim_end_matches(';').trim();
        let name = value.trim_matches(|c| c == '"' || c == '\'');
        (!name.is_empty() && name.len() < value.len()).then(|| name.to_owned())
    })
}

/// The segments of the `package` a Java or Kotlin file declares, before
/// any import or declaration; none when it declares none.
pub(super) fn declared_package(source: &str) -> Vec<String> {
    let source = without_byte_order_mark(source);
    let bytes = source.as_bytes();
    let mut pos = 0;
    loop {
        pos = skip_trivia(bytes, pos);
        if bytes.get(pos) == Some(&b'@') {
            pos = skip_annotation(bytes, pos);
            continue;
        }
        break;
    }
    let rest = &source[pos..];
    let Some(after) = rest.strip_prefix("package") else {
        return Vec::new();
    };
    if !after.starts_with(char::is_whitespace) && !after.starts_with("/*") {
        return Vec::new();
    }
    // Strip inline comments up to the line break or `;` that ends the declaration.
    let mut cleaned = String::new();
    let mut tail = after;
    while !tail.is_empty() {
        if let Some(after_block) = tail.strip_prefix("/*") {
            match after_block.find("*/") {
                Some(end) => {
                    tail = &after_block[end + 2..];
                    cleaned.push(' ');
                }
                None => break,
            }
        } else if tail.starts_with("//") || tail.starts_with(';') || tail.starts_with('\n') {
            break;
        } else {
            let ch = tail.chars().next().unwrap();
            cleaned.push(ch);
            tail = &tail[ch.len_utf8()..];
        }
    }
    cleaned
        .trim()
        .split('.')
        .map(|segment| segment.trim().trim_matches('`').to_owned())
        .filter(|segment| !segment.is_empty())
        .collect()
}

/// `text` past the byte-order mark an editor may start a UTF-8 file with:
/// U+FEFF is not whitespace, so it would hide what follows it.
fn without_byte_order_mark(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Advance past whitespace, `//` line comments, and `/* ... */` block comments.
fn skip_trivia(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        if bytes[pos].is_ascii_whitespace() {
            pos += 1;
        } else if bytes[pos..].starts_with(b"//") {
            pos += 2;
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
        } else if bytes[pos..].starts_with(b"/*") {
            pos += 2;
            while pos + 1 < bytes.len() && !(bytes[pos] == b'*' && bytes[pos + 1] == b'/') {
                pos += 1;
            }
            pos = (pos + 2).min(bytes.len());
        } else {
            break;
        }
    }
    pos
}

/// Advance past a leading `@...` annotation (including `@file:Suppress(...)`
/// or `@file:[...]` spanning multiple lines).
fn skip_annotation(bytes: &[u8], mut pos: usize) -> usize {
    // Consume `@` and the annotation's target/name (`@file:JvmName`, `@pkg.Ann`).
    pos += 1;
    while pos < bytes.len()
        && (bytes[pos].is_ascii_alphanumeric()
            || matches!(bytes[pos], b'_' | b'$' | b'.' | b':' | b'`'))
    {
        pos += 1;
    }
    pos = skip_trivia(bytes, pos);
    if !matches!(bytes.get(pos), Some(b'(' | b'[')) {
        return pos;
    }
    let mut depth: usize = 0;
    while pos < bytes.len() {
        pos = skip_trivia(bytes, pos);
        if pos >= bytes.len() {
            break;
        }
        if bytes[pos..].starts_with(b"\"\"\"") {
            pos += 3;
            while pos + 2 < bytes.len() && !bytes[pos..].starts_with(b"\"\"\"") {
                pos += 1;
            }
            pos = (pos + 3).min(bytes.len());
            continue;
        }
        match bytes[pos] {
            b'"' | b'\'' => {
                let quote = bytes[pos];
                pos += 1;
                while pos < bytes.len() {
                    if bytes[pos] == b'\\' {
                        pos = (pos + 2).min(bytes.len());
                    } else if bytes[pos] == quote {
                        pos += 1;
                        break;
                    } else {
                        pos += 1;
                    }
                }
            }
            b'(' | b'[' => {
                depth += 1;
                pos += 1;
            }
            b')' | b']' => {
                depth = depth.saturating_sub(1);
                pos += 1;
                if depth == 0 {
                    break;
                }
            }
            _ => pos += 1,
        }
    }
    pos
}

/// The source set a build's `src/<set>/...` file is in.
fn source_set<'a>(directories: &[&'a str]) -> Option<&'a str> {
    let at = directories
        .iter()
        .position(|directory| *directory == "src")?;
    directories.get(at + 1).copied()
}

/// Whether a file is test code: in a source set of tests (`test`,
/// `androidTest`, `integrationTest`, `testFixtures`) or, outside the
/// `src/<set>` layout, in a `test` or `tests` directory.
fn is_test(directories: &[&str], source_set: Option<&str>) -> bool {
    match source_set {
        Some(set) => set.starts_with("test") || set.ends_with("Test") || set.ends_with("Tests"),
        None => directories
            .iter()
            .any(|directory| matches!(*directory, "test" | "tests")),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use crate::treesitter::lang::TempWorkspace;

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn discover_all(root: &Path) -> WorkspaceLayout {
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        discover(root, &mut layout, Language::Java, ".java").unwrap();
        discover(root, &mut layout, Language::Kotlin, ".kt").unwrap();
        layout
    }

    fn display(layout: &WorkspaceLayout, path: &str) -> String {
        layout.tree.display(layout.file_to_module[path])
    }

    fn file<'a>(layout: &'a WorkspaceLayout, path: &str) -> &'a DiscoveredFile {
        layout
            .files
            .iter()
            .find(|file| file.rel_path == path)
            .unwrap_or_else(|| panic!("no file `{path}`"))
    }

    #[test]
    fn a_package_is_what_files_declare_under_their_build() {
        let temp = TempWorkspace::new("jvm-disc");
        let root = temp.path();
        write(
            root,
            "settings.gradle.kts",
            "rootProject.name = \"shop\"\ninclude(\"core\")\n",
        );
        write(root, "build.gradle.kts", "");
        write(
            root,
            "src/main/java/com/example/queue/Queue.java",
            "/* licence\n package nope; */\n// package nope;\npackage com.example.queue;\n\nclass Queue {}\n",
        );
        write(
            root,
            "src/main/kotlin/com/example/queue/Ring.kt",
            "@file:JvmName(\"Rings\")\n\npackage com.example.queue\n\nclass Ring\n",
        );
        write(
            root,
            "src/test/java/com/example/queue/QueueTest.java",
            "package com.example.queue;\n",
        );
        write(root, "src/main/java/Loose.java", "class Loose {}\n");
        write(
            root,
            "src/jmh/java/com/example/bench/Bench.java",
            "package com.example.bench;\n",
        );
        write(
            root,
            "core/pom.xml",
            "<project><parent><artifactId>parent</artifactId></parent><artifactId>core-lib</artifactId></project>",
        );
        write(
            root,
            "core/src/main/java/com/example/build/Tool.java",
            "package com.example.build;\n",
        );
        write(root, "core/target/Generated.java", "package gen;\n");
        write(root, "build/Generated.java", "package gen;\n");

        let layout = discover_all(root);
        let mut paths: Vec<&str> = layout.files.iter().map(|f| f.rel_path.as_str()).collect();
        paths.sort_unstable();
        assert_eq!(
            paths,
            [
                "core/src/main/java/com/example/build/Tool.java",
                "src/jmh/java/com/example/bench/Bench.java",
                "src/main/java/Loose.java",
                "src/main/java/com/example/queue/Queue.java",
                "src/main/kotlin/com/example/queue/Ring.kt",
                "src/test/java/com/example/queue/QueueTest.java",
            ],
            "a build's output is no source, but a package named `build` is"
        );
        assert_eq!(
            display(&layout, "src/main/java/com/example/queue/Queue.java"),
            "shop.com.example.queue"
        );
        assert_eq!(
            layout.file_to_module["src/main/java/com/example/queue/Queue.java"],
            layout.file_to_module["src/main/kotlin/com/example/queue/Ring.kt"],
            "Java and Kotlin of one package share its module"
        );
        assert_eq!(
            layout.file_to_module["src/main/java/com/example/queue/Queue.java"],
            layout.file_to_module["src/test/java/com/example/queue/QueueTest.java"],
            "a test is in the package it declares"
        );
        assert_eq!(display(&layout, "src/main/java/Loose.java"), "shop");
        assert_eq!(
            display(&layout, "core/src/main/java/com/example/build/Tool.java"),
            "core-lib.com.example.build"
        );
        assert!(file(&layout, "src/test/java/com/example/queue/QueueTest.java").is_test);
        assert!(!file(&layout, "src/main/java/com/example/queue/Queue.java").is_test);
        assert!(file(&layout, "src/jmh/java/com/example/bench/Bench.java").is_test);
        assert!(
            layout
                .benchmarks
                .contains("src/jmh/java/com/example/bench/Bench.java")
        );
        let shop = layout.package_names["shop"];
        assert_eq!(layout.tree.node(shop).kind, NodeKind::Package);
        assert_eq!(layout.tree.node(shop).language, Some(Language::Java));
        assert_eq!(
            file(&layout, "src/main/kotlin/com/example/queue/Ring.kt").language,
            Language::Kotlin
        );
    }

    #[test]
    fn builds_of_one_name_are_told_apart_by_their_paths() {
        let temp = TempWorkspace::new("jvm-names");
        let root = temp.path();
        write(
            root,
            "pom.xml",
            "<project><artifactId>all</artifactId><modules/></project>",
        );
        for build in ["a1", "a2"] {
            write(
                root,
                &format!("{build}/pom.xml"),
                "<project><artifactId>api</artifactId></project>",
            );
            write(
                root,
                &format!("{build}/src/main/java/q/One.java"),
                "package q;\n",
            );
        }
        let layout = discover_all(root);
        assert_eq!(display(&layout, "a1/src/main/java/q/One.java"), "a1.q");
        assert_eq!(display(&layout, "a2/src/main/java/q/One.java"), "a2.q");
    }

    #[test]
    fn a_file_that_is_not_utf8_keeps_its_package() {
        let temp = TempWorkspace::new("jvm-latin1");
        let root = temp.path();
        write(
            root,
            "pom.xml",
            "<project><artifactId>app</artifactId></project>",
        );
        let path = root.join("src/main/java/q/Caf.java");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"// caf\xe9\npackage q;\n").unwrap();
        let layout = discover_all(root);
        assert_eq!(display(&layout, "src/main/java/q/Caf.java"), "app.q");
    }

    #[test]
    fn a_build_file_among_the_sources_is_no_build() {
        let temp = TempWorkspace::new("jvm-resources");
        let root = temp.path();
        write(
            root,
            "pom.xml",
            "<project><artifactId>app</artifactId></project>",
        );
        write(
            root,
            "src/test/resources/sample/pom.xml",
            "<project><artifactId>sample</artifactId></project>",
        );
        write(
            root,
            "src/test/resources/sample/src/main/java/s/Sample.java",
            "package s;\n",
        );
        let layout = discover_all(root);
        assert_eq!(
            display(
                &layout,
                "src/test/resources/sample/src/main/java/s/Sample.java"
            ),
            "app.s"
        );
    }

    #[test]
    fn test_source_sets_and_directories_are_test_code() {
        for (directories, test) in [
            (&["src", "test", "java"][..], true),
            (&["src", "androidTest", "kotlin"][..], true),
            (&["src", "integrationTests", "java"][..], true),
            (&["src", "testFixtures", "java"][..], true),
            (&["src", "main", "java", "test"][..], false),
            (&["tests", "unit"][..], true),
            (&["lib"][..], false),
        ] {
            assert_eq!(
                is_test(directories, source_set(directories)),
                test,
                "{directories:?}"
            );
        }
    }

    #[test]
    fn a_package_is_read_past_comments_and_annotations() {
        assert_eq!(declared_package("package a.b.c;\n"), ["a", "b", "c"]);
        assert_eq!(declared_package("package a.`when`\n"), ["a", "when"]);
        assert_eq!(declared_package("/** doc */ package a; // x\n"), ["a"]);
        assert_eq!(declared_package("package q; class One {}\n"), ["q"]);
        assert_eq!(
            declared_package(
                "@file:Suppress(\n  \"UNUSED\",\n  \"DEPRECATION\"\n)\npackage com.example\n"
            ),
            ["com", "example"]
        );
        assert_eq!(
            declared_package(
                "@file:[\n  JvmName(\"Queues\")\n  Suppress(\"a)b\")\n]\npackage com.example\n"
            ),
            ["com", "example"]
        );
        assert_eq!(
            declared_package("@Deprecated(since = \"1.0\") package com.example;\n"),
            ["com", "example"]
        );
        assert_eq!(declared_package("\u{feff}package p.a;\n"), ["p", "a"]);
        assert_eq!(
            declared_package("\u{feff}@file:JvmName(\"A\")\npackage p.a\n"),
            ["p", "a"]
        );
        assert!(declared_package("import a.b;\npackage c;\n").is_empty());
        assert!(declared_package("class packaged {}\n").is_empty());
    }

    #[test]
    fn a_root_build_collision_with_another_language_and_gradle_root_output_are_handled() {
        let temp = TempWorkspace::new("jvm-root-collision");
        let root = temp.path();
        write(
            root,
            "settings.gradle.kts",
            "rootProject.name = \"app\"\ninclude(\"core\")\n",
        );
        write(root, "build/Generated.java", "package gen;\n");
        write(
            root,
            "src/main/java/com/example/Main.java",
            "package com.example;\n",
        );
        write(
            root,
            "src/main/kotlin/com/example/Helper.kt",
            "package com.example\n",
        );
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        let rust_pkg = layout.tree.child_with_lang(
            layout.tree.root(),
            NodeKind::Package,
            "app",
            Some(Language::Rust),
        );
        layout.package_names.insert("app".to_owned(), rust_pkg);
        discover(root, &mut layout, Language::Java, ".java").unwrap();
        discover(root, &mut layout, Language::Kotlin, ".kt").unwrap();
        let paths: Vec<&str> = layout.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert!(
            !paths.contains(&"build/Generated.java"),
            "root `build/` under `settings.gradle.kts` is skipped: {paths:?}"
        );
        assert_eq!(
            display(&layout, "src/main/java/com/example/Main.java"),
            "app-jvm.com.example"
        );
        assert_eq!(
            layout.file_to_module["src/main/java/com/example/Main.java"],
            layout.file_to_module["src/main/kotlin/com/example/Helper.kt"],
            "Java and Kotlin still share the disambiguated JVM package"
        );
        let jvm_pkg = layout.package_names["app-jvm"];
        assert_ne!(jvm_pkg, rust_pkg);
        assert_eq!(layout.tree.node(jvm_pkg).language, Some(Language::Java));
    }

    #[test]
    fn a_build_is_named_by_its_manifest() {
        assert_eq!(
            artifact_id(
                "<project>\n<parent>\n<artifactId>p</artifactId>\n</parent>\n<artifactId> app </artifactId>"
            ),
            Some("app".to_owned())
        );
        assert_eq!(
            root_project_name("rootProject.name = 'shop'\n"),
            Some("shop".to_owned())
        );
        assert_eq!(
            root_project_name("\u{feff}rootProject.name = \"shop\"\n"),
            Some("shop".to_owned())
        );
        assert_eq!(root_project_name("rootProject.name = name\n"), None);
    }
}
