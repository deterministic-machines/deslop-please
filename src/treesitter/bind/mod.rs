//! Binding: every file's lowering, made into the workspace's IR. The defs of
//! all files are entered in one table; imports and re-exports are followed
//! to the defs they name; each `impl` block is placed under its type; and
//! each node and type a lowering asks about gets the symbol of what it
//! names, or none when nothing answers.
//!
//! What a name stands for is looked up as the language reads it: through the
//! module it is written in, what that module declares and imports, and, for
//! a method or a field, the type of what it is reached through. That type
//! comes from the function's parameters and locals, each typed by what it is
//! declared as or bound to. Only what this finds is written: a name it
//! cannot place keeps no symbol.

mod cpp;
mod csharp;
mod emit;
mod env;
mod lambda;
mod overload;
mod scope;
mod types;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use crate::ir::{self, DefKind};
use crate::language::Language;
use crate::tree::{NodeId, NodeKind, Tree};
use crate::treesitter::lang::{LanguageFrontend, WorkspaceLayout};
use crate::treesitter::lowered::{Lowered, Scope};

use self::scope::{FileImports, Place};
use self::types::Written;

/// The IR of the workspace `layout` discovered, whose files are `files`.
pub fn bind(
    layout: WorkspaceLayout,
    mut files: Vec<Lowered>,
    frontends: &[&dyn LanguageFrontend],
) -> ir::Workspace {
    let mut binder = Binder::new(layout);
    binder.add_files(&files);
    binder.mark_test_only_modules();
    binder.add_modules();
    binder.add_declarations(&files);
    binder.resolve_imports(&files, frontends);
    binder.index_csharp(&files);
    binder.bind_types(&files);
    binder.bind_csharp_types(&files);
    binder.bind_jvm(&files);
    binder.add_overloads(&files);
    binder.index_cpp(&mut files);
    let definitions = binder.definitions();
    binder.name_symbols(&definitions, &files);
    binder.bind_lambdas(&files);
    for (index, file) in files.iter_mut().enumerate() {
        match file.language {
            Language::CSharp => binder.bind_csharp_file(index, file),
            _ => binder.bind_file(index, file),
        }
    }
    for (file, at, ty) in binder.returned_field_types(&files) {
        files[file].decls[at].def.ty = ty;
    }
    binder.emit(definitions, files)
}

/// A def of the workspace: a package, a module, or a declaration of a file.
#[derive(Debug)]
struct Entry {
    /// How its module writes it: `RunQueue`, `RunQueue::items`.
    name: String,
    /// The module it is written in.
    owner: NodeId,
    /// The module it is, for a package or a module.
    module: Option<NodeId>,
    kind: DefKind,
    /// What it is written for: a type, for its fields, variants and methods.
    parent: Option<usize>,
    /// The file and the declaration of it, for a declaration.
    decl: Option<(usize, usize)>,
    /// The language lets code outside its module or type name it.
    exported: bool,
    symbol: String,
}

impl Entry {
    fn is_module(&self) -> bool {
        matches!(self.kind, DefKind::Package | DefKind::Module)
    }
}

struct FileCtx {
    module: NodeId,
    language: Language,
    test: bool,
    /// A benchmark's, which times what it runs as its work.
    bench: bool,
    /// Its place among the layout's files.
    discovered: Option<usize>,
    /// The root file of the Rust crate it is part of.
    crate_root: Option<String>,
    scopes: HashMap<Scope, NodeId>,
    /// The entry of each of its declarations.
    decls: Vec<usize>,
    /// What it imports, in Java and Kotlin, whose imports are the file's.
    imports: FileImports,
}

/// What a path segment names before it is turned into a def.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Module(NodeId),
    Entry(usize),
}

/// What one crate declares and imports in one of its modules.
#[derive(Default)]
struct CrateScope {
    decls: HashMap<String, usize>,
    items: HashMap<String, usize>,
    namespaces: HashMap<String, NodeId>,
    globs: Vec<NodeId>,
}

