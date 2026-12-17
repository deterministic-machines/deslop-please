//! What a file imports and exports: `import` statements, `require` calls
//! bound by a `const`, re-exports, and `export` lists that export what the
//! file declares, under its own name or another.

use tree_sitter::Node;

use crate::treesitter::lowered::{Import, ImportKind, Scope};

use super::{Lowerer, all_of, children};

impl Lowerer<'_, '_> {
    /// The file's imports in the order they are written, and the exports
    /// each `export` list makes.
    pub(super) fn imports(&mut self, root: Node<'_>) {
        let mut found: Vec<(usize, Import)> = Vec::new();
        for declarator in all_of(root, &["variable_declarator"]) {
            self.require(declarator, &mut found);
        }
        for node in all_of(root, &["import_statement"]) {
            self.import(node, &mut found);
        }
        for node in all_of(root, &["export_statement"]) {
            self.export(node, &mut found);
        }
        found.sort_by_key(|(offset, _)| *offset);
        self.out
            .imports
            .extend(found.into_iter().map(|(_, import)| import));
    }

    fn string(&self, node: Option<Node<'_>>) -> Option<String> {
        node.filter(|node| node.kind() == "string")
            .map(|node| self.string_value(node))
    }

    fn import(&mut self, node: Node<'_>, found: &mut Vec<(usize, Import)>) {
        let Some(specifier) = self.string(node.child_by_field_name("source")) else {
            return;
        };
        let at = node.start_byte();
        let mut kinds = Vec::new();
        for child in children(node) {
            match child.kind() {
                "import_clause" => kinds.extend(self.clause(child)),
                "import_require_clause" => {
                    if let Some(alias) = children(child).first() {
                        kinds.push(ImportKind::Default {
                            alias: self.text(*alias).to_owned(),
                        });
                    }
                }
                _ => {}
            }
        }
        if kinds.is_empty() {
            kinds.push(ImportKind::SideEffect);
        }
        for kind in kinds {
            found.push((at, import(&specifier, kind, false)));
        }
    }

    /// What one `import` clause binds.
    fn clause(&self, clause: Node<'_>) -> Vec<ImportKind> {
        let mut kinds = Vec::new();
        for child in children(clause) {
            match child.kind() {
                "identifier" => kinds.push(ImportKind::Default {
                    alias: self.text(child).to_owned(),
                }),
                "namespace_import" => {
                    if let Some(alias) = children(child).first() {
                        kinds.push(ImportKind::Namespace {
                            alias: self.text(*alias).to_owned(),
                        });
                    }
                }
                "named_imports" => {
                    for specifier in children(child) {
                        if specifier.kind() != "import_specifier" {
                            continue;
                        }
                        let Some(name) = specifier.child_by_field_name("name") else {
                            continue;
                        };
                        kinds.push(ImportKind::Named {
                            name: self.property_name(name),
                            alias: specifier
                                .child_by_field_name("alias")
                                .map(|alias| self.property_name(alias)),
                        });
                    }
                }
                _ => {}
            }
        }
        kinds
    }

