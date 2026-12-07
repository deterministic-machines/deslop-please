//! Swift workspace discovery: targets declared in `Package.swift`, or a
//! directory-tree fallback for Xcode `.xcodeproj` / `.xcworkspace` projects.
//!
//! Each Swift target is a `Package` node, with one nested `Module` per
//! subdirectory inside its source root. All `.swift` files directly in a
//! directory share that directory's node.

use std::fs;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use tree_sitter::Node;

use super::is_source_file;
use crate::Error;
use crate::tree::NodeKind;
use crate::treesitter::lang::{DiscoveredFile, Language, WorkspaceLayout};

/// Directories never descended into, whatever `.gitignore` says.
const SKIP_DIRECTORIES: &[&str] = &[
    ".build",
    ".git",
    ".swiftpm",
    "Pods",
    "Carthage",
    "DerivedData",
    "node_modules",
    "vendor",
    "fastlane",
];

/// Directory bundle extensions skipped when walking Swift workspaces.
const SKIP_EXTENSIONS: &[&str] = &[
    ".xcodeproj",
    ".xcworkspace",
    ".xcassets",
    ".bundle",
    ".framework",
    ".xcframework",
    ".playground",
    ".lproj",
];

/// A discovered Swift target and its root directory.
struct SwiftTarget {
    name: String,
    dir: PathBuf,
    is_test: bool,
    excludes: Vec<PathBuf>,
    sources: Vec<PathBuf>,
}

/// Whether `root` holds a SwiftPM package or an Xcode project/workspace.
pub(super) fn detect(root: &Path) -> bool {
    root.join("Package.swift").is_file() || find_xcode_bundle(root).is_some()
}

/// Discover every Swift target and `.swift` file under `root`, filling `layout`.
pub(super) fn discover(root: &Path, layout: &mut WorkspaceLayout) -> Result<(), Error> {
    let manifest = root.join("Package.swift");
    let targets = if manifest.is_file() {
        spm_targets(root, &manifest)?
    } else if let Some(name) = find_xcode_bundle(root) {
        vec![SwiftTarget {
            name,
            dir: root.to_path_buf(),
            is_test: false,
            excludes: Vec::new(),
            sources: Vec::new(),
        }]
    } else {
        Vec::new()
    };

    for target in targets {
        add_target(root, &target, layout)?;
    }
    Ok(())
}

/// The stem of a `.xcworkspace` (preferred) or `.xcodeproj` bundle in `root`.
fn find_xcode_bundle(root: &Path) -> Option<String> {
    let entries = fs::read_dir(root).ok()?;
    let mut project = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if let Some(stem) = name.strip_suffix(".xcworkspace")
            && !stem.is_empty()
        {
            return Some(stem.to_owned());
        }
        if project.is_none()
            && let Some(stem) = name.strip_suffix(".xcodeproj")
            && !stem.is_empty()
        {
            project = Some(stem.to_owned());
        }
    }
    project
}

/// Targets declared in `Package.swift`, falling back to SPM's default
/// `Sources/` and `Tests/` conventions if none are statically parsed.
fn spm_targets(root: &Path, manifest: &Path) -> Result<Vec<SwiftTarget>, Error> {
    let text = fs::read_to_string(manifest)
        .map_err(|e| Error::new(format!("cannot read `{}`: {e}", manifest.display())))?;
    let parsed = parse_package_manifest(&text);
    if !parsed.targets.is_empty() {
        let non_test_count = parsed.targets.iter().filter(|t| !t.is_test).count();
        let test_count = parsed.targets.iter().filter(|t| t.is_test).count();
        let mut resolved = Vec::new();
        for raw in parsed.targets {
            let dir = resolve_target_dir(
                root,
                &raw,
                if raw.is_test {
                    test_count
                } else {
                    non_test_count
                },
            );
            if !dir.is_dir() {
                continue;
            }
            let excludes = raw.excludes.into_iter().map(|p| dir.join(p)).collect();
            let sources = raw.sources.into_iter().map(|p| dir.join(p)).collect();
            resolved.push(SwiftTarget {
                name: raw.name,
                dir,
                is_test: raw.is_test,
                excludes,
                sources,
            });
        }
        if !resolved.is_empty() {
            return Ok(resolved);
        }
    }
    Ok(default_spm_targets(root, parsed.package_name.as_deref()))
}