struct Binder {
    layout: WorkspaceLayout,
    tree: Tree,
    files: Vec<FileCtx>,
    entries: Vec<Entry>,
    /// The entry of every package and module.
    module_entries: HashMap<NodeId, usize>,
    /// Every def declared directly in a module, exported or not.
    module_decls: HashMap<NodeId, HashMap<String, usize>>,
    /// Package-visible top-level defs across all modules of a package (Swift).
    package_decls: HashMap<NodeId, HashMap<String, usize>>,
    /// The exported defs of every module, before imports are followed.
    local_exports: HashMap<NodeId, HashMap<String, usize>>,
    /// The exported defs of every module, re-exports followed.
    module_exports: HashMap<NodeId, HashMap<String, usize>>,
    module_default: HashMap<NodeId, usize>,
    /// Names a module imports, by the name its code uses for them.
    module_imports: HashMap<NodeId, HashMap<String, usize>>,
    /// Modules imported whole, by the name code uses for them.
    module_namespaces: HashMap<NodeId, HashMap<String, NodeId>>,
    /// Modules whose exports a glob import puts in a module's scope.
    module_globs: HashMap<NodeId, Vec<NodeId>>,
    /// The declarations and imports of each Rust module, by the root file of
    /// the crate that writes them: a package's crate roots share its node but
    /// not their names.
    crate_scopes: HashMap<NodeId, HashMap<String, CrateScope>>,
    type_fields: HashMap<usize, HashMap<String, usize>>,
    type_variants: HashMap<usize, HashMap<String, usize>>,
    /// Methods and associated items of a type, by name.
    type_methods: HashMap<usize, HashMap<String, usize>>,
    /// The workspace type a field holds.
    field_types: HashMap<usize, usize>,
    /// What a type alias (`type A = B`) stands for.
    type_aliases: HashMap<usize, usize>,
    /// The aliases that stand for what their type holds (`type Qs = [Q]`
    /// stands for `Q`), not for that type itself.
    holding_aliases: HashSet<usize>,
    /// `Self` for what is written in an `impl` block.
    self_types: HashMap<usize, usize>,
    /// The workspace type a function returns.
    return_types: HashMap<usize, usize>,
    /// What each element of the tuple a function returns is.
    return_tuple_types: HashMap<usize, Vec<Option<usize>>>,
    /// Kotlin extensions declared in each module, indexed by their short name
    /// so overloaded extensions for different receiver types stay distinct.
    module_extensions: HashMap<NodeId, HashMap<String, Vec<env::Extension>>>,
    /// The workspace types a Java, Kotlin or C# type extends and implements,
    /// whose members it has too.
    supertypes: HashMap<usize, Vec<usize>>,
    /// What each Kotlin function gives the lambdas it takes, by its symbol.
    lambdas: HashMap<String, Vec<Option<lambda::Lambda>>>,
    /// The last names of the types outside the workspace a Kotlin type
    /// extends and implements, whose extensions it may call.
    outside_supertypes: HashMap<usize, Vec<String>>,
    /// The name of every member of a workspace type, once Kotlin
    /// extensions are known.
    member_names: HashSet<String>,
    /// The overloads of each Java, Kotlin and C# function that has any, in
    /// the order they are written.
    overloads: HashMap<usize, Vec<overload::Overload>>,
    /// Imports of members of classes, until types know their members.
    member_imports: Vec<scope::MemberImport>,
    package_names: HashMap<String, NodeId>,
    /// C++ lookup uses declarations in the file and its transitive headers.
    cpp_visible: HashMap<usize, HashMap<usize, usize>>,
    cpp_names: HashMap<String, Vec<usize>>,
    /// C++ classes with base classes, which may declare names lookup cannot see.
    cpp_derived: HashSet<usize>,
    csharp: csharp::Names,
    /// Declarations represented in the IR by another entry's definition.
    redeclarations: HashMap<usize, usize>,
    cpp_value_types: HashMap<usize, cpp::ValueType>,
    /// Every symbol of the workspace.
    symbols: HashSet<String>,
}

impl Binder {
    fn new(layout: WorkspaceLayout) -> Binder {
        Binder {
            package_names: layout.package_names.clone(),
            layout,
            tree: Tree::new(),
            files: Vec::new(),
            entries: Vec::new(),
            module_entries: HashMap::new(),
            module_decls: HashMap::new(),
            package_decls: HashMap::new(),
            local_exports: HashMap::new(),
            module_exports: HashMap::new(),
            module_default: HashMap::new(),
            module_imports: HashMap::new(),
            module_namespaces: HashMap::new(),
            module_globs: HashMap::new(),
            crate_scopes: HashMap::new(),
            type_fields: HashMap::new(),
            type_variants: HashMap::new(),
            type_methods: HashMap::new(),
            field_types: HashMap::new(),
            type_aliases: HashMap::new(),
            holding_aliases: HashSet::new(),
            self_types: HashMap::new(),
            return_types: HashMap::new(),
            return_tuple_types: HashMap::new(),
            module_extensions: HashMap::new(),
            supertypes: HashMap::new(),
            lambdas: HashMap::new(),
            outside_supertypes: HashMap::new(),
            member_names: HashSet::new(),
            overloads: HashMap::new(),
            member_imports: Vec::new(),
            cpp_visible: HashMap::new(),
            cpp_names: HashMap::new(),
            cpp_derived: HashSet::new(),
            csharp: csharp::Names::default(),
            redeclarations: HashMap::new(),
            cpp_value_types: HashMap::new(),
            symbols: HashSet::new(),
        }
    }

