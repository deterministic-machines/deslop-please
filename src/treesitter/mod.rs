//! In-process workspace loader: a Cargo, TypeScript/JavaScript, Go, Python,
//! Swift, C++, C#, or Maven/Gradle (Java, Kotlin) workspace is read with `toml`,
//! `serde_json`, and `tree-sitter` alone — no external compiler, language
//! server, or toolchain subprocess — and lowered to the IR.
//!
//! The pipeline has three stages: discovery walks the manifests and package or
//! module declarations into a module tree, lowering parses every file into its
//! defs and their code in parallel, and binding puts the symbols each name
//! stands for in the IR.

mod bind;
mod lang;
mod lowered;

use std::path::{Path, PathBuf};

use rayon::prelude::*;

use crate::Error;
use crate::configuration::Configuration;
use crate::treesitter::lang::Language;
use crate::treesitter::lang::cpp::{self, CppFrontend};
use crate::treesitter::lang::csharp::{self, CSharpFrontend};
use crate::treesitter::lang::go::GoFrontend;
use crate::treesitter::lang::jvm::JvmFrontend;
use crate::treesitter::lang::python::PythonFrontend;
use crate::treesitter::lang::rust::RustFrontend;
use crate::treesitter::lang::swift::SwiftFrontend;
use crate::treesitter::lang::typescript::TypeScriptFrontend;
use crate::treesitter::lang::{LanguageFrontend, WorkspaceLayout, jvm};

/// The IR of the workspace whose root is above `start`, out of the languages
/// in `languages`: every language it has, if that is empty.
pub fn ir(
    start: &Path,
    configuration: &Configuration,
    languages: &[Language],
) -> Result<crate::ir::Workspace, Error> {
    load(start, configuration, languages, |layout, frontends| {
        // Lowering goes a level down for each level a file's syntax nests,
        // and generated code nests thousands deep: `a + b + ...`.
        let pool = rayon::ThreadPoolBuilder::new()
            .stack_size(STACK)
            .build()
            .map_err(|e| Error::new(format!("cannot start the threads that read files: {e}")))?;
        let lowered = pool.install(|| {
            layout
                .files
                .par_iter()
                .map(|file| {
                    let source = lang::read_source(&file.abs_path);
                    frontend_of(frontends, file.language).lower_file(file, &source, configuration)
                })
                .collect()
        });
        Ok(bind::bind(layout, lowered, frontends))
    })?
}

/// The stack each thread that reads files gets, and the one that binds
/// and lints them: room for deeply nested generated expressions. Only the
/// pages a thread touches take memory.
pub(crate) const STACK: usize = 32 << 20;

/// The number of lines of `source`, blank and comment lines too.
pub(crate) fn line_count(source: &str) -> usize {
    source.lines().count()
}

/// Discover the workspace whose root is above `start`, out of the languages
/// in `languages`, every language it has if that is empty, and hand its
/// layout and frontends to `then`.
fn load<T>(
    start: &Path,
    configuration: &Configuration,
    languages: &[Language],
    then: impl FnOnce(WorkspaceLayout, &[&dyn LanguageFrontend]) -> T,
) -> Result<T, Error> {
    let cpp_requested = languages.is_empty() || languages.contains(&Language::Cpp);
    let root = workspace_root(start, languages);
    let rust = RustFrontend;
    let typescript = TypeScriptFrontend::new();
    let go = GoFrontend;
    let python = PythonFrontend;
    let swift = SwiftFrontend;
    let java = JvmFrontend::new(Language::Java);
    let kotlin = JvmFrontend::new(Language::Kotlin);
    let csharp = CSharpFrontend;
    let all: [&dyn LanguageFrontend; 8] = [
        &rust,
        &typescript,
        &go,
        &python,
        &swift,
        &java,
        &kotlin,
        &csharp,
    ];
    let mut frontends: Vec<&dyn LanguageFrontend> = all
        .into_iter()
        .filter(|frontend| {
            (languages.is_empty() || languages.contains(&frontend.language()))
                && frontend.detect(&root)
        })
        .collect();
    // Solutions and projects are often written below the root, and so are the
    // samples of another language's workspace: look there only when nothing
    // else is found or C# is asked for.
    let csharp_found = frontends
        .iter()
        .any(|frontend| frontend.language() == Language::CSharp);
    if !csharp_found
        && (languages.contains(&Language::CSharp) || languages.is_empty() && frontends.is_empty())
        && csharp::has_source(&root)
    {
        frontends.push(&csharp);
    }
    // A foreign workspace can contain C++ fixtures and vendored libraries.
    // Only auto-select C++ alongside it when the root itself indicates C++.
    if cpp_requested
        && (languages.contains(&Language::Cpp)
            || frontends.is_empty()
            || root.join("CMakeLists.txt").is_file()
            || cpp::has_root_source(&root))
        && CppFrontend.detect(&root)
    {
        frontends.push(&CppFrontend);
    }
    if frontends.is_empty() {
        let asked = if languages.is_empty() {
            "Rust, TypeScript, Go, Python, Swift, Java, Kotlin, C++ or C#".to_owned()
        } else {
            languages
                .iter()
                .map(|language| language.name())
                .collect::<Vec<_>>()
                .join(" or ")
        };
        return Err(Error::new(format!(
            "no {asked} workspace found in `{}`",
            root.display()
        )));
    }
    let mut layout = WorkspaceLayout::new(root.clone());
    for frontend in &frontends {
        frontend.discover(&root, configuration, &mut layout)?;
    }
    Ok(then(layout, &frontends))
}

