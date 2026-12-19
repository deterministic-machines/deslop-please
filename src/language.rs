//! The languages deslop-please reads.

/// The source language a file is written in: the frontend that reads it and
/// the rules the analysis reads its IR by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    TypeScript,
    Go,
    Python,
    Swift,
    Java,
    Kotlin,
    Cpp,
    GDScript,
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
            "swift" => Some(Language::Swift),
            "java" => Some(Language::Java),
            "kotlin" | "kt" => Some(Language::Kotlin),
            "cpp" | "c++" => Some(Language::Cpp),
            "gdscript" | "gd" | "godot" => Some(Language::GDScript),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::Rust => "rust",
            Language::TypeScript => "typescript",
            Language::Go => "go",
            Language::Python => "python",
            Language::Swift => "swift",
            Language::Java => "java",
            Language::Kotlin => "kotlin",
            Language::Cpp => "cpp",
            Language::GDScript => "gdscript",
        }
    }

    /// What a module's path puts between its levels: `my_crate::kinds`,
    /// `app/src/queue`, `app.queue`, `shop.com.example.queue`, `scripts/core/game`.
    pub fn separator(self) -> &'static str {
        match self {
            Language::Rust => "::",
            Language::TypeScript
            | Language::Go
            | Language::Swift
            | Language::Cpp
            | Language::GDScript => "/",
            Language::Python | Language::Java | Language::Kotlin => ".",
        }
    }
}
