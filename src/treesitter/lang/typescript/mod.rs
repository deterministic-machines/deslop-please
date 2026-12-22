//! TypeScript/JavaScript frontend: workspace discovery, `oxc_resolver` import
//! resolution, and lowering by Tree-sitter into the IR.

mod discovery;
mod imports;
mod lower;

use std::path::Path;

use oxc_resolver::{ResolveOptions, Resolver, TsconfigDiscovery};

use crate::configuration::Configuration;
use crate::tree::NodeId;
use crate::treesitter::lang::{
    DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout,
};
use crate::treesitter::lowered::{Import, Lowered};
use crate::{Error, TOOL};

/// TypeScript and JavaScript frontend.
pub struct TypeScriptFrontend {
    resolver: Resolver,
    /// The resolver for a file whose tsconfig cannot be loaded: relative and
    /// package imports still name the same file without the config.
    without_tsconfig: Resolver,
}

impl TypeScriptFrontend {
    pub fn new() -> Self {
        Self {
            resolver: Resolver::new(resolve_options()),
            without_tsconfig: Resolver::new(ResolveOptions {
                tsconfig: None,
                ..resolve_options()
            }),
        }
    }
}

impl Default for TypeScriptFrontend {
    fn default() -> Self {
        Self::new()
    }
}

impl LanguageFrontend for TypeScriptFrontend {
    fn language(&self) -> Language {
        Language::TypeScript
    }

    fn detect(&self, root: &Path) -> bool {
        [
            "package.json",
            "tsconfig.json",
            "jsconfig.json",
            "pnpm-workspace.yaml",
        ]
        .iter()
        .any(|name| root.join(name).is_file())
    }

    fn detect_standalone(&self, root: &Path) -> bool {
        discovery::has_standalone_sources(root)
    }

    fn discover(
        &self,
        root: &Path,
        _configuration: &Configuration,
        layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        let first = layout.files.len();
        discovery::discover(root, layout)?;
        // A tsconfig that cannot be loaded, most often one that `extends` a
        // package not installed because `node_modules` is absent, is
        // reported and not fatal: the tool reads no dependency anywhere else
        // either, and its files' imports still resolve without the config.
        let mut reported = std::collections::HashSet::new();
        for file in &layout.files[first..] {
            if let Err(error) = self.resolver.find_tsconfig(&file.abs_path) {
                let error = error.to_string();
                if reported.insert(error.clone()) {
                    eprintln!(
                        "{TOOL}: warning: cannot load the TypeScript config of `{}`: {error}; \
                         its imports are resolved without it",
                        file.rel_path
                    );
                }
            }
        }
        Ok(())
    }

    fn lower_file(
        &self,
        file: &DiscoveredFile,
        source: &str,
        _configuration: &Configuration,
    ) -> Lowered {
        let name = file.rel_path.rsplit('/').next().unwrap_or("");
        lower::lower(file, source, is_tsx_file(name))
    }

    fn bind_import(
        &self,
        layout: &WorkspaceLayout,
        from_file: &DiscoveredFile,
        _from_module: NodeId,
        import: &Import,
    ) -> Option<ResolvedImport> {
        imports::bind_import(
            &self.resolver,
            &self.without_tsconfig,
            layout,
            from_file,
            import,
        )
    }
}

/// Source extensions the frontend walks and parses.
const SOURCE_EXTENSIONS: &[&str] = &[".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

/// True for a file name this frontend parses, excluding declaration files.
fn is_source_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".d.ts") || lower.ends_with(".d.mts") || lower.ends_with(".d.cts") {
        return false;
    }
    SOURCE_EXTENSIONS
        .iter()
        .any(|extension| lower.ends_with(extension))
}

/// True when the file is TSX, and so must be parsed with the TSX grammar.
fn is_tsx_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".tsx") || lower.ends_with(".jsx")
}