/// The frontend that reads `language`, which every discovered file is in.
fn frontend_of<'a>(
    frontends: &[&'a dyn LanguageFrontend],
    language: Language,
) -> &'a dyn LanguageFrontend {
    *frontends
        .iter()
        .find(|frontend| frontend.language() == language)
        .expect("every discovered file is in a language a frontend reads")
}

/// The workspace root above `start`: the nearest directory holding a manifest,
/// promoted to its enclosing workspace root of the same ecosystem (`[workspace]`
/// in `Cargo.toml`, `pnpm-workspace.yaml` / `"workspaces"` in `package.json`,
/// `go.work`, `[tool.uv.workspace]` in `pyproject.toml`, or a Gradle settings
/// file, a `pom.xml` with `<modules>` or a C# solution, the outermost one).
fn workspace_root(start: &Path, languages: &[Language]) -> PathBuf {
    for directory in start.ancestors() {
        // A project of C# may have the `package.json` of its pages in it.
        if languages == [Language::CSharp] {
            if csharp::is_project(directory) {
                return csharp::workspace_root(directory).to_path_buf();
            }
            continue;
        }
        let cmake_project =
            || directory.join("CMakeLists.txt").is_file() && CppFrontend.detect(directory);
        if languages == [Language::Cpp] && cmake_project() {
            return cpp::cmake_root(directory).to_path_buf();
        }
        if directory.join("Cargo.toml").is_file() {
            return directory
                .ancestors()
                .find(|above| declares_cargo_workspace(&above.join("Cargo.toml")))
                .map_or_else(|| directory.to_path_buf(), Path::to_path_buf);
        }
        if [
            "package.json",
            "tsconfig.json",
            "jsconfig.json",
            "pnpm-workspace.yaml",
        ]
        .iter()
        .any(|manifest| directory.join(manifest).is_file())
        {
            return directory
                .ancestors()
                .find(|above| {
                    above.join("pnpm-workspace.yaml").is_file()
                        || declares_js_workspace(&above.join("package.json"))
                })
                .map_or_else(|| directory.to_path_buf(), Path::to_path_buf);
        }
        if directory.join("go.work").is_file() || directory.join("go.mod").is_file() {
            return directory
                .ancestors()
                .find(|above| above.join("go.work").is_file())
                .map_or_else(|| directory.to_path_buf(), Path::to_path_buf);
        }
        if ["pyproject.toml", "setup.py", "setup.cfg"]
            .iter()
            .any(|manifest| directory.join(manifest).is_file())
        {
            return directory
                .ancestors()
                .find(|above| declares_uv_workspace(&above.join("pyproject.toml")))
                .map_or_else(|| directory.to_path_buf(), Path::to_path_buf);
        }
        if directory.join("Package.swift").is_file() || has_xcode_project(directory) {
            return directory.to_path_buf();
        }
        if csharp::is_project(directory) {
            return csharp::workspace_root(directory).to_path_buf();
        }
        if jvm::is_build(directory) || jvm::is_build_root(directory) {
            return directory
                .ancestors()
                .filter(|above| jvm::is_build_root(above))
                .last()
                .map_or_else(|| directory.to_path_buf(), Path::to_path_buf);
        }
        if languages != [Language::Cpp]
            && (languages.is_empty() || languages.contains(&Language::Cpp))
            && cmake_project()
        {
            return cpp::cmake_root(directory).to_path_buf();
        }
    }
    start.to_path_buf()
}

/// Whether `directory` holds an Xcode `.xcodeproj` or `.xcworkspace` bundle.
fn has_xcode_project(directory: &Path) -> bool {
    std::fs::read_dir(directory).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                (name.ends_with(".xcodeproj") || name.ends_with(".xcworkspace"))
                    && entry.path().is_dir()
            })
        })
    })
}

/// Whether `manifest` declares a Cargo `[workspace]`.
fn declares_cargo_workspace(manifest: &Path) -> bool {
    std::fs::read_to_string(manifest).is_ok_and(|text| {
        toml::from_str::<toml::Value>(&text).is_ok_and(|value| value.get("workspace").is_some())
    })
}

/// Whether `manifest` is a `package.json` declaring `"workspaces"`.
fn declares_js_workspace(manifest: &Path) -> bool {
    lang::read_text(manifest).is_ok_and(|text| {
        serde_json::from_str::<serde_json::Value>(&text)
            .is_ok_and(|value| value.get("workspaces").is_some())
    })
}

/// Whether `manifest` is a `pyproject.toml` declaring `[tool.uv.workspace]`.
fn declares_uv_workspace(manifest: &Path) -> bool {
    std::fs::read_to_string(manifest).is_ok_and(|text| {
        toml::from_str::<toml::Value>(&text).is_ok_and(|value| {
            value
                .get("tool")
                .and_then(|tool| tool.get("uv"))
                .and_then(|uv| uv.get("workspace"))
                .is_some()
        })
    })
}