    /// Entries in emission order, with coalesced declarations omitted.
    fn definitions(&self) -> Vec<usize> {
        (0..self.entries.len())
            .filter(|entry| !self.redeclarations.contains_key(entry))
            .collect()
    }

    /// The module `scope` of file `file` is.
    fn scope_of(&self, file: usize, scope: Scope) -> NodeId {
        let context = &self.files[file];
        context
            .scopes
            .get(&scope)
            .copied()
            .unwrap_or(context.module)
    }

    /// Where code in `scope` of file `file` is written.
    fn place(&self, file: usize, scope: Scope) -> Place {
        Place {
            module: self.scope_of(file, scope),
            file,
        }
    }

    /// Register every file and its inline modules, and take the tree they
    /// make.
    fn add_files(&mut self, files: &[Lowered]) {
        let discovered: HashMap<String, usize> = self
            .layout
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| (file.rel_path.clone(), index))
            .collect();
        for file in files {
            let found = discovered.get(&file.path).copied();
            let (module, test) = match found {
                Some(index) => {
                    let entry = &self.layout.files[index];
                    (entry.module_id, entry.is_test || file.test)
                }
                None => (file.module, file.test),
            };
            let mut scopes = HashMap::new();
            scopes.insert(Scope::File, module);
            self.add_inline_modules(file, module, &mut scopes);
            let crate_root = self.layout.crate_roots.get(&file.path).cloned();
            self.files.push(FileCtx {
                module,
                language: file.language,
                test,
                bench: self.layout.benchmarks.contains(&file.path),
                discovered: found,
                crate_root,
                scopes,
                decls: Vec::new(),
                imports: FileImports::default(),
            });
        }
        // Names are looked up in the tree the inline modules are part of.
        self.tree = self.layout.tree.clone();
    }

    /// Put a file's inline modules under their parents. One whose parent is
    /// missing goes under the file's module.
    fn add_inline_modules(
        &mut self,
        file: &Lowered,
        module: NodeId,
        scopes: &mut HashMap<Scope, NodeId>,
    ) {
        let tree = &mut self.layout.tree;
        if file.language == Language::CSharp {
            let package = tree.package_of(module).unwrap_or(module);
            let project = self.layout.csharp_projects.get(&package).cloned();
            let project = project.unwrap_or_default();
            for (index, namespace) in file.inline_modules.iter().enumerate() {
                let node = project.module(tree, package, &namespace.name);
                scopes.insert(Scope::Inline(index), node);
            }
            return;
        }
        let mut pending: Vec<usize> = (0..file.inline_modules.len()).collect();
        loop {
            let mut remaining = Vec::new();
            let mut progressed = false;
            for index in pending.drain(..) {
                let inline = &file.inline_modules[index];
                let Some(&parent) = scopes.get(&inline.parent) else {
                    remaining.push(index);
                    continue;
                };
                progressed = true;
                let node = add_inline(tree, parent, &inline.name, inline.test || file.test);
                scopes.insert(Scope::Inline(index), node);
            }
            if remaining.is_empty() {
                break;
            }
            if !progressed {
                for index in remaining {
                    let inline = &file.inline_modules[index];
                    let node = add_inline(tree, module, &inline.name, inline.test || file.test);
                    scopes.insert(Scope::Inline(index), node);
                }
                break;
            }
            pending = remaining;
        }
    }

    /// A module all of whose files are test code is test code, unless main
    /// code is beneath it: everything beneath a test module is test code, and
    /// a Go, Java or Kotlin package, or a directory, holds its own files only.
    /// A Rust module beneath test code needs no mark from here: its frontend
    /// already gives its files the test code they are declared in.
    fn mark_test_only_modules(&mut self) {
        let mut modules: HashMap<NodeId, bool> = HashMap::new();
        let mut main_beneath: HashSet<NodeId> = HashSet::new();
        for context in &self.files {
            *modules.entry(context.module).or_insert(true) &= context.test;
            if !context.test {
                for ancestor in self.tree.ancestors(context.module).skip(1) {
                    if !main_beneath.insert(ancestor) {
                        break;
                    }
                }
            }
        }
        for (module, all_test) in modules {
            if all_test
                && self.tree.node(module).kind == NodeKind::Module
                && !main_beneath.contains(&module)
            {
                self.tree.node_mut(module).test = true;
            }
        }
    }

    /// An entry for each package and module, in the tree's order, each
    /// declared in the module above it.
    fn add_modules(&mut self) {
        let root = self.tree.root();
        let ids: Vec<NodeId> = self.tree.ids().collect();
        for id in ids {
            if id == root {
                continue;
            }
            let node = self.tree.node(id);
            let kind = match node.kind {
                NodeKind::Package => DefKind::Package,
                NodeKind::Module => DefKind::Module,
                NodeKind::Workspace => continue,
            };
            let entry = self.entries.len();
            self.entries.push(Entry {
                name: node.name.clone(),
                owner: node.parent.unwrap_or(root),
                module: Some(id),
                kind,
                parent: None,
                decl: None,
                exported: true,
                symbol: String::new(),
            });
            self.module_entries.insert(id, entry);
        }
        let modules: Vec<(usize, NodeId, String)> = self
            .module_entries
            .iter()
            .filter_map(|(&module, &entry)| {
                let parent = self.tree.parent(module)?;
                Some((entry, parent, self.tree.node(module).name.clone()))
            })
            .collect();
        for (entry, parent, name) in modules {
            self.module_decls
                .entry(parent)
                .or_default()
                .entry(name.clone())
                .or_insert(entry);
            self.local_exports
                .entry(parent)
                .or_default()
                .entry(name)
                .or_insert(entry);
        }
    }

    /// An entry for each declaration of every file, and the names each
    /// module declares and exports.
    fn add_declarations(&mut self, files: &[Lowered]) {
        for (index, file) in files.iter().enumerate() {
            let module = self.files[index].module;
            for (at, decl) in file.decls.iter().enumerate() {
                let owner = self.scope_of(index, decl.scope);
                let entry = self.entries.len();
                // An `impl` block is named by the type it is for.
                let name = match decl.def.kind {
                    DefKind::Impl => decl
                        .def
                        .ty
                        .as_ref()
                        .and_then(|ty| self.written(index, ty))
                        .and_then(|ty| ty.path.last().cloned())
                        .unwrap_or_default(),
                    _ => decl.name.clone(),
                };
                self.entries.push(Entry {
                    name,
                    owner,
                    module: None,
                    kind: decl.def.kind,
                    parent: None,
                    decl: Some((index, at)),
                    exported: decl.def.exported,
                    symbol: String::new(),
                });
                self.files[index].decls.push(entry);
                if matches!(decl.def.kind, DefKind::Module | DefKind::Impl) || decl.parent.is_some()
                {
                    continue;
                }
                self.module_decls
                    .entry(owner)
                    .or_default()
                    .insert(decl.name.clone(), entry);
                if let Some(root) = self.files[index].crate_root.clone() {
                    self.crate_scope_mut(owner, root)
                        .decls
                        .insert(decl.name.clone(), entry);
                }
                if decl.def.exported {
                    self.local_exports
                        .entry(owner)
                        .or_default()
                        .insert(decl.name.clone(), entry);
                }
                let package = self.package_root(owner);
                let test_in_prod =
                    (decl.def.test || self.tree.is_test(owner)) && !self.tree.is_test(package);
                if decl.package_visible && !test_in_prod {
                    self.package_decls
                        .entry(package)
                        .or_default()
                        .insert(decl.name.clone(), entry);
                    if decl.def.exported && owner != package {
                        self.local_exports
                            .entry(package)
                            .or_default()
                            .insert(decl.name.clone(), entry);
                    }
                }
                if decl.default_export {
                    self.module_default.insert(owner, entry);
                }
            }
            for (local, exported) in &file.export_aliases {
                if let Some(&entry) = self
                    .module_decls
                    .get(&module)
                    .and_then(|decls| decls.get(local))
                {
                    self.local_exports
                        .entry(module)
                        .or_default()
                        .insert(exported.clone(), entry);
                }
            }
        }
        self.module_exports = self.local_exports.clone();
    }

    /// What the crate `root` declares and imports in `module`.
    fn crate_scope_mut(&mut self, module: NodeId, root: String) -> &mut CrateScope {
        let scopes = self.crate_scopes.entry(module).or_default();
        scopes.entry(root).or_default()
    }

    /// The written form of a declared type, in file `file`'s language.
    fn written(&self, file: usize, ty: &ir::Type) -> Option<Written> {
        types::written(self.files[file].language, ty)
    }
}

/// A child module of `parent`, test code when it is new and `test` says so
/// or its name does.
fn add_inline(tree: &mut Tree, parent: NodeId, name: &str, test: bool) -> NodeId {
    let existed = tree.find_child_by_name(parent, name).is_some();
    let node = tree.child(parent, NodeKind::Module, name);
    if !existed && (test || is_test_module(name)) {
        tree.node_mut(node).test = true;
    }
    node
}

fn is_test_module(name: &str) -> bool {
    name == "tests" || name == "test" || name.ends_with("_tests") || name.starts_with("test_")
}
