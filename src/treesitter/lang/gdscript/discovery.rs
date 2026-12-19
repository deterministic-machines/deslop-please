//! Godot project discovery: the scripts under `project.godot`, the packages
//! and modules their directories make, which of them are tests, and the
//! names `class_name` and the autoloads make global.
//!
//! What Godot itself never reads is left out: a directory with a `.gdignore`,
//! the editor's `.godot` and `.import` caches, and `addons`, which holds
//! plugins written elsewhere.

use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

use crate::Error;
use crate::tree::NodeKind;
use crate::treesitter::lang::{
    DiscoveredFile, Language, WorkspaceLayout, read_source, read_text, relative_path,
};

use super::Project;

/// Directories never descended into, whatever `.gitignore` says.
const SKIP_DIRECTORIES: &[&str] = &[".godot", ".import", ".git", "addons", "node_modules"];

/// Every script of the project at `root`, put in `layout`, and what the
/// project says of each.
pub(super) fn discover(root: &Path, layout: &mut WorkspaceLayout) -> Result<Project, Error> {
    let autoloads = read_text(&root.join("project.godot"))
        .map(|text| autoloads(&text))
        .unwrap_or_default();
    let mut project = Project::default();
    for path in scripts(root)? {
        let relative = relative_path(root, &path);
        if relative.is_empty() {
            continue;
        }
        let text = read_source(&path);
        let class_name = class_name(&text);
        let autoload = autoloads
            .iter()
            .find(|(_, script)| *script == relative)
            .map(|(name, _)| name.clone());
        let stem = relative
            .rsplit('/')
            .next()
            .and_then(|name| name.strip_suffix(".gd"))
            .unwrap_or("");
        let type_name = class_name
            .clone()
            .or_else(|| autoload.clone())
            .unwrap_or_else(|| pascal_case(stem));
        for global in class_name.into_iter().chain(autoload) {
            project.globals.entry(global).or_insert(relative.clone());
        }
        // An autoload whose script has a `class_name` is a global of both names.
        for (name, script) in &autoloads {
            if *script == relative {
                project
                    .globals
                    .entry(name.clone())
                    .or_insert(relative.clone());
            }
        }
        project.types.insert(relative.clone(), type_name);
        add_file(&path, &relative, layout);
    }
    Ok(project)
}

/// The `.gd` files under `root` that Godot reads, in path order.
fn scripts(root: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut walk = WalkBuilder::new(root);
    walk.standard_filters(true);
    walk.follow_links(false);
    walk.sort_by_file_path(|a, b| a.cmp(b));
    walk.filter_entry(|entry| {
        if !entry.file_type().is_some_and(|kind| kind.is_dir()) {
            return true;
        }
        let path = entry.path();
        let skipped = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| SKIP_DIRECTORIES.contains(&name));
        !skipped && !path.join(".gdignore").exists()
    });
    let mut files = Vec::new();
    for entry in walk.build() {
        let entry =
            entry.map_err(|e| Error::new(format!("cannot walk `{}`: {e}", root.display())))?;
        if entry.file_type().is_some_and(|kind| kind.is_file())
            && entry.file_name().to_string_lossy().ends_with(".gd")
        {
            files.push(entry.path().to_path_buf());
        }
    }
    Ok(files)
}

/// Register one script: its package, the module nodes on the way down, and
/// its `DiscoveredFile`.
fn add_file(path: &Path, relative: &str, layout: &mut WorkspaceLayout) {
    let components: Vec<&str> = relative.split('/').filter(|c| !c.is_empty()).collect();
    let Some((file_name, directories)) = components.split_last() else {
        return;
    };
    let stem = file_name.strip_suffix(".gd").unwrap_or(file_name);
    let is_test = directories
        .iter()
        .any(|directory| is_test_directory(directory))
        || stem.starts_with("test_")
        || stem.ends_with("_test");
    // A script at the project's root is a package of its own, as a Python
    // module at an import root is.
    let package_name = directories.first().copied().unwrap_or(stem);
    let package = layout.tree.child_with_lang(
        layout.tree.root(),
        NodeKind::Package,
        package_name,
        Some(Language::GDScript),
    );
    layout
        .package_names
        .entry(package_name.to_owned())
        .or_insert(package);
    if directories
        .first()
        .is_some_and(|first| is_test_directory(first))
    {
        layout.tree.node_mut(package).test = true;
    }
    let module = if directories.is_empty() {
        package
    } else {
        let mut parent = package;
        for directory in &directories[1..] {
            parent = layout.tree.child(parent, NodeKind::Module, directory);
            if is_test_directory(directory) {
                layout.tree.node_mut(parent).test = true;
            }
        }
        layout.tree.child(parent, NodeKind::Module, stem)
    };
    if is_test {
        layout.tree.node_mut(module).test = true;
    }
    layout.files.push(DiscoveredFile {
        abs_path: path.to_path_buf(),
        rel_path: relative.to_owned(),
        module_id: module,
        package_id: package,
        language: Language::GDScript,
        is_test,
    });
    layout.file_to_module.insert(relative.to_owned(), module);
}

/// The directories GUT, gdUnit and hand-rolled suites keep tests in.
fn is_test_directory(name: &str) -> bool {
    matches!(name, "test" | "tests" | "autotest")
}

/// The autoloads `project.godot` declares that are scripts: each name, and
/// the path of its script relative to the project.
fn autoloads(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == "[autoload]";
            continue;
        }
        if !inside {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        let value = value.strip_prefix('*').unwrap_or(value);
        if let Some(script) = value.strip_prefix("res://")
            && script.ends_with(".gd")
        {
            found.push((name.trim().to_owned(), script.to_owned()));
        }
    }
    found
}

/// The name a script's `class_name` gives it.
fn class_name(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.strip_prefix("@tool").unwrap_or(line).trim_start();
        let rest = line.strip_prefix("class_name")?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let name: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        (!name.is_empty()).then_some(name)
    })
}

/// `game_hud` as `GameHud`: what a script with no global name is called.
pub(super) fn pascal_case(stem: &str) -> String {
    stem.split(['_', '-', ' ', '.'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect::<String>()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{autoloads, class_name, pascal_case};

    #[test]
    fn autoloads_are_the_scripts_project_godot_names() {
        let text = "[application]\nconfig/name=\"x\"\n\n[autoload]\n\n\
                    Game=\"*res://scripts/core/game.gd\"\n\
                    Menu=\"*res://scenes/menu.tscn\"\n\
                    Log=\"res://scripts/log.gd\"\n\n[display]\nA=\"res://a.gd\"\n";
        assert_eq!(
            autoloads(text),
            [
                ("Game".to_owned(), "scripts/core/game.gd".to_owned()),
                ("Log".to_owned(), "scripts/log.gd".to_owned()),
            ]
        );
    }

    #[test]
    fn a_class_name_is_read_where_godot_reads_it() {
        assert_eq!(
            class_name("extends Node\nclass_name Queue\n").as_deref(),
            Some("Queue")
        );
        assert_eq!(
            class_name("@tool class_name Gear extends Node\n").as_deref(),
            Some("Gear")
        );
        assert_eq!(class_name("var class_names = 1\n"), None);
        assert_eq!(pascal_case("game_hud"), "GameHud");
    }
}