fn resolve_options() -> ResolveOptions {
    ResolveOptions {
        tsconfig: Some(TsconfigDiscovery::Auto),
        extensions: [
            ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs", ".json",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
        extension_alias: vec![
            (
                ".js".to_owned(),
                vec![".ts".to_owned(), ".tsx".to_owned(), ".js".to_owned()],
            ),
            (
                ".mjs".to_owned(),
                vec![".mts".to_owned(), ".mjs".to_owned()],
            ),
            (
                ".cjs".to_owned(),
                vec![".cts".to_owned(), ".cjs".to_owned()],
            ),
        ],
        condition_names: ["types", "import", "require", "node", "default"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        main_fields: ["types", "module", "main"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ..ResolveOptions::default()
    }
}
#[cfg(test)]
use crate::treesitter::lang::TempWorkspace;

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::{TempWorkspace, TypeScriptFrontend};
    use crate::analysis::{ItemKind, Wrapper};
    use crate::configuration::Configuration;
    use crate::treesitter::lang::program_of;

    fn write(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        fs::write(&path, contents).expect("write fixture file");
    }

    #[test]
    fn a_typescript_workspace_resolves_into_a_model() {
        let temp = TempWorkspace::new("program");
        let root = temp.path();
        write(root, "package.json", r#"{"name":"app"}"#);
        write(
            root,
            "src/ring.ts",
            r#"
export interface Item {
  id: number;
}

export class Ring {
  private count: number = 0;
  push(item: Item): void {
    this.count = this.count + item.id;
  }
}
"#,
        );
        write(
            root,
            "src/queue.ts",
            r#"
import { Item, Ring } from './ring';

export class Queue {
  private ring: Ring = new Ring();
  private head: number = 0;

  get headValue(): number {
    return this.head;
  }

  push(item: Item): void {
    this.ring.push(item);
  }
}
"#,
        );
        write(
            root,
            "src/app.ts",
            r#"
import { Queue } from './queue';
import { Item } from './ring';

export function run(queue: Queue, item: Item): void {
  queue.push(item);
}
"#,
        );

        let program = program_of(root, &TypeScriptFrontend::new(), &Configuration::default());
        assert_eq!(program.files.len(), 3);

        let item = |name: &str, kind: ItemKind| {
            program
                .items
                .iter()
                .position(|item| item.name == name && item.kind == kind)
                .unwrap_or_else(|| panic!("no `{name}` item"))
        };
        let queue_id = crate::analysis::ItemId::new(item("Queue", ItemKind::Type));
        let ring_id = crate::analysis::ItemId::new(item("Ring", ItemKind::Type));
        let push_id = crate::analysis::ItemId::new(item("push", ItemKind::Function));
        let ring_push = program
            .items
            .iter()
            .enumerate()
            .find(|(_, item)| {
                item.name == "push"
                    && item.kind == ItemKind::Function
                    && item.parent == Some(ring_id)
            })
            .map(|(index, _)| crate::analysis::ItemId::new(index))
            .expect("Ring::push");
        assert_eq!(program.items[push_id.index()].parent, Some(queue_id));

        // `this.ring.push(item)` forwards to `Ring::push` on the `ring` field.
        match program.wrappers.get(&push_id) {
            Some(Wrapper::Forwarder { target, fields }) => {
                assert_eq!(*target, ring_push);
                assert_eq!(fields.len(), 1);
                let ring_field = program
                    .items
                    .iter()
                    .position(|item| item.name == "Queue::ring" && item.parent == Some(queue_id))
                    .expect("Queue.ring");
                assert_eq!(fields[0], crate::analysis::ItemId::new(ring_field));
            }
            other => panic!("Queue::push is no forwarder: {other:?}"),
        }

        // The getter hands out a primitive field, so it is an accessor that copies.
        let getter = program
            .items
            .iter()
            .position(|item| item.name == "headValue" && item.parent == Some(queue_id))
            .expect("Queue.headValue");
        let head_field = program
            .items
            .iter()
            .position(|item| item.name == "Queue::head" && item.parent == Some(queue_id))
            .expect("Queue.head");
        match program.wrappers.get(&crate::analysis::ItemId::new(getter)) {
            Some(Wrapper::Accessor {
                copied,
                lent,
                to_read,
            }) => {
                assert_eq!(copied, &[crate::analysis::ItemId::new(head_field)]);
                assert!(lent.is_empty());
                assert!(!to_read);
            }
            other => panic!("Queue.headValue is no accessor: {other:?}"),
        }

        // `queue.push(item)` in app.ts reaches the class through its import.
        assert!(
            program
                .references
                .iter()
                .any(|reference| reference.item == push_id && !reference.copies),
            "the call resolves to Queue::push"
        );
    }

    #[test]
    fn a_constructor_is_no_method_that_makes_a_class_guard_its_fields() {
        let temp = TempWorkspace::new("constructor-guard");
        let root = temp.path();
        write(root, "package.json", r#"{"name":"app"}"#);
        write(
            root,
            "src/event.ts",
            r#"
export class Event {
  private tags: string[];
  private name: string;
  constructor(name: string) {
    this.name = name.toLowerCase();
    this.tags = [];
  }
  getTags(): string[] { return this.tags; }
  getName(): string { return this.name; }
}

export class Batch {
  private tags: string[] = [];
  constructor(private limit: number) {}
  getTags(): string[] { return this.tags; }
  full(): boolean { return this.tags.length >= this.limit; }
}
"#,
        );
        write(
            root,
            "src/caller.ts",
            r#"
import { Batch, Event } from "./event";

export function touch(event: Event, batch: Batch): void {
  event.getTags().push("a");
  batch.getTags().push("b");
}
"#,
        );
        let program = program_of(root, &TypeScriptFrontend::new(), &Configuration::default());
        let leaks: Vec<String> = crate::lint::check(&program, None)
            .into_iter()
            .filter(|d| d.lint == crate::lint::Lint::FieldLeak)
            .map(|d| d.key)
            .collect();
        // A constructor and getters are no method that works on the fields.
        assert!(
            !leaks.iter().any(|key| key.contains("Event")),
            "a class with only a constructor and getters guards nothing: {leaks:?}"
        );
        // A method of its own that uses them is.
        assert!(
            leaks.iter().any(|key| key.ends_with("Batch::tags")),
            "a class with a working method guards its fields: {leaks:?}"
        );
    }
}
