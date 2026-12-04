//! Join occurrences and IR names by file, line and byte column.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::Hash;

use crate::ir::{Def, DefKind, Kind, Node, Type, Workspace};

use super::{Document, Index, UTF8_BYTE_OFFSETS, symbol::Symbol};

type Position = (u32, u32);
type Uses<'a> = HashMap<Position, Option<&'a str>>;
type Symbols<'a> = HashMap<&'a str, (&'a str, String)>;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    filled: usize,
    corrected: usize,
    ambiguous: usize,
    documents: usize,
    skipped_encoding: usize,
}

impl fmt::Display for Counts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SCIP symbols: {} filled, {} corrected, {} ambiguous positions, {} documents matched, {} documents skipped (position encoding)",
            self.filled, self.corrected, self.ambiguous, self.documents, self.skipped_encoding
        )
    }
}

/// Fill the Rust parts of the workspace. Return none when no document matches.
pub fn fill(workspace: &mut Workspace, index: &Index<'_>) -> Option<Counts> {
    let rust = rust_files(workspace);
    let (documents, skipped): (Vec<_>, Vec<_>) = index
        .documents
        .iter()
        .filter(|doc| rust.contains(doc.path.as_ref()))
        .partition(|doc| doc.position_encoding == UTF8_BYTE_OFFSETS);
    if documents.is_empty() && skipped.is_empty() {
        return None;
    }
    let mut parsed = HashMap::new();
    for occ in documents.iter().flat_map(|doc| &doc.occurrences) {
        parsed
            .entry(occ.symbol)
            .or_insert_with(|| Symbol::parse(occ.symbol));
    }
    let Matches { uses, symbols } = matches(workspace, index, &documents, &parsed);
    let mut counts = Counts {
        documents: documents.len(),
        skipped_encoding: skipped.len(),
        ambiguous: uses
            .values()
            .flat_map(HashMap::values)
            .filter(|value| value.is_none())
            .count(),
        ..Counts::default()
    };
    let defs = workspace
        .defs
        .iter()
        .map(|def| def.symbol.clone())
        .collect();
    for file in &mut workspace.files {
        if let Some(keys) = uses.get(file.path.as_str())
            && let Some(body) = &mut file.body
        {
            Fill {
                keys,
                symbols: &symbols,
                defs: &defs,
                counts: &mut counts,
            }
            .node(body);
        }
    }
    for def in &mut workspace.defs {
        if let Some(keys) = def.file.as_deref().and_then(|path| uses.get(path)) {
            Fill {
                keys,
                symbols: &symbols,
                defs: &defs,
                counts: &mut counts,
            }
            .def(def);
        }
    }
    Some(counts)
}

struct Matches<'a> {
    uses: HashMap<&'a str, Uses<'a>>,
    symbols: Symbols<'a>,
}

fn matches<'a>(
    workspace: &Workspace,
    index: &Index<'a>,
    documents: &[&'a Document<'a>],
    parsed: &'a HashMap<&'a str, Option<Symbol<'a>>>,
) -> Matches<'a> {
    // A definition outside the IR's files still makes the symbol a workspace
    // symbol. It can only be written using a corresponding IR def.
    let defined: HashSet<_> = index
        .documents
        .iter()
        .flat_map(|doc| &doc.occurrences)
        .filter(|occ| occ.definition)
        .map(|occ| occ.symbol)
        .collect();
    let mut uses = HashMap::<_, Uses<'_>>::new();
    let mut definitions = HashSet::new();
    for doc in documents {
        let path = doc.path.as_ref();
        let keys = uses.entry(path).or_default();
        for occ in &doc.occurrences {
            if occ.symbol.is_empty() || occ.symbol.starts_with("local ") {
                continue;
            }
            record(keys, occ.position, occ.symbol);
            if occ.definition {
                definitions.insert((path, occ.position, occ.symbol));
            }
        }
    }
    let mut ir_to_scip = HashMap::new();
    let mut scip_to_ir = HashMap::new();
    for def in &workspace.defs {
        if let (Some(path), Some(column)) = (def.file.as_deref(), def.column)
            && let Some(keys) = uses.get(path)
            && let Some(&Some(raw)) = keys.get(&(def.line, column))
            && definitions.contains(&(path, (def.line, column), raw))
            && let Some(symbol) = &parsed[raw]
            && symbol.name() == last_segment(&def.name)
        {
            record(&mut ir_to_scip, def.symbol.as_str(), raw);
            record(&mut scip_to_ir, raw, def.symbol.as_str());
        }
    }
    let symbols = parsed
        .iter()
        .filter_map(|(&raw, symbol)| {
            let symbol = symbol.as_ref()?;
            let spelling = if defined.contains(raw) {
                let def = scip_to_ir.get(raw).copied().flatten()?;
                (ir_to_scip.get(def) == Some(&Some(raw))).then(|| def.to_owned())?
            } else {
                symbol.outside()
            };
            Some((raw, (symbol.name(), spelling)))
        })
        .collect();

    Matches { uses, symbols }
}

