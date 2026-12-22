//! C# discovery: the projects of the workspace, what each project's file says
//! of it, and for each source file the project whose directory holds it, the
//! namespace it declares, and whether it is test code.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

use ignore::WalkBuilder;

use super::Project;
use crate::Error;
use crate::tree::{NodeId, NodeKind};
use crate::treesitter::lang::{
    DiscoveredFile, Language, WorkspaceLayout, read_source, read_text, relative_path,
};

/// The directories a project's build writes to.
const OUTPUT_DIRECTORIES: [&str; 2] = ["bin", "obj"];

/// The packages only a project of tests refers to, by how their names start.
const TEST_PACKAGES: [&str; 5] = [
    "microsoft.net.test.sdk",
    "xunit",
    "nunit",
    "mstest",
    "tunit",
];

/// How the names of files a tool writes end, as the compiler's analyzers know
/// them.
const GENERATED: [&str; 4] = [".designer.cs", ".generated.cs", ".g.cs", ".g.i.cs"];

/// Register every C# file under `root` with its project and namespace.
pub(super) fn discover(root: &Path, layout: &mut WorkspaceLayout) -> Result<(), Error> {
    let mut project_files: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut sources = Vec::new();
    for entry in walker(root).build() {
        let entry =
            entry.map_err(|e| Error::new(format!("cannot walk `{}`: {e}", root.display())))?;
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.into_path();
        if has_extension(&path, "csproj") {
            // The first by name, when a directory holds several.
            if let Some(directory) = path.parent() {
                project_files.entry(directory.to_path_buf()).or_insert(path);
            }
        } else if has_extension(&path, "cs") && !is_generated_name(&path) {
            sources.push(path);
        }
    }
    let projects = add_projects(root, project_files, layout);
    let mut loose = None;
    for path in sources {
        // Read as lowering reads it, so a file that is not UTF-8 or starts
        // with a byte-order mark keeps its namespace.
        let source = read_source(&path);
        if is_generated(&source) {
            continue;
        }
        let project = path
            .ancestors()
            .skip(1)
            .take_while(|directory| directory.starts_with(root))
            .find_map(|directory| projects.get(directory));
        let (package, test, benchmark) = match project {
            Some(found) => (found.package, found.test, found.benchmark),
            None => {
                let package = *loose.get_or_insert_with(|| {
                    let name = directory_name(root);
                    let package = add_package(layout, &name);
                    layout.csharp_projects.insert(package, Project::default());
                    package
                });
                (package, false, false)
            }
        };
        let namespace = declared_namespace(&source);
        let module = layout.csharp_projects[&package].module(&mut layout.tree, package, &namespace);
        let relative = relative_path(root, &path);
        if benchmark {
            layout.benchmarks.insert(relative.clone());
        }
        let in_tests = relative
            .rsplit_once('/')
            .is_some_and(|(directories, _)| directories.split('/').any(is_test_directory));
        layout.file_to_module.insert(relative.clone(), module);
        layout.files.push(DiscoveredFile {
            abs_path: path,
            rel_path: relative,
            module_id: module,
            package_id: package,
            language: Language::CSharp,
            is_test: test || benchmark || in_tests,
        });
    }
    Ok(())
}

/// Whether `directory` holds a solution or a project, or what every project
/// below it is built with.
pub(crate) fn is_project(directory: &Path) -> bool {
    holds(directory, &["sln", "slnx", "csproj"])
        || directory.join("Directory.Build.props").is_file()
}

/// The root of the workspace the project in `directory` is part of: the
/// outermost directory around it with a solution, or its own.
pub(crate) fn workspace_root(directory: &Path) -> &Path {
    directory
        .ancestors()
        .filter(|above| holds(above, &["sln", "slnx"]))
        .last()
        .unwrap_or(directory)
}

/// Whether there is C# code anywhere under `root`.
pub(crate) fn has_source(root: &Path) -> bool {
    walker(root).build().flatten().any(|entry| {
        entry.file_type().is_some_and(|kind| kind.is_file()) && has_extension(entry.path(), "cs")
    })
}

fn holds(directory: &Path, extensions: &[&str]) -> bool {
    std::fs::read_dir(directory).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            let path = entry.path();
            extensions
                .iter()
                .any(|extension| has_extension(&path, extension))
                && path.is_file()
        })
    })
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|found| found.eq_ignore_ascii_case(extension))
}

/// A walk of the workspace's files, in order, that skips each project's
/// output.
fn walker(root: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root);
    walk.standard_filters(true);
    walk.git_global(false);
    walk.git_exclude(false);
    walk.follow_links(false);
    walk.sort_by_file_path(|a, b| a.cmp(b));
    walk.filter_entry(|entry| {
        let name = entry.file_name();
        // `bin` may be a directory of sources anywhere but beside a project.
        let output = name == "node_modules"
            || OUTPUT_DIRECTORIES.iter().any(|output| name == *output)
                && entry
                    .path()
                    .parent()
                    .is_some_and(|parent| holds(parent, &["csproj"]));
        !(output && entry.file_type().is_some_and(|kind| kind.is_dir()))
    });
    walk
}