fn resolve_target_dir(root: &Path, raw: &RawTarget, same_kind_count: usize) -> PathBuf {
    if let Some(path) = &raw.path {
        return root.join(path);
    }
    let base = if raw.is_test { "Tests" } else { "Sources" };
    let named = root.join(base).join(&raw.name);
    if named.is_dir() {
        return named;
    }
    let flat = root.join(base);
    if same_kind_count == 1 && flat.is_dir() {
        return flat;
    }
    named
}

/// Default SPM layout when `Package.swift` computes targets programmatically.
fn default_spm_targets(root: &Path, package_name: Option<&str>) -> Vec<SwiftTarget> {
    let mut targets = Vec::new();
    let fallback_name = package_name
        .map(str::to_owned)
        .or_else(|| root.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .unwrap_or_else(|| "Package".to_owned());

    for (folder, is_test) in [("Sources", false), ("Tests", true)] {
        let base = root.join(folder);
        if !base.is_dir() {
            continue;
        }
        let mut subdirs = Vec::new();
        let mut has_direct_swift = false;
        if let Ok(entries) = fs::read_dir(&base) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if path.is_dir() && !should_skip_dir(&name) {
                    subdirs.push((name, path));
                } else if path.is_file() && is_source_file(&name) {
                    has_direct_swift = true;
                }
            }
        }
        subdirs.sort_by(|a, b| a.0.cmp(&b.0));
        if has_direct_swift || subdirs.is_empty() {
            let name = if is_test {
                format!("{fallback_name}Tests")
            } else {
                fallback_name.clone()
            };
            targets.push(SwiftTarget {
                name,
                dir: base,
                is_test,
                excludes: Vec::new(),
                sources: Vec::new(),
            });
        } else {
            for (name, dir) in subdirs {
                targets.push(SwiftTarget {
                    name,
                    dir,
                    is_test,
                    excludes: Vec::new(),
                    sources: Vec::new(),
                });
            }
        }
    }
    targets
}

struct ParsedManifest {
    package_name: Option<String>,
    targets: Vec<RawTarget>,
}

struct RawTarget {
    name: String,
    path: Option<String>,
    is_test: bool,
    excludes: Vec<String>,
    sources: Vec<String>,
}

/// Statically parse `Package.swift` with `tree-sitter-swift` to extract the
/// package name and declared targets.
fn parse_package_manifest(source: &str) -> ParsedManifest {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_swift::LANGUAGE.into())
        .expect("tree-sitter-swift is a linked language");
    let Some(tree) = parser.parse(source, None) else {
        return ParsedManifest {
            package_name: None,
            targets: Vec::new(),
        };
    };
    let mut parsed = ParsedManifest {
        package_name: None,
        targets: Vec::new(),
    };
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "call_expression" {
            inspect_manifest_call(node, source, &mut parsed);
        }
        let mut cursor = node.walk();
        let mut children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        children.reverse();
        stack.extend(children);
    }
    parsed
}

fn inspect_manifest_call(node: Node<'_>, source: &str, parsed: &mut ParsedManifest) {
    let Some(callee) = manifest_callee_name(node, source) else {
        return;
    };
    if callee == "Package" && parsed.package_name.is_none() {
        parsed.package_name = find_string_arg(node, source, "name");
        return;
    }
    let is_test = match callee {
        "target" | "executableTarget" | "macro" => false,
        "testTarget" => true,
        _ => return,
    };
    let Some(name) = find_string_arg(node, source, "name") else {
        return;
    };
    let path = find_string_arg(node, source, "path");
    let excludes = find_string_array_arg(node, source, "exclude");
    let sources = find_string_array_arg(node, source, "sources");
    parsed.targets.push(RawTarget {
        name,
        path,
        is_test,
        excludes,
        sources,
    });
}