/// A key stays ambiguous once two different answers have been seen.
fn record<K: Eq + Hash, V: Copy + Eq>(keys: &mut HashMap<K, Option<V>>, key: K, value: V) {
    keys.entry(key)
        .and_modify(|seen| {
            if *seen != Some(value) {
                *seen = None;
            }
        })
        .or_insert(Some(value));
}

fn last_segment(name: &str) -> &str {
    name.rsplit("::")
        .next()
        .unwrap()
        .rsplit('.')
        .next()
        .unwrap()
}

fn rust_files(workspace: &Workspace) -> HashSet<&str> {
    let mut modules: HashMap<_, Vec<_>> = HashMap::new();
    let mut pending = Vec::new();
    for def in &workspace.defs {
        match def.kind {
            DefKind::Package if def.language.as_deref() == Some("rust") => {
                pending.push(def.symbol.as_str());
            }
            DefKind::Module if let Some(parent) = def.inside.as_deref() => {
                modules.entry(parent).or_default().push(def.symbol.as_str());
            }
            _ => {}
        }
    }
    let mut rust = HashSet::new();
    while let Some(module) = pending.pop() {
        if rust.insert(module)
            && let Some(children) = modules.get(module)
        {
            pending.extend(children);
        }
    }
    workspace
        .files
        .iter()
        .filter(|file| rust.contains(file.module.as_str()))
        .map(|file| file.path.as_str())
        .collect()
}

struct Fill<'a, 'index> {
    keys: &'a Uses<'index>,
    symbols: &'a Symbols<'index>,
    defs: &'a HashSet<String>,
    counts: &'a mut Counts,
}

impl Fill<'_, '_> {
    fn def(&mut self, def: &mut Def) {
        for ty in def
            .ty
            .iter_mut()
            .chain(&mut def.implements)
            .chain(&mut def.bounds)
        {
            self.ty(ty);
        }
        for param in &mut def.params {
            if let Some(ty) = &mut param.ty {
                self.ty(ty);
            }
            if let Some(node) = &mut param.default {
                self.node(node);
            }
        }
        for node in def.annotations.iter_mut().chain(&mut def.body) {
            self.node(node);
        }
    }

    fn node(&mut self, node: &mut Node) {
        if matches!(node.kind, Kind::Name | Kind::Field | Kind::New | Kind::Init)
            && let Some(name) = &node.name
            && let Some(column) = node.column
        {
            self.symbol(name, (node.line, column), &mut node.symbol);
        }
        if let Some(ty) = &mut node.ty {
            self.ty(ty);
        }
        for child in &mut node.children {
            self.node(child);
        }
    }

    fn ty(&mut self, ty: &mut Type) {
        if let Some(column) = ty.column {
            self.symbol(&ty.name, (ty.line, column), &mut ty.symbol);
        }
        for arg in &mut ty.args {
            self.ty(arg);
        }
        if let Some(query) = &mut ty.query {
            self.node(query);
        }
    }

