//! Rust frontend using `Cargo.toml` and `tree-sitter-rust`.
//!
//! [`RustFrontend`] discovers a pure-TOML Cargo workspace, walks each crate's
//! `mod` tree, lowers each file to the IR with its inline modules, imports
//! and declarations, and binds `use` paths against the discovered tree.

mod cfg;
mod discovery;
mod features;
mod imports;
mod lower;

pub(crate) use discovery::is_test_module;

use std::path::Path;

use crate::Error;
use crate::configuration::Configuration;
use crate::tree::NodeId;
use crate::treesitter::lang::{
    DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout,
};
use crate::treesitter::lowered::{Import, Lowered};

/// The Rust language frontend.
pub struct RustFrontend;

impl LanguageFrontend for RustFrontend {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn detect(&self, root: &Path) -> bool {
        root.join("Cargo.toml").is_file()
    }

    fn discover(
        &self,
        root: &Path,
        configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        discovery::discover(root, configuration, layout)
    }

    fn lower_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        configuration: &Configuration,
    ) -> Lowered {
        lower::lower(file, source, configuration)
    }

    fn bind_import(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        imports::bind_import(layout, from_file, from_module, import, &|_, _| None)
    }

    fn bind_import_through(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        from_module: NodeId,
        import: &Import,
        through: &dyn Fn(NodeId, &str) -> Option<NodeId>,
    ) -> Option<ResolvedImport> {
        imports::bind_import(layout, from_file, from_module, import, through)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    use crate::tree::NodeKind;
    use crate::treesitter::lang::{Language, LanguageFrontend, WorkspaceLayout};

    fn temp_workspace(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "deslop-rust-frontend-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("temp workspace");
        directory
    }

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent directory");
        }
        std::fs::write(path, text).expect("fixture file");
    }

    fn discover_layout(root: &Path, cargo: &Configuration) -> WorkspaceLayout {
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        RustFrontend
            .discover(root, cargo, &mut layout)
            .expect("discovery");
        layout
    }

    fn modules(layout: &WorkspaceLayout) -> Vec<String> {
        layout
            .tree
            .ids()
            .filter(|&id| layout.tree.node(id).kind == NodeKind::Module)
            .map(|id| layout.tree.display(id))
            .collect()
    }

    fn lower(layout: &WorkspaceLayout, relative: &str) -> Lowered {
        let file = layout
            .files
            .iter()
            .find(|file| file.rel_path == relative)
            .unwrap_or_else(|| panic!("no file `{relative}`"));
        let source = std::fs::read_to_string(&file.abs_path).expect("source");
        RustFrontend.lower_file(file, &source, &Configuration::default())
    }

    #[test]
    fn detect_looks_for_a_cargo_manifest() {
        let root = temp_workspace("detect");
        assert!(!RustFrontend.detect(&root));
        write(
            &root,
            "Cargo.toml",
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\n",
        );
        assert!(RustFrontend.detect(&root));
        assert_eq!(RustFrontend.language(), Language::Rust);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_workspace_is_discovered_lowered_and_bound_end_to_end() {
        let root = temp_workspace("end-to-end");
        write(
            &root,
            "Cargo.toml",
            "[workspace]\nmembers = [\"app\", \"crates/lib\"]\nresolver = \"3\"\n",
        );
        write(
            &root,
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../crates/lib\" }\n",
        );
        write(
            &root,
            "app/src/main.rs",
            "mod cli;\nuse lib::queue::RunQueue;\nfn main() { let _ = RunQueue::new(1); }\n",
        );
        write(
            &root,
            "app/src/cli.rs",
            "pub struct Args { pub verbose: u32 }\n",
        );
        write(
            &root,
            "crates/lib/Cargo.toml",
            "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
        );
        write(&root, "crates/lib/src/lib.rs", "pub mod queue;\n");
        write(
            &root,
            "crates/lib/src/queue.rs",
            "pub struct RunQueue { items: Vec<u32> }\nimpl RunQueue { pub fn new(limit: usize) -> Self { RunQueue { items: Vec::with_capacity(limit) } } }\n",
        );

        let layout = discover_layout(&root, &Configuration::default());
        assert_eq!(modules(&layout), ["app::cli", "lib::queue"]);
        assert_eq!(
            layout
                .files
                .iter()
                .map(|file| file.rel_path.as_str())
                .collect::<Vec<_>>(),
            [
                "app/src/main.rs",
                "app/src/cli.rs",
                "crates/lib/src/lib.rs",
                "crates/lib/src/queue.rs"
            ]
        );

        let main = lower(&layout, "app/src/main.rs");
        assert_eq!(main.imports.len(), 1);
        let import = &main.imports[0];
        assert_eq!(import.path, ["lib", "queue", "RunQueue"]);
        let file = layout
            .files
            .iter()
            .find(|file| file.rel_path == "app/src/main.rs")
            .unwrap();
        let resolved = RustFrontend
            .bind_import(&layout, file, file.module_id, import)
            .expect("resolved import");
        let crate::treesitter::lang::ResolvedImport::Module {
            module,
            item_name,
            is_glob,
            ..
        } = resolved
        else {
            panic!("an import of a module: {resolved:?}");
        };
        assert_eq!(layout.tree.display(module), "lib::queue");
        assert_eq!(item_name.as_deref(), Some("RunQueue"));
        assert!(!is_glob);

        let queue = lower(&layout, "crates/lib/src/queue.rs");
        assert!(queue.decls.iter().any(|decl| decl.name == "RunQueue"));
        assert!(queue.decls.iter().any(|decl| decl.name == "new"));
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod fixture_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    use crate::analysis::{ItemKind, Program};
    use crate::configuration::Configuration;
    use crate::tree::NodeKind;
    use crate::treesitter::lang::{LanguageFrontend, WorkspaceLayout, program_of};

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn discover(root: &Path, cargo: &Configuration) -> WorkspaceLayout {
        let mut layout = WorkspaceLayout::new(root.to_path_buf());
        RustFrontend
            .discover(root, cargo, &mut layout)
            .expect("discovery");
        layout
    }

    fn modules(layout: &WorkspaceLayout) -> Vec<String> {
        layout
            .tree
            .ids()
            .filter(|&id| layout.tree.node(id).kind == NodeKind::Module)
            .map(|id| layout.tree.display(id))
            .collect()
    }

    fn files(layout: &WorkspaceLayout) -> Vec<&str> {
        layout
            .files
            .iter()
            .map(|file| file.rel_path.as_str())
            .collect()
    }

    fn lower(layout: &WorkspaceLayout, relative: &str) -> Lowered {
        let file = layout
            .files
            .iter()
            .find(|file| file.rel_path == relative)
            .unwrap_or_else(|| panic!("no file `{relative}`"));
        let source = std::fs::read_to_string(&file.abs_path).expect("source");
        RustFrontend.lower_file(file, &source, &Configuration::default())
    }

    /// Whether each use of the field `member` in the file at `path` only
    /// reads its value, in the order written.
    fn copies(program: &Program, path: &str, member: &str) -> Vec<bool> {
        let suffix = format!("::{member}");
        program
            .references
            .iter()
            .filter(|reference| program.files[reference.file.index()].path == path)
            .filter(|reference| {
                let item = &program.items[reference.item.index()];
                item.kind == ItemKind::Field && item.name.ends_with(&suffix)
            })
            .map(|reference| reference.copies)
            .collect()
    }

    #[test]
    fn the_clean_fixture_has_the_module_tree_of_its_files() {
        let fixtures = fixtures();
        let layout = discover(&fixtures.join("clean"), &Configuration::default());
        assert_eq!(
            modules(&layout),
            ["clean::kinds", "clean::socket", "clean::socket::datagram"]
        );
        assert_eq!(
            files(&layout),
            [
                "src/lib.rs",
                "src/kinds.rs",
                "src/socket/mod.rs",
                "src/socket/datagram.rs"
            ]
        );
    }

    #[test]
    fn the_gated_fixture_honours_the_target_and_features() {
        // `console` is built for aarch64 and Windows: a Linux x86-64 target
        // leaves it out on any host.
        let linux = || {
            let mut configuration = Configuration::default();
            configuration
                .target("x86_64-unknown-linux-gnu")
                .expect("a target triple");
            configuration
        };
        let fixtures = fixtures();
        let default = discover(&fixtures.join("gated"), &linux());
        assert_eq!(
            modules(&default),
            [
                "gated::metrics",
                "gated::metrics::counter",
                "gated::metrics::sink",
            ]
        );
        let mut all = linux();
        all.all_features();
        let with_all = discover(&fixtures.join("gated"), &all);
        assert_eq!(
            modules(&with_all),
            [
                "gated::export",
                "gated::export::csv",
                "gated::export::rows",
                "gated::metrics",
                "gated::metrics::counter",
                "gated::metrics::sink",
            ]
        );
        let mut export = linux();
        export.features("export");
        export.no_default_features();
        let with_export = discover(&fixtures.join("gated"), &export);
        assert_eq!(
            modules(&with_export),
            ["gated::export", "gated::export::csv", "gated::export::rows"]
        );
    }

    #[test]
    fn the_two_crates_fixture_is_a_pure_toml_workspace_with_a_test_target() {
        let fixtures = fixtures();
        let layout = discover(&fixtures.join("two_crates"), &Configuration::default());
        assert_eq!(
            modules(&layout),
            ["lib::inner", "lib::parts", "lib::parts::detail"]
        );
        assert_eq!(
            files(&layout),
            [
                "app/src/main.rs",
                "app/tests/it.rs",
                "crates/lib/src/lib.rs",
                "crates/lib/src/inner.rs",
                "crates/lib/src/parts/mod.rs",
                "crates/lib/src/parts/detail.rs",
            ]
        );
        assert!(
            layout
                .files
                .iter()
                .find(|file| file.rel_path == "app/tests/it.rs")
                .unwrap()
                .is_test
        );
        assert!(layout.package_names.contains_key("app"));
        assert!(layout.package_names.contains_key("lib"));
    }

    #[test]
    fn the_included_module_fixture_finds_the_build_scripts_path_module() {
        let fixtures = fixtures();
        let layout = discover(&fixtures.join("included_module"), &Configuration::default());
        assert_eq!(modules(&layout), ["flags::flags"]);
        let flags = lower(&layout, "src/flags.rs");
        // An `impl` block has no name of its own until it is bound.
        let names: Vec<&str> = flags.decls.iter().map(|decl| decl.name.as_str()).collect();
        assert_eq!(
            names,
            ["Flags", "names", "target", "", "for_target", "describe"]
        );
    }

    #[test]
    fn the_field_leak_fixture_lowers_its_fields_and_reaches() {
        let fixtures = fixtures();
        let root = fixtures.join("field_leak");
        let layout = discover(&root, &Configuration::default());
        let ring = lower(&layout, "src/queue/ring.rs");
        let names: Vec<&str> = ring.decls.iter().map(|decl| decl.name.as_str()).collect();
        assert_eq!(
            names,
            ["RunQueue", "items", "head", "limit", "", "new", "full"]
        );
        let full = ring.decls.iter().find(|decl| decl.name == "full").unwrap();
        let receiver = full.def.params.first().expect("a receiver");
        assert!(receiver.receiver);
        assert_eq!(receiver.ty.as_ref().map(|ty| ty.name.as_str()), Some("&"));

        let program = program_of(&root, &RustFrontend, &Configuration::default());
        let full = program
            .items
            .iter()
            .position(|item| item.name == "RunQueue::full")
            .expect("full");
        assert!(
            !program
                .wrappers
                .contains_key(&crate::analysis::ItemId::new(full)),
            "full works something out, so it is no accessor"
        );
        assert_eq!(
            copies(&program, "src/sched/policy.rs", "items"),
            [false, false]
        );
        assert_eq!(
            copies(&program, "src/sched/policy.rs", "head"),
            [true, false]
        );
        assert_eq!(
            copies(&program, "src/sched/report.rs", "items"),
            [false, false]
        );
        assert_eq!(
            copies(&program, "src/sched/report.rs", "head"),
            [true, true]
        );
    }
}