fn is_test_directory(name: &str) -> bool {
    name.eq_ignore_ascii_case("test") || name.eq_ignore_ascii_case("tests")
}

fn is_generated_name(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .is_some_and(|name| GENERATED.iter().any(|ending| name.ends_with(ending)))
}

/// Whether the comment that opens a file says a tool wrote it.
fn is_generated(source: &str) -> bool {
    let start = &source.as_bytes()[..skip_trivia(source.as_bytes(), 0)];
    [&b"<auto-generated"[..], b"<autogenerated"]
        .iter()
        .any(|mark| start.windows(mark.len()).any(|window| window == *mark))
}

/// A project of the workspace, as its files are registered with it.
struct Found {
    package: NodeId,
    test: bool,
    benchmark: bool,
}

/// A package for each project file, and what each says, by its directory.
fn add_projects(
    root: &Path,
    files: HashMap<PathBuf, PathBuf>,
    layout: &mut WorkspaceLayout,
) -> HashMap<PathBuf, Found> {
    let mut files: Vec<(PathBuf, PathBuf)> = files.into_iter().collect();
    files.sort();
    let stem = |file: &Path| {
        file.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (_, file) in &files {
        *counts.entry(stem(file)).or_default() += 1;
    }
    let mut found = HashMap::new();
    let mut by_file: HashMap<PathBuf, NodeId> = HashMap::new();
    let mut texts = Vec::new();
    for (directory, file) in files {
        let assembly = stem(&file);
        let name = if counts[&assembly] > 1 && directory != root {
            relative_path(root, &directory)
        } else {
            assembly.clone()
        };
        let package = add_package(layout, &name);
        let text = without_comments(&read_text(&file).unwrap_or_default());
        let shared = shared_properties(root, &directory);
        let packages: Vec<String> = attributes(&text, "PackageReference", "Include")
            .map(str::to_ascii_lowercase)
            .collect();
        let benchmark = packages.iter().any(|name| name == "benchmarkdotnet");
        let test = match element(&text, "IsTestProject") {
            Some(said) => said.eq_ignore_ascii_case("true"),
            None => {
                text.contains("MSTest.Sdk")
                    || packages
                        .iter()
                        .any(|name| TEST_PACKAGES.iter().any(|test| name.starts_with(test)))
                    || ["Test", "Tests"].iter().any(|end| assembly.ends_with(end))
            }
        };
        layout.tree.node_mut(package).test |= test || benchmark;
        let root_namespace = element(&text, "RootNamespace")
            .or_else(|| element(&shared, "RootNamespace"))
            .filter(|name| !name.contains('$'))
            .map_or_else(|| assembly.replace([' ', '-'], "_"), str::to_owned);
        let usings = [&shared, &text]
            .into_iter()
            .flat_map(|text| attributes(text, "Using", "Include"))
            .map(str::to_owned)
            .collect();
        layout.csharp_projects.insert(
            package,
            Project {
                root_namespace,
                sees: None,
                usings,
            },
        );
        by_file.insert(file, package);
        texts.push((directory.clone(), package, [shared, text]));
        found.insert(
            directory,
            Found {
                package,
                test,
                benchmark,
            },
        );
    }
    let mut references: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
    for (directory, package, texts) in &texts {
        let named = texts
            .iter()
            .flat_map(|text| attributes(text, "ProjectReference", "Include"))
            .filter_map(|include| referenced(directory, include, &by_file));
        references.entry(*package).or_default().extend(named);
    }
    // A project sees what the projects it refers to refer to.
    for &package in by_file.values() {
        let mut sees = HashSet::from([package]);
        let mut next = vec![package];
        while let Some(package) = next.pop() {
            for &reference in &references[&package] {
                if sees.insert(reference) {
                    next.push(reference);
                }
            }
        }
        if let Some(project) = layout.csharp_projects.get_mut(&package) {
            project.sees = Some(sees);
        }
    }
    found
}

/// A package of C# named `name`, or `name-csharp` when another has the name.
fn add_package(layout: &mut WorkspaceLayout, name: &str) -> NodeId {
    let mut name = name.to_owned();
    while layout.package_names.contains_key(&name) {
        name.push_str("-csharp");
    }
    let package = layout.tree.child_with_lang(
        layout.tree.root(),
        NodeKind::Package,
        &name,
        Some(Language::CSharp),
    );
    layout.package_names.insert(name, package);
    package
}

fn directory_name(directory: &Path) -> String {
    directory
        .canonicalize()
        .unwrap_or_else(|_| directory.to_path_buf())
        .file_name()
        .map_or_else(
            || "csharp".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
}

/// The project a `<ProjectReference>` in `directory` names: by its path, or by
/// its file's name alone when a variable of the build starts the path.
fn referenced(
    directory: &Path,
    include: &str,
    projects: &HashMap<PathBuf, NodeId>,
) -> Option<NodeId> {
    let include = include.replace('\\', "/");
    if include.contains('$') {
        let name = Path::new(&include).file_name()?;
        let mut named = projects
            .iter()
            .filter(|(file, _)| file.file_name() == Some(name));
        return match (named.next(), named.next()) {
            (Some((_, &package)), None) => Some(package),
            _ => None,
        };
    }
    let mut path = PathBuf::new();
    for component in directory.join(include).components() {
        match component {
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            other => path.push(other),
        }
    }
    projects.get(&path).copied()
}

/// The text of the `Directory.Build.props` nearest above `directory`, the one
/// the build reads into its project.
fn shared_properties(root: &Path, directory: &Path) -> String {
    directory
        .ancestors()
        .take_while(|above| above.starts_with(root))
        .find_map(|above| read_text(&above.join("Directory.Build.props")).ok())
        .map(|text| without_comments(&text))
        .unwrap_or_default()
}

fn without_comments(xml: &str) -> String {
    let mut text = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some((before, comment)) = rest.split_once("<!--") {
        text.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    text.push_str(rest);
    text
}

/// The text of the last element `name` of a project file: a property set
/// twice has its last value.
fn element<'x>(xml: &'x str, name: &str) -> Option<&'x str> {
    let (_, after) = xml.rsplit_once(&format!("<{name}>"))?;
    let (value, _) = after.split_once(&format!("</{name}>"))?;
    Some(value.trim()).filter(|value| !value.is_empty())
}

/// Each value of the attribute `attribute` of the elements `name`; one may
/// list several between semicolons.
fn attributes<'x>(xml: &'x str, name: &str, attribute: &str) -> impl Iterator<Item = &'x str> {
    let open = format!("<{name}");
    let attribute = format!("{attribute}=");
    let starts: Vec<usize> = xml
        .match_indices(&open)
        .map(|(at, _)| at + open.len())
        .collect();
    starts
        .into_iter()
        .filter_map(move |at| {
            let tag = xml[at..].split('>').next()?;
            tag.starts_with(char::is_whitespace).then_some(())?;
            let (_, value) = tag.split_once(&attribute)?;
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
            value[1..].split(quote).next()
        })
        .flat_map(|value| value.split(';'))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// The first namespace a C# file declares, past its `using`s and attributes;