    fn symbol(&mut self, name: &str, position: Position, symbol: &mut Option<String>) {
        let Some(index_symbol) = self.keys.get(&position).copied().flatten() else {
            return;
        };
        let Some((index_name, spelling)) = self.symbols.get(index_symbol) else {
            return;
        };
        if *index_name != last_segment(name) {
            return;
        }
        match symbol {
            None => self.counts.filled += 1,
            Some(old) if old != spelling && self.defs.contains(old) => self.counts.corrected += 1,
            Some(_) => return,
        }
        *symbol = Some(spelling.clone());
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::super::Occurrence;
    use super::*;
    use crate::ir::{File, Param};

    const FIELD: &str = "rust-analyzer cargo std 1 sync/poison/mutex/impl#[`Mutex<T>`]lock().";
    const METHOD: &str = "rust-analyzer cargo p 1 impl#[Table]lock().";
    const WRONG: &str = "p::Wrong::lock";
    const TABLE: &str = "p::Table::lock";

    fn def(symbol: &str, name: &str, line: u32) -> Def {
        let mut def = Def::new(symbol, DefKind::Function, name);
        def.file = Some("src/lib.rs".into());
        def.inside = Some("p::m".into());
        def.line = line;
        def.column = Some(1);
        def
    }

    fn workspace(nodes: Vec<Node>) -> Workspace {
        let mut package = Def::new("p", DefKind::Package, "p");
        package.language = Some("rust".into());
        let mut module = Def::new("p::m", DefKind::Module, "m");
        module.inside = Some(package.symbol.clone());
        Workspace {
            files: vec![File {
                path: "src/lib.rs".into(),
                module: module.symbol.clone(),
                body: Some(Node::new(Kind::Block, 1).with(nodes)),
                ..File::default()
            }],
            defs: vec![package, module],
            ..Workspace::default()
        }
    }

    fn doc<'a>(path: &'a str, occurrences: &[(u32, &'a str, bool)]) -> Document<'a> {
        Document {
            path: Cow::Borrowed(path),
            position_encoding: UTF8_BYTE_OFFSETS,
            occurrences: occurrences
                .iter()
                .map(|&(line, symbol, definition)| Occurrence {
                    position: (line, 1),
                    symbol,
                    definition,
                })
                .collect(),
        }
    }

    fn node(kind: Kind, line: u32, name: &str, existing: Option<&str>) -> Node {
        let mut node = Node::named(kind, line, name);
        node.column = Some(1);
        node.symbol = existing.map(str::to_owned);
        if matches!(kind, Kind::Field | Kind::Init) {
            node.children
                .push(Node::named(Kind::Local, line, "receiver"));
        }
        node
    }

    #[test]
    fn fills_unambiguous_names_and_only_replaces_workspace_symbols() {
        let outside = "std::sync::Mutex::lock";
        let mut workspace = workspace(vec![
            node(Kind::Field, 1, "lock", None),
            node(Kind::Field, 2, "lock", None),
            node(Kind::Field, 3, "unlock", None),
            node(Kind::Name, 4, "Table::lock", None),
            node(Kind::Field, 5, "lock", Some(WRONG)),
            node(Kind::Name, 6, "Mutex.lock", Some(outside)),
            node(Kind::Local, 7, "lock", None),
            node(Kind::Name, 8, "lock", None),
            node(Kind::Name, 9, "hidden", None),
            node(Kind::Name, 10, "lock", Some(TABLE)),
            Node::named(Kind::Name, 11, "lock"),
        ]);
        workspace.defs.push(def(TABLE, "Table::lock", 11));
        workspace.defs.push(def(WRONG, "Wrong::lock", 12));
        let hidden = "rust-analyzer cargo p 1 hidden().";
        let index = Index {
            documents: vec![
                doc(
                    "src/lib.rs",
                    &[
                        (1, FIELD, false),
                        (1, FIELD, false),
                        (2, FIELD, false),
                        (2, METHOD, false),
                        (2, FIELD, false),
                        (3, FIELD, false),
                        (4, METHOD, false),
                        (5, METHOD, false),
                        (6, FIELD, false),
                        (7, FIELD, false),
                        (8, "local 0", false),
                        (8, "other cargo std 1 lock().", false),
                        (9, hidden, false),
                        (10, METHOD, false),
                        (11, METHOD, true),
                    ],
                ),
                doc("src/hidden.rs", &[(1, hidden, true)]),
            ],
        };
        assert_eq!(
            fill(&mut workspace, &index),
            Some(Counts {
                filled: 2,
                corrected: 1,
                ambiguous: 1,
                documents: 1,
                skipped_encoding: 0,
            })
        );
        let symbols: Vec<_> = workspace.files[0]
            .body
            .as_ref()
            .unwrap()
            .children
            .iter()
            .map(|node| node.symbol.as_deref())
            .collect();
        assert_eq!(
            symbols,
            [
                Some("std::sync::poison::mutex::Mutex::lock"),
                None,
                None,
                Some(TABLE),
                Some(TABLE),
                Some(outside),
                None,
                None,
                None,
                Some(TABLE),
                None,
            ]
        );
    }

    #[test]
    fn requires_unique_definition_matches_in_both_directions() {
        let a = "rust-analyzer cargo p 1 a().";
        let b = "rust-analyzer cargo p 1 b().";
        let other_b = "rust-analyzer cargo p 1 m/b().";
        let mut workspace = workspace(vec![
            node(Kind::Name, 1, "a", None),
            node(Kind::Name, 2, "b", None),
            node(Kind::Name, 3, "b", None),
        ]);
        workspace.defs.extend([
            def("p::a", "a", 4),
            def("p::m::a", "a", 4),
            def("p::b", "b", 5),
            def("p::m::b", "b", 6),
            def("p::n::b", "b", 7),
        ]);
        let index = Index {
            documents: vec![doc(
                "src/lib.rs",
                &[
                    (1, a, false),
                    (2, b, false),
                    (3, other_b, false),
                    (4, a, true),
                    (5, b, true),
                    (5, other_b, true),
                    (6, b, true),
                    (7, b, true),
                ],
            )],
        };
        assert_eq!(
            fill(&mut workspace, &index),
            Some(Counts {
                filled: 0,
                corrected: 0,
                ambiguous: 1,
                documents: 1,
                skipped_encoding: 0,
            })
        );
    }

    #[test]
    fn distinguishes_a_label_and_member_with_the_same_name() {
        let mut member = node(Kind::Field, 1, "value", None);
        member.column = Some(16);
        let mut workspace = workspace(vec![node(Kind::Init, 1, "value", None).with(vec![member])]);
        let mut document = doc(
            "src/lib.rs",
            &[
                (1, "rust-analyzer cargo p 1 Target#value.", false),
                (1, "rust-analyzer cargo p 1 Source#value.", false),
            ],
        );
        document.occurrences[1].position.1 = 16;
        let index = Index {
            documents: vec![document],
        };
        assert_eq!(fill(&mut workspace, &index).unwrap().filled, 2);
        let init = &workspace.files[0].body.as_ref().unwrap().children[0];
        assert_eq!(init.symbol.as_deref(), Some("p::Target::value"));
        assert_eq!(init.children[0].symbol.as_deref(), Some("p::Source::value"));
    }

    #[test]
    fn fills_initializers_and_types_in_rust_only() {
        let mut workspace = workspace(Vec::new());
        let mut function = def("p::f", "f", 1);
        let mut init = node(Kind::Init, 3, "item", None);
        init.column = Some(5);
        function.body = Some(node(Kind::New, 3, "data::Record", None).with(vec![init]));
        let mut ty = Type::new("data::Record", 2);
        ty.column = Some(1);
        ty.args.push(Type::new("Item", 2));
        ty.args[0].column = Some(8);
        function.params.push(Param {
            name: "p".into(),
            ty: Some(ty.clone()),
            receiver: false,
            passing: None,
            default: None,
        });
        workspace.defs.push(function);
        let mut document = doc(
            "src/lib.rs",
            &[
                (2, "rust-analyzer cargo data 1 Record#", false),
                (2, "rust-analyzer cargo data 1 Item#", false),
                (3, "rust-analyzer cargo data 1 Record#", false),
                (3, "rust-analyzer cargo data 1 Record#item.", false),
            ],
        );
        document.occurrences[1].position.1 = 8;
        document.occurrences[3].position.1 = 5;
        let index = Index {
            documents: vec![document],
        };
        workspace.defs[0].language = Some("go".into());
        assert_eq!(fill(&mut workspace, &index), None);
        workspace.defs[0].language = Some("rust".into());
        assert_eq!(fill(&mut workspace, &index).unwrap().filled, 4);
        let function = workspace.defs.last().unwrap();
        let ty = function.params[0].ty.as_ref().unwrap();
        assert_eq!(ty.symbol.as_deref(), Some("data::Record"));
        assert_eq!(ty.args[0].symbol.as_deref(), Some("data::Item"));
        let new = function.body.as_ref().unwrap();
        assert_eq!(new.symbol.as_deref(), Some("data::Record"));
        assert_eq!(
            new.children[0].symbol.as_deref(),
            Some("data::Record::item")
        );
    }

    #[test]
    fn skips_documents_without_utf8_byte_offsets() {
        for encoding in [0, 2, 3, 4] {
            let mut workspace = workspace(vec![node(Kind::Field, 1, "lock", None)]);
            let mut document = doc("src/lib.rs", &[(1, FIELD, false)]);
            document.position_encoding = encoding;
            let index = Index {
                documents: vec![document],
            };
            assert_eq!(
                fill(&mut workspace, &index),
                Some(Counts {
                    skipped_encoding: 1,
                    ..Counts::default()
                })
            );
            assert!(
                workspace.files[0].body.as_ref().unwrap().children[0]
                    .symbol
                    .is_none()
            );
        }
    }
}
