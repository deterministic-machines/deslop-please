//! What Java and Kotlin share: a workspace of Maven or Gradle builds, a
//! module for each package the files declare, and imports that name a class
//! by its package's path. Java and Kotlin code of one build lives in one
//! package tree, so either imports the other's classes as its own.
//!
//! A build directory, one with a `pom.xml`, a `build.gradle` or a
//! `build.gradle.kts`, is a `Package`. Below it the modules are the
//! segments of the packages its files declare, not its directories: a file
//! in `src/main/java/com/example/queue` that says `package com.example.queue`
//! is in `com`, `example`, `queue`, and so is the test beside it in
//! `src/test/java`. A file that declares no package is in the build's own.

mod discovery;
mod imports;
mod java;
mod kotlin;
mod lower;

use std::path::Path;

use crate::Error;
use crate::configuration::Configuration;
use crate::language::Language;
use crate::tree::NodeId;
use crate::treesitter::lang::{DiscoveredFile, LanguageFrontend, ResolvedImport, WorkspaceLayout};
use crate::treesitter::lowered::{Import, Lowered};

pub(super) use discovery::discover;
use imports::Imports;

/// The frontend of Java or of Kotlin. The two read builds, packages and
/// imports alike, and differ in their files and how they lower one.
pub struct JvmFrontend {
    language: Language,
    imports: Imports,
}

impl JvmFrontend {
    /// `language` is Java or Kotlin.
    pub fn new(language: Language) -> JvmFrontend {
        JvmFrontend {
            language,
            imports: Imports::default(),
        }
    }
}

impl LanguageFrontend for JvmFrontend {
    fn language(&self) -> Language {
        self.language
    }

    fn detect(&self, root: &Path) -> bool {
        detect(root)
    }

    fn discover(
        &self,
        root: &Path,
        _configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        let extension = match self.language {
            Language::Kotlin => ".kt",
            _ => ".java",
        };
        discover(root, layout, self.language, extension)
    }

    fn lower_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        _configuration: &Configuration,
    ) -> Lowered {
        match self.language {
            Language::Kotlin => kotlin::lower::lower(file, source),
            _ => java::lower::lower(file, source),
        }
    }

    fn bind_import(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        _from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        self.imports.bind(layout, from_file, import)
    }
}

/// The files that make a directory a build of its own.
const BUILD_FILES: [&str; 3] = ["pom.xml", "build.gradle", "build.gradle.kts"];

/// The files that make a directory the root of a Gradle build.
const SETTINGS_FILES: [&str; 2] = ["settings.gradle", "settings.gradle.kts"];

/// Whether `root` holds a Maven or Gradle build.
pub(super) fn detect(root: &Path) -> bool {
    BUILD_FILES
        .iter()
        .chain(&SETTINGS_FILES)
        .any(|file| root.join(file).is_file())
}

/// Whether `directory` is a Maven or Gradle build. One in a build's `src`
/// is a resource or a test's input, not a build: `src/test/resources/pom.xml`.
pub(crate) fn is_build(directory: &Path) -> bool {
    has_build_file(directory)
        && !directory.ancestors().skip(1).any(|above| {
            above.file_name() == Some("src".as_ref()) && above.parent().is_some_and(has_build_file)
        })
}

fn has_build_file(directory: &Path) -> bool {
    BUILD_FILES
        .iter()
        .any(|file| directory.join(file).is_file())
}

/// Whether `directory` is the root of builds below it: it has a Gradle
/// settings file, or a `pom.xml` that lists `<modules>`.
pub(crate) fn is_build_root(directory: &Path) -> bool {
    SETTINGS_FILES
        .iter()
        .any(|file| directory.join(file).is_file())
        || std::fs::read_to_string(directory.join("pom.xml"))
            .is_ok_and(|text| text.contains("<modules>"))
}