    /// `const x = require('./x')`, `const { a, b: c } = require('./x')`.
    fn require(&self, declarator: Node<'_>, found: &mut Vec<(usize, Import)>) {
        let (Some(name), Some(value)) = (
            declarator.child_by_field_name("name"),
            declarator.child_by_field_name("value"),
        ) else {
            return;
        };
        if value.kind() != "call_expression"
            || !value
                .child_by_field_name("function")
                .is_some_and(|f| f.kind() == "identifier" && self.text(f) == "require")
        {
            return;
        }
        let source = value
            .child_by_field_name("arguments")
            .and_then(|arguments| {
                children(arguments)
                    .into_iter()
                    .find(|argument| argument.kind() == "string")
            });
        let Some(specifier) = self.string(source) else {
            return;
        };
        let at = declarator.start_byte();
        match name.kind() {
            "identifier" => found.push((
                at,
                import(
                    &specifier,
                    ImportKind::Default {
                        alias: self.text(name).to_owned(),
                    },
                    false,
                ),
            )),
            "object_pattern" => {
                for child in children(name) {
                    let kind = match child.kind() {
                        "shorthand_property_identifier_pattern" => ImportKind::Named {
                            name: self.text(child).to_owned(),
                            alias: None,
                        },
                        "pair_pattern" => {
                            let Some(key) = child.child_by_field_name("key") else {
                                continue;
                            };
                            ImportKind::Named {
                                name: self.property_name(key),
                                alias: child
                                    .child_by_field_name("value")
                                    .map(|value| self.text(value).to_owned()),
                            }
                        }
                        _ => continue,
                    };
                    found.push((at, import(&specifier, kind, false)));
                }
            }
            _ => {}
        }
    }

    fn export(&mut self, node: Node<'_>, found: &mut Vec<(usize, Import)>) {
        if node.child_by_field_name("source").is_some() {
            self.reexport(node, found);
            return;
        }
        if let Some(value) = node.child_by_field_name("value") {
            if value.kind() == "identifier" {
                let name = self.text(value).to_owned();
                self.export_local(&name, true);
            }
            return;
        }
        for clause in children(node) {
            if clause.kind() != "export_clause" {
                continue;
            }
            for specifier in children(clause) {
                if specifier.kind() != "export_specifier" {
                    continue;
                }
                let Some(name) = specifier.child_by_field_name("name") else {
                    continue;
                };
                let name = self.property_name(name);
                let alias = specifier
                    .child_by_field_name("alias")
                    .map(|alias| self.property_name(alias));
                match alias.as_deref() {
                    Some("default") => self.export_local(&name, true),
                    Some(exported) if exported != name => {
                        self.out.export_aliases.push((name, exported.to_owned()));
                    }
                    _ => self.export_local(&name, false),
                }
            }
        }
    }

    /// `export { a as b } from './x'`, `export * from './x'`,
    /// `export * as ns from './x'`.
    fn reexport(&self, node: Node<'_>, found: &mut Vec<(usize, Import)>) {
        let Some(specifier) = self.string(node.child_by_field_name("source")) else {
            return;
        };
        let at = node.start_byte();
        let mut glob = true;
        for child in children(node) {
            match child.kind() {
                "export_clause" => {
                    glob = false;
                    for specifier_node in children(child) {
                        if specifier_node.kind() != "export_specifier" {
                            continue;
                        }
                        let Some(name) = specifier_node.child_by_field_name("name") else {
                            continue;
                        };
                        let kind = ImportKind::Named {
                            name: self.property_name(name),
                            alias: specifier_node
                                .child_by_field_name("alias")
                                .map(|alias| self.property_name(alias)),
                        };
                        found.push((at, import(&specifier, kind, true)));
                    }
                }
                "namespace_export" => {
                    glob = false;
                    if let Some(alias) = children(child).first() {
                        let kind = ImportKind::Namespace {
                            alias: self.property_name(*alias),
                        };
                        found.push((at, import(&specifier, kind, true)));
                    }
                }
                _ => {}
            }
        }
        if glob {
            found.push((at, import(&specifier, ImportKind::Glob, true)));
        }
    }

    /// Export the last def of the module named `name`, as its default when
    /// `default`.
    fn export_local(&mut self, name: &str, default: bool) {
        if let Some(decl) = self
            .out
            .decls
            .iter_mut()
            .rev()
            .find(|decl| decl.parent.is_none() && decl.name == name)
        {
            decl.def.exported = true;
            decl.default_export |= default;
        }
    }
}

fn import(specifier: &str, kind: ImportKind, reexport: bool) -> Import {
    Import {
        scope: Scope::File,
        path: specifier
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect(),
        specifier: Some(specifier.to_owned()),
        kind,
        reexport,
    }
}
