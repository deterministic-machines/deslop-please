//! The languages deslop-please reads.

/// The source language a file is written in: the frontend that reads it and
/// the rules the analysis reads its IR by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    TypeScript,
    Go,
    Python,
}

impl Language {
    /// The language `name` writes: its name, or the alias a flag or a file
    /// extension uses.
    pub fn parse(name: &str) -> Option<Language> {
        match name.to_ascii_lowercase().as_str() {
            "rust" | "rs" => Some(Language::Rust),
            "typescript" | "ts" | "javascript" | "js" => Some(Language::TypeScript),
            "go" | "golang" => Some(Language::Go),
            "python" | "py" => Some(Language::Python),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::TypeScript => "typescript",
            Language::Go => "go",
            Language::Python => "python",
        }
    }

    /// What a module's path puts between its levels: `my_crate::kinds`,
    /// `app/src/queue`, `app.queue`.
    pub fn separator(self) -> &'static str {
        match self {
            Language::Rust => "::",
            Language::TypeScript | Language::Go => "/",
            Language::Python => ".",
        }
    }

    /// Whether values of the language are references to objects, so that
    /// passing one on hands out the object itself. Rust and Go pass structs
    /// by value (Go reference types — pointers, slices, maps, channels — are
    /// handled explicitly).
    pub fn objects_passed_by_ref(self) -> bool {
        match self {
            Language::Rust | Language::Go => false,
            Language::TypeScript | Language::Python => true,
        }
    }
}