fn manifest_callee_name<'s>(call: Node<'_>, source: &'s str) -> Option<&'s str> {
    let mut cursor = call.walk();
    let callee = call.named_children(&mut cursor).next()?;
    match callee.kind() {
        "simple_identifier" => source.get(callee.byte_range()),
        "prefix_expression" => {
            let target = callee.child_by_field_name("target")?;
            source.get(target.byte_range())
        }
        "navigation_expression" => {
            let suffix = callee.child_by_field_name("suffix")?;
            let id = suffix.child_by_field_name("suffix")?;
            source.get(id.byte_range())
        }
        _ => None,
    }
}

fn manifest_arguments<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = call.walk();
    for child in call.named_children(&mut cursor) {
        if child.kind() == "call_suffix" {
            let mut sc = child.walk();
            for inner in child.named_children(&mut sc) {
                if inner.kind() == "value_arguments" {
                    let mut ac = inner.walk();
                    return inner
                        .named_children(&mut ac)
                        .filter(|arg| arg.kind() == "value_argument")
                        .collect();
                }
            }
        }
    }
    Vec::new()
}

fn arg_label<'s>(arg: Node<'_>, source: &'s str) -> Option<&'s str> {
    let name = arg.child_by_field_name("name")?;
    source.get(name.byte_range())
}

fn find_string_arg(call: Node<'_>, source: &str, label: &str) -> Option<String> {
    for arg in manifest_arguments(call) {
        if arg_label(arg, source) == Some(label)
            && let Some(value) = arg.child_by_field_name("value")
        {
            return string_literal(value, source);
        }
    }
    None
}

fn find_string_array_arg(call: Node<'_>, source: &str, label: &str) -> Vec<String> {
    let mut items = Vec::new();
    for arg in manifest_arguments(call) {
        if arg_label(arg, source) == Some(label)
            && let Some(value) = arg.child_by_field_name("value")
            && value.kind() == "array_literal"
        {
            let mut cursor = value.walk();
            for element in value.named_children(&mut cursor) {
                if let Some(text) = string_literal(element, source) {
                    items.push(text);
                }
            }
        }
    }
    items
}

fn string_literal(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() != "line_string_literal" {
        return None;
    }
    let text = source.get(node.byte_range())?;
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.to_owned())
}

fn add_target(
    workspace_root: &Path,
    target: &SwiftTarget,
    layout: &mut WorkspaceLayout,
) -> Result<(), Error> {
    let files = collect_target_files(target);
    if files.is_empty() {
        return Ok(());
    }
    let root = layout.tree.root();
    let package =
        layout
            .tree
            .child_with_lang(root, NodeKind::Package, &target.name, Some(Language::Swift));
    if target.is_test {
        layout.tree.node_mut(package).test = true;
    }
    layout.package_names.insert(target.name.clone(), package);

    for abs_path in files {
        let rel_to_target = abs_path.strip_prefix(&target.dir).unwrap_or(&abs_path);
        let rel_path = abs_path
            .strip_prefix(workspace_root)
            .unwrap_or(&abs_path)
            .to_string_lossy()
            .replace('\\', "/");

        let mut module = package;
        let mut dir_is_test = target.is_test;
        if let Some(parent) = rel_to_target.parent() {
            for component in parent.components() {
                if let std::path::Component::Normal(segment) = component
                    && let Some(name) = segment.to_str()
                {
                    if is_test_directory_name(name) {
                        dir_is_test = true;
                    }
                    module = layout.tree.child_with_lang(
                        module,
                        NodeKind::Module,
                        name,
                        Some(Language::Swift),
                    );
                    if dir_is_test {
                        layout.tree.node_mut(module).test = true;
                    }
                }
            }
        }

        let file_name = abs_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let is_test = dir_is_test || is_test_file_name(file_name);

        layout.file_to_module.insert(rel_path.clone(), module);
        layout.files.push(DiscoveredFile {
            abs_path,
            rel_path,
            module_id: module,
            package_id: package,
            language: Language::Swift,
            is_test,
        });
    }
    Ok(())
}