/// empty when a declaration or a statement comes first.
pub(super) fn declared_namespace(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut pos = 0;
    loop {
        pos = skip_trivia(bytes, pos);
        if bytes.get(pos) == Some(&b'[') {
            pos = skip_attribute(bytes, pos);
            continue;
        }
        let rest = &source[pos..];
        let word = rest
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        match word {
            "using" | "global" | "extern" => match rest.find(';') {
                Some(end) => pos += end + 1,
                None => return String::new(),
            },
            "namespace" => {
                let mut name = String::new();
                let mut at = pos + word.len();
                loop {
                    at = skip_trivia(bytes, at);
                    let part: String = source[at..]
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '@'))
                        .collect();
                    if part.is_empty() {
                        return name;
                    }
                    at += part.len();
                    name.extend(part.chars().filter(|&c| c != '@'));
                }
            }
            _ => return String::new(),
        }
    }
}

/// Past whitespace, comments and the lines of preprocessor directives.
fn skip_trivia(bytes: &[u8], mut pos: usize) -> usize {
    loop {
        let rest = &bytes[pos..];
        match rest {
            [first, ..] if first.is_ascii_whitespace() => pos += 1,
            [b'/', b'/', ..] | [b'#', ..] => {
                pos += rest
                    .iter()
                    .position(|&byte| byte == b'\n')
                    .unwrap_or(rest.len());
            }
            [b'/', b'*', inner @ ..] => {
                pos += inner
                    .windows(2)
                    .position(|pair| pair == b"*/")
                    .map_or(rest.len(), |end| end + 4);
            }
            _ => return pos,
        }
    }
}

/// Past `[assembly: InternalsVisibleTo("Shop.Tests")]`.
fn skip_attribute(bytes: &[u8], mut pos: usize) -> usize {
    let mut depth = 0usize;
    let mut quoted = false;
    while let Some(&byte) = bytes.get(pos) {
        pos += 1;
        match byte {
            b'\\' if quoted => pos = (pos + 1).min(bytes.len()),
            b'"' => quoted = !quoted,
            b'[' if !quoted => depth += 1,
            b']' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            _ => {}
        }
    }
    pos
}