fn collect_target_files(target: &SwiftTarget) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut builder = WalkBuilder::new(&target.dir);
    builder
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(false);
    let excludes = target.excludes.clone();
    builder.filter_entry(move |entry| {
        if entry.depth() == 0 {
            return true;
        }
        let path = entry.path();
        if excludes.iter().any(|excluded| path.starts_with(excluded)) {
            return false;
        }
        if entry.file_type().is_some_and(|ft| ft.is_dir()) {
            let name = entry.file_name().to_str().unwrap_or_default();
            return !should_skip_dir(name);
        }
        true
    });
    for entry in builder.build().flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_source_file(name) {
            continue;
        }
        if !target.sources.is_empty()
            && !target
                .sources
                .iter()
                .any(|allowed| path.starts_with(allowed))
        {
            continue;
        }
        files.push(path.to_path_buf());
    }
    files.sort();
    files
}

fn should_skip_dir(name: &str) -> bool {
    SKIP_DIRECTORIES.contains(&name) || SKIP_EXTENSIONS.iter().any(|ext| name.ends_with(ext))
}

fn is_test_directory_name(name: &str) -> bool {
    name == "Tests" || name.ends_with("Tests") || name.ends_with("UITests")
}

fn is_test_file_name(name: &str) -> bool {
    let stem = name.strip_suffix(".swift").unwrap_or(name);
    stem.ends_with("Tests") || stem.ends_with("Test") || stem.ends_with("Spec")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::treesitter::lang::TempWorkspace;

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write fixture file");
    }

    #[test]
    fn discovers_spm_targets_and_nested_module_directories() {
        let temp = TempWorkspace::new("swift-spm");
        let root = temp.path();
        write(
            root,
            "Package.swift",
            r#"
// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Shop",
    targets: [
        .target(name: "Core", exclude: ["Generated"]),
        .executableTarget(name: "App", dependencies: ["Core"]),
        .testTarget(name: "ShopTests", dependencies: ["Core", "App"]),
    ]
)
"#,
        );
        write(
            root,
            "Sources/Core/Storage/Queue.swift",
            "public struct Queue {}\n",
        );
        write(
            root,
            "Sources/Core/Generated/Skip.swift",
            "struct Skip {}\n",
        );
        write(root, "Sources/App/Main.swift", "import Core\n");
        write(
            root,
            "Tests/ShopTests/QueueTests.swift",
            "@testable import Core\n",
        );

        assert!(detect(root));
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        discover(root, &mut layout).expect("discover succeeds");

        let rels: Vec<&str> = layout.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(
            rels,
            [
                "Sources/Core/Storage/Queue.swift",
                "Sources/App/Main.swift",
                "Tests/ShopTests/QueueTests.swift",
            ]
        );
        assert!(layout.package_names.contains_key("Core"));
        assert!(layout.package_names.contains_key("App"));
        assert!(layout.package_names.contains_key("ShopTests"));
        let queue_mod = layout.file_to_module["Sources/Core/Storage/Queue.swift"];
        assert_eq!(layout.tree.display(queue_mod), "Core/Storage");
        let test_file = layout
            .files
            .iter()
            .find(|f| f.rel_path == "Tests/ShopTests/QueueTests.swift")
            .unwrap();
        assert!(test_file.is_test);
    }

    #[test]
    fn discovers_xcode_project_with_directory_fallback() {
        let temp = TempWorkspace::new("swift-xcode");
        let root = temp.path();
        fs::create_dir_all(root.join("MyApp.xcodeproj")).unwrap();
        write(root, "MyApp.xcodeproj/project.pbxproj", "// !$*UTF8*$!\n");
        write(root, "MyApp/Model/User.swift", "struct User {}\n");
        write(
            root,
            "MyAppTests/UserTests.swift",
            "final class UserTests {}\n",
        );
        write(root, "Pods/Dep/Dep.swift", "struct Dep {}\n");

        assert!(detect(root));
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        discover(root, &mut layout).expect("discover succeeds");

        let rels: Vec<&str> = layout.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(
            rels,
            ["MyApp/Model/User.swift", "MyAppTests/UserTests.swift"]
        );
        assert!(layout.package_names.contains_key("MyApp"));
        let user_mod = layout.file_to_module["MyApp/Model/User.swift"];
        assert_eq!(layout.tree.display(user_mod), "MyApp/MyApp/Model");
        let test_file = layout
            .files
            .iter()
            .find(|f| f.rel_path == "MyAppTests/UserTests.swift")
            .unwrap();
        assert!(test_file.is_test);
    }
}
