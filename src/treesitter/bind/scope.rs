//! What a name written in a module names. A module's scope has three
//! layers: what it declares, what it imports (names, modules imported whole,
//! and globs), and the packages of the workspace. Re-exports are followed to
//! a fixpoint, so a chain of `pub use` names the def it starts from.
//!
//! A Java or Kotlin file's imports are its own, not its package's, and they
//! come in the language's order: a name imported alone shadows a class of
//! the file's package, even when it names something outside the workspace,
//! and that class shadows one a star import brings in.

use std::collections::{HashMap, HashSet};

use crate::ir::DefKind;
use crate::language::Language;
use crate::tree::NodeId;
use crate::treesitter::lang::{LanguageFrontend, ResolvedImport};
use crate::treesitter::lowered::{Import, ImportKind, Lowered};

use super::{Binder, CrateScope, Target};

/// Where a name is written: the module, and the file whose own imports it
/// sees.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    pub module: NodeId,
    pub file: usize,
}

/// What one Java or Kotlin file imports.
#[derive(Debug, Default)]
pub(super) struct FileImports {
    /// Names imported alone, by the name code uses for them.
    named: HashMap<String, usize>,
    /// Every name code uses for what it imports alone, whether the
    /// workspace has it or not.
    alone: HashSet<String>,
    /// Members of classes a star import brings in.
    starred: HashMap<String, usize>,
    /// Modules whose exports a star import brings in.
    globs: Vec<NodeId>,
}

/// One import, kept between passes so re-exports can reach a fixpoint.
struct Edge {
    from: NodeId,
    /// The file it binds names in alone, in Java and Kotlin.
    file: Option<usize>,
    target: NodeId,
    binding: Binding,
    reexport: bool,
    /// It names a default export.
    default: bool,
    /// The root file of the Rust crate that writes it.
    crate_root: Option<String>,
}

/// An import of a member of the class `class` of `target`, reached through
/// `path`, or, `glob`, of every member of what `path` reaches. It is bound
/// once types know their members.
pub(super) struct MemberImport {
    from: NodeId,
    file: Option<usize>,
    target: NodeId,
    class: String,
    path: Vec<String>,
    alias: Option<String>,
    glob: bool,
}

enum Binding {
    Named { name: String, alias: Option<String> },
    Default { alias: String },
    Namespace { alias: String },
    Glob,
}

impl Edge {
    fn for_import(
        from: NodeId,
        file: Option<usize>,
        crate_root: Option<&str>,
        import: &Import,
        resolved: ResolvedImport,
    ) -> Option<Self> {
        let ResolvedImport::Module {
            module,
            item_name,
            is_default,
            is_glob,
        } = resolved
        else {
            return None;
        };
        let binding = if is_glob {
            Binding::Glob
        } else if is_default {
            let alias = match &import.kind {
                ImportKind::Default { alias } | ImportKind::Namespace { alias } => alias.clone(),
                ImportKind::Named { name, alias } => alias.clone().unwrap_or_else(|| name.clone()),
                ImportKind::Glob | ImportKind::SideEffect | ImportKind::Include { .. } => {
                    return None;
                }
            };
            Binding::Default { alias }
        } else {
            match (&import.kind, item_name) {
                (ImportKind::Named { name, alias }, Some(resolved)) => Binding::Named {
                    alias: alias
                        .clone()
                        .or_else(|| (*name != resolved).then(|| name.clone())),
                    name: resolved,
                },
                (ImportKind::Named { name, alias }, None) => Binding::Namespace {
                    alias: alias.clone().unwrap_or_else(|| name.clone()),
                },
                (ImportKind::Default { alias }, _) => Binding::Default {
                    alias: alias.clone(),
                },
                (ImportKind::Namespace { alias }, Some(resolved)) => Binding::Named {
                    alias: (*alias != resolved).then(|| alias.clone()),
                    name: resolved,
                },
                (ImportKind::Namespace { alias }, None) => Binding::Namespace {
                    alias: alias.clone(),
                },
                (ImportKind::Glob, _) => Binding::Glob,
                (ImportKind::SideEffect | ImportKind::Include { .. }, _) => return None,
            }
        };
        Some(Self {
            from,
            file,
            target: module,
            binding,
            reexport: import.reexport,
            default: is_default,
            crate_root: crate_root.map(str::to_owned),
        })
    }
}

impl Binder {
    /// Follow every import through its file's frontend, then re-exports to a
    /// fixpoint, then bind what each module imports.
    pub(super) fn resolve_imports(
        &mut self,
        files: &[Lowered],
        frontends: &[&dyn LanguageFrontend],
    ) {
        let mut edges = Vec::new();
        let mut includes = Vec::new();
        let mut unbound = Vec::new();
        for (index, file) in files.iter().enumerate() {
            let Some(discovered) = self.files[index].discovered else {
                continue;
            };
            let found = &self.layout.files[discovered];
            let Some(frontend) = frontends
                .iter()
                .find(|frontend| frontend.language() == found.language)
            else {
                continue;
            };
            let own = matches!(file.language, Language::Java | Language::Kotlin).then_some(index);
            for import in &file.imports {
                if own.is_some()
                    && let ImportKind::Named { name, alias } = &import.kind
                {
                    let key = alias.as_ref().unwrap_or(name).clone();
                    self.files[index].imports.alone.insert(key);
                }
                let from = self.scope_of(index, import.scope);
                let Some(resolved) = frontend.bind_import(&self.layout, found, from, import) else {
                    unbound.push((*frontend, discovered, index, from, own, import));
                    continue;
                };
                if let ResolvedImport::File { path, position } = resolved {
                    includes.push((index, position, path));
                    continue;
                }
                if let ResolvedImport::Member {
                    module,
                    class,
                    path,
                    is_glob,
                } = resolved
                {
                    let alias = match &import.kind {
                        ImportKind::Named { alias, .. } => alias.clone(),
                        _ => None,
                    };
                    self.member_imports.push(MemberImport {
                        from,
                        file: own,
                        target: module,
                        class,
                        path,
                        alias,
                        glob: is_glob,
                    });
                    continue;
                }
                let crate_root = self.files[index].crate_root.as_deref();
                edges.extend(Edge::for_import(from, own, crate_root, import, resolved));
            }
        }
        self.follow_reexports(&edges);
        self.bind_imports(&edges);

        // A path may cross a name another import binds, which is known only
        // once imports are bound. Each round binds what the last one made
        // reachable, so a chain of aliases of any length ends bound, and a
        // round that binds nothing more, as in a cycle, ends the walk.
        loop {
            let before = edges.len();
            unbound.retain(|&(frontend, file, index, from, own, import)| {
                let place = Place {
                    module: from,
                    file: index,
                };
                let through = |module, name: &str| self.module_through(place, module, name);
                let resolved = frontend.bind_import_through(
                    &self.layout,
                    &self.layout.files[file],
                    from,
                    import,
                    &through,
                );
                let crate_root = self.files[index].crate_root.as_deref();
                let edge = resolved
                    .and_then(|resolved| Edge::for_import(from, own, crate_root, import, resolved));
                let bound = edge.is_some();
                edges.extend(edge);
                !bound
            });
            if edges.len() == before {
                break;
            }
            self.follow_reexports(&edges);
            self.bind_imports(&edges);
        }
        self.bind_includes(files, includes);
    }

    fn bind_includes(&mut self, files: &[Lowered], edges: Vec<(usize, usize, String)>) {
        let paths: HashMap<_, _> = files
            .iter()
            .enumerate()
            .filter(|(_, file)| file.language == Language::Cpp)
            .map(|(i, file)| (file.path.as_str(), i))
            .collect();
        let mut includes = HashMap::<usize, Vec<_>>::new();
        for (from, position, path) in edges {
            if let Some(&target) = paths.get(path.as_str()) {
                includes.entry(from).or_default().push((position, target));
            }
        }
        for &i in paths.values() {
            // Visit direct includes in source order. The first path to a header
            // determines when that header and its transitive includes are visible.
            let mut visible = HashMap::from([(i, 0)]);
            for &(position, header) in includes.get(&i).into_iter().flatten() {
                let mut pending = vec![header];
                while let Some(file) = pending.pop() {
                    if let std::collections::hash_map::Entry::Vacant(slot) = visible.entry(file) {
                        slot.insert(position);
                        if let Some(headers) = includes.get(&file) {
                            pending.extend(headers.iter().map(|&(_, header)| header));
                        }
                    }
                }
            }
            self.cpp_visible.insert(i, visible);
        }
    }

    /// The module `name` reaches in `module`, for a path written at `place`:
    /// what `module` exports, or, when `place` is inside `module`, what it
    /// imports privately too, as Rust lets a child module write
    /// `use crate::parts::Holder` through its crate's private `use`.
    fn module_through(&self, place: Place, module: NodeId, name: &str) -> Option<NodeId> {
        if let Some(entry) = self.exported(module, name, false) {
            return self.entries[entry].module;
        }
        if !self.tree.is_within(place.module, module) {
            return None;
        }
        match self.lookup_through(place, module, name)? {
            Target::Module(node) => Some(node),
            Target::Entry(entry) => self.entries[entry].module,
        }
    }

    /// Re-export names to the def they start from, a bounded number of
    /// rounds so that no chain loops forever.
    fn follow_reexports(&mut self, edges: &[Edge]) {
        let base_exports: HashMap<NodeId, HashMap<String, usize>> = self
            .modules
            .iter()
            .filter(|(_, scope)| !scope.local_exports.is_empty())
            .map(|(&id, scope)| (id, scope.local_exports.clone()))
            .collect();
        let base_defaults: HashMap<NodeId, usize> = self
            .modules
            .iter()
            .filter_map(|(&id, scope)| scope.default_export.map(|entry| (id, entry)))
            .collect();
        for _ in 0..16 {
            let mut exports = base_exports.clone();
            let mut defaults = base_defaults.clone();
            for edge in edges.iter().filter(|edge| edge.reexport) {
                match &edge.binding {
                    Binding::Named { name, alias } => {
                        if let Some(entry) = self.exported(edge.target, name, edge.default) {
                            let exported = alias.clone().unwrap_or_else(|| name.clone());
                            exports
                                .entry(edge.from)
                                .or_default()
                                .insert(exported, entry);
                        }
                    }
                    Binding::Default { alias } => {
                        if let Some(entry) = self.module(edge.target).and_then(|s| s.default_export)
                        {
                            defaults.insert(edge.from, entry);
                            exports
                                .entry(edge.from)
                                .or_default()
                                .entry(alias.clone())
                                .or_insert(entry);
                        }
                    }
                    Binding::Glob => {
                        if let Some(source) = self.module(edge.target).map(|s| &s.exports) {
                            let destination = exports.entry(edge.from).or_default();
                            for (name, entry) in source {
                                destination.entry(name.clone()).or_insert(*entry);
                            }
                        }
                    }
                    Binding::Namespace { alias } => {
                        if let Some(entry) = self.module(edge.target).and_then(|s| s.entry) {
                            exports
                                .entry(edge.from)
                                .or_default()
                                .insert(alias.clone(), entry);
                        }
                    }
                }
            }
            let mut converged = true;
            for (&id, scope) in &self.modules {
                let next_exp = exports.get(&id);
                let exp_same = match next_exp {
                    Some(map) => *map == scope.exports,
                    None => scope.exports.is_empty(),
                };
                if !exp_same || defaults.get(&id).copied() != scope.default_export {
                    converged = false;
                    break;
                }
            }
            if converged {
                for &id in exports.keys().chain(defaults.keys()) {
                    if !self.modules.contains_key(&id) {
                        converged = false;
                        break;
                    }
                }
            }
            for scope in self.modules.values_mut() {
                scope.exports.clear();
                scope.default_export = None;
            }
            for (id, map) in exports {
                self.module_mut(id).exports = map;
            }
            for (id, entry) in defaults {
                self.module_mut(id).default_export = Some(entry);
            }
            if converged {
                break;
            }
        }
    }

    /// Bind the names code in each module can write: named and default
    /// imports as defs, namespaces as modules, globs as scopes. Named imports
    /// run to a fixpoint, so a module can `use super::Name` for what its
    /// parent declares or imports privately.
    fn bind_imports(&mut self, edges: &[Edge]) {
        for edge in edges {
            match &edge.binding {
                Binding::Default { alias } => {
                    if let Some(entry) = self.module(edge.target).and_then(|s| s.default_export) {
                        self.module_mut(edge.from)
                            .imports
                            .insert(alias.clone(), entry);
                    }
                }
                Binding::Namespace { alias } => {
                    self.module_mut(edge.from)
                        .namespaces
                        .insert(alias.clone(), edge.target);
                    if let Some(scope) = self.edge_scope_mut(edge) {
                        scope.namespaces.insert(alias.clone(), edge.target);
                    }
                }
                Binding::Glob => {
                    let globs = match edge.file {
                        Some(file) => &mut self.files[file].imports.globs,
                        None => &mut self.module_mut(edge.from).globs,
                    };
                    if !globs.contains(&edge.target) {
                        globs.push(edge.target);
                    }
                    if let Some(scope) = self.edge_scope_mut(edge)
                        && !scope.globs.contains(&edge.target)
                    {
                        scope.globs.push(edge.target);
                    }
                }
                Binding::Named { .. } => {}
            }
        }
        for _ in 0..8 {
            let mut changed = false;
            for edge in edges {
                let Binding::Named { name, alias } = &edge.binding else {
                    continue;
                };
                let crate_root = edge.crate_root.as_deref();
                let Some(entry) =
                    self.visible(edge.from, edge.target, name, edge.default, crate_root)
                else {
                    continue;
                };
                let key = alias.clone().unwrap_or_else(|| name.clone());
                if let Some(scope) = self.edge_scope_mut(edge)
                    && scope.items.get(&key) != Some(&entry)
                {
                    scope.items.insert(key.clone(), entry);
                    changed = true;
                }
                let imports = self.named_imports(edge.from, edge.file);
                if imports.get(&key) != Some(&entry) {
                    imports.insert(key, entry);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Bind each import of a member of a class: the member `path` reaches,
    /// or, for a glob, every member of it. Kotlin reaches a companion's
    /// members through the companion's name, `Channel.Factory.CONFLATED`,
    /// and they are the class's own, so a name the class does not have is
    /// passed over on the way.
    pub(super) fn bind_member_imports(&mut self) {
        for import in std::mem::take(&mut self.member_imports) {
            let Some(mut entry) =
                self.visible(import.from, import.target, &import.class, false, None)
            else {
                continue;
            };
            let mut found = true;
            for (at, segment) in import.path.iter().enumerate() {
                match self.member_any(entry, segment) {
                    Some(member) => entry = member,
                    None if at + 1 < import.path.len() => {}
                    None => found = false,
                }
            }
            if !found {
                continue;
            }
            if !import.glob {
                let key = import
                    .alias
                    .or_else(|| import.path.last().cloned())
                    .unwrap_or(import.class);
                self.named_imports(import.from, import.file)
                    .insert(key, entry);
                continue;
            }
            let imports = match import.file {
                Some(file) => &mut self.files[file].imports.starred,
                None => &mut self.modules.entry(import.from).or_default().imports,
            };
            for members in [&self.type_fields, &self.type_methods, &self.type_variants] {
                for (name, &member) in members.get(&entry).into_iter().flatten() {
                    imports.entry(name.clone()).or_insert(member);
                }
            }
        }
    }

    /// The names imported alone into the file `file`, in Java and Kotlin,
    /// or else into the module `from`.
    fn named_imports(&mut self, from: NodeId, file: Option<usize>) -> &mut HashMap<String, usize> {
        match file {
            Some(file) => &mut self.files[file].imports.named,
            None => &mut self.module_mut(from).imports,
        }
    }

    /// What `name` is imported as at `place`: by an import of its own file,
    /// or else of its module, a name imported alone before a star import's.
    pub(super) fn imported(&self, place: Place, name: &str) -> Option<usize> {
        self.imported_alone(place, name)
            .or_else(|| self.files[place.file].imports.starred.get(name).copied())
    }

    /// What `name` is imported as alone at `place`: by an import of its own
    /// file, or else of its module.
    pub(super) fn imported_alone(&self, place: Place, name: &str) -> Option<usize> {
        self.files[place.file]
            .imports
            .named
            .get(name)
            .or_else(|| {
                self.module(place.module)
                    .and_then(|scope| scope.imports.get(name))
            })
            .copied()
    }

    /// The modules star imports put in scope at `place`: its file's, then
    /// its module's.
    pub(super) fn globs(&self, place: Place) -> impl Iterator<Item = NodeId> + '_ {
        let module = self
            .module(place.module)
            .into_iter()
            .flat_map(|scope| scope.globs.iter());
        self.files[place.file]
            .imports
            .globs
            .iter()
            .chain(module)
            .copied()
    }

    /// What `edge`'s crate declares and imports in the module that holds `edge`.
    fn edge_scope_mut(&mut self, edge: &Edge) -> Option<&mut CrateScope> {
        let root = edge.crate_root.clone()?;
        Some(self.crate_scope_mut(edge.from, root))
    }

    /// What the crate `root` declares and imports in `module`.
    fn crate_scope(&self, module: NodeId, root: &str) -> Option<&CrateScope> {
        self.crate_scopes.get(&module)?.get(root)
    }

    /// A def of `target` that code in `from` can name: an exported one, or
    /// any it declares or imports when `target` is around `from`. Code of the
    /// Rust crate `crate_root` sees only what that crate declares and imports.
    fn visible(
        &self,
        from: NodeId,
        target: NodeId,
        name: &str,
        default: bool,
        crate_root: Option<&str>,
    ) -> Option<usize> {
        self.exported(target, name, default).or_else(|| {
            if !self.tree.is_within(from, target) {
                return None;
            }
            let imports = match crate_root {
                Some(root) => self.crate_scope(target, root).map(|scope| &scope.items),
                None => self.module(target).map(|scope| &scope.imports),
            };
            self.declared(target, name, crate_root)
                .or_else(|| imports?.get(name).copied())
        })
    }

    /// What `module` declares as `name`, as code of the Rust crate
    /// `crate_root` sees it: a child module, or what that crate declares
    /// there, so not a declaration another crate root of the package writes
    /// on the node they share, such as a bench's `fn server` beside the
    /// library's `mod server`.
    fn declared(&self, module: NodeId, name: &str, crate_root: Option<&str>) -> Option<usize> {
        let any = self.module(module)?.decls.get(name).copied();
        let Some(root) = crate_root else {
            return any;
        };
        self.crate_scope(module, root)
            .and_then(|scope| scope.decls.get(name).copied())
            .or_else(|| any.filter(|&entry| self.entries[entry].is_module()))
    }

    fn exported(&self, module: NodeId, name: &str, default: bool) -> Option<usize> {
        let scope = self.module(module)?;
        if default || name == "default" {
            return scope.default_export;
        }
        scope.exports.get(name).copied()
    }

    /// The def a path written at `place` names. A path that ends at a
    /// module names the module. A Java or Kotlin path whose first name code
    /// at `place` does not see may start with a package, written instead of
    /// an import; a type or an import of that name hides the package, and a
    /// name alone is no package.
    pub(super) fn resolve_path(&self, place: Place, segments: &[String]) -> Option<usize> {
        self.resolve_scoped(place, segments).or_else(|| {
            let first = segments.first()?;
            (segments.len() > 1 && !self.sees(place, first))
                .then(|| self.resolve_qualified(place, segments))
                .flatten()
        })
    }

    /// The def a path names whose first segment is in scope at `place`.
    fn resolve_scoped(&self, place: Place, segments: &[String]) -> Option<usize> {
        let (first, rest) = segments.split_first()?;
        let mut target = self.lookup_name(place, first)?;
        let mut entry = match target {
            Target::Module(_) => None,
            Target::Entry(entry) => Some(entry),
        };
        // A path that names a package, as an integration test names its
        // library, comes into it from another crate, though the two share
        // the package's node.
        let place = match target {
            Target::Module(node) if self.package_names.get(first) == Some(&node) => Place {
                module: self.tree.root(),
                ..place
            },
            _ => place,
        };
        for segment in rest {
            // A module reached as a def is looked into as the module, through
            // what the path's crate sees of it.
            if let Some(node) = entry.and_then(|current| self.entries[current].module) {
                target = Target::Module(node);
                entry = None;
            }
            match entry {
                None => {
                    let Target::Module(node) = target else {
                        return None;
                    };
                    let relative = match segment.as_str() {
                        "super" => self.tree.parent(node).map(Target::Module),
                        "self" => Some(Target::Module(node)),
                        "crate" => Some(Target::Module(self.package_root(node))),
                        _ => None,
                    };
                    if let Some(next) = relative {
                        target = next;
                        continue;
                    }
                    match self.lookup_through(place, node, segment)? {
                        Target::Module(next) => {
                            target = Target::Module(next);
                            entry = None;
                        }
                        Target::Entry(next) => entry = Some(next),
                    }
                }
                Some(current) => entry = Some(self.member_any(current, segment)?),
            }
        }
        match entry {
            Some(entry) => Some(entry),
            None => match target {
                Target::Module(node) => self.module(node).and_then(|scope| scope.entry),
                Target::Entry(_) => None,
            },
        }
    }

    /// The def a Java or Kotlin path written with its package names, as
    /// `p.a.Queue.LIMIT` does: the longest start of the path that is a
    /// package of a Java or Kotlin build, what that package declares next,
    /// and that def's members. A path of package names alone names the
    /// package. Of the builds that hold the package and declare the next
    /// segment, the build of `place` wins, else the only other one, as an
    /// import chooses; of several other builds none wins, and the path
    /// names nothing.
    pub(super) fn resolve_qualified(&self, place: Place, segments: &[String]) -> Option<usize> {
        let module = place.module;
        if !matches!(
            self.tree.node(module).language,
            Some(Language::Java | Language::Kotlin)
        ) {
            return None;
        }
        let own = self.package_root(module);
        let builds = self.package_names.values().copied().filter(|&build| {
            matches!(
                self.tree.node(build).language,
                Some(Language::Java | Language::Kotlin)
            )
        });
        for split in (1..=segments.len()).rev() {
            let (package, rest) = segments.split_at(split);
            let found: Vec<(NodeId, usize)> = builds
                .clone()
                .filter_map(|build| {
                    let package = package.iter().try_fold(build, |module, segment| {
                        self.tree.find_child_by_name(module, segment)
                    })?;
                    let scope = self.module(package)?;
                    let entry = match rest.first() {
                        Some(name) => *scope.decls.get(name)?,
                        None => scope.entry?,
                    };
                    Some((build, entry))
                })
                .collect();
            let entry = match (found.iter().find(|&&(build, _)| build == own), &found[..]) {
                (Some(&(_, entry)), _) | (None, &[(_, entry)]) => entry,
                (None, []) => continue,
                (None, _) => return None,
            };
            return rest
                .iter()
                .skip(1)
                .try_fold(entry, |entry, member| self.member_any(entry, member));
        }
        None
    }

    /// A single name as code at `place` sees it: what its file imports
    /// alone, which is nothing of the workspace when the import names
    /// something outside it, what its module declares, imports, holds and
    /// globs, what its file's star imports bring in, or a package of the
    /// workspace.
    fn lookup_name(&self, place: Place, name: &str) -> Option<Target> {
        let module = place.module;
        match name {
            "crate" => return Some(Target::Module(self.package_root(module))),
            "self" => return Some(Target::Module(module)),
            "super" => return self.tree.parent(module).map(Target::Module),
            _ => {}
        }
        let file = &self.files[place.file].imports;
        if let Some(&entry) = file.named.get(name) {
            return Some(Target::Entry(entry));
        }
        // What the file imports alone from outside the workspace is nothing
        // of it, though its package or a star import has the name.
        if file.alone.contains(name) {
            return None;
        }
        if let Some(target) = self.lookup_through(place, module, name) {
            return Some(target);
        }
        let starred = file.starred.get(name).copied().or_else(|| {
            file.globs
                .iter()
                .find_map(|&glob| self.module(glob)?.exports.get(name).copied())
        });
        if let Some(entry) = starred {
            return Some(Target::Entry(entry));
        }
        if self.tree.node(module).language == Some(Language::Swift)
            && let Some(&entry) = self
                .module(self.package_root(module))
                .and_then(|scope| scope.package_decls.get(name))
        {
            return Some(Target::Entry(entry));
        }
        self.package_names
            .get(name)
            .map(|&node| Target::Module(node))
    }

    /// Whether code at `place` sees `name` as something other than a
    /// package of the workspace: what its file imports alone, found in the
    /// workspace or not, what its module declares, imports, holds and
    /// globs, or what its file's star imports bring in. Its module is read
    /// as `lookup_name` reads it, through what the crate of a Rust file sees.
    pub(super) fn sees(&self, place: Place, name: &str) -> bool {
        let file = &self.files[place.file].imports;
        file.alone.contains(name)
            || file.named.contains_key(name)
            || self.lookup_through(place, place.module, name).is_some()
            || file.starred.contains_key(name)
            || file.globs.iter().any(|&glob| {
                self.module(glob)
                    .is_some_and(|scope| scope.exports.contains_key(name))
            })
    }

    /// A name in one module only, not in those around it.
    pub(super) fn lookup_direct(&self, module: NodeId, name: &str) -> Option<Target> {
        if let Some(scope) = self.module(module) {
            if let Some(&node) = scope.namespaces.get(name) {
                return Some(Target::Module(node));
            }
            if let Some(&entry) = scope.decls.get(name) {
                return Some(Target::Entry(entry));
            }
            if let Some(&entry) = scope.imports.get(name) {
                return Some(Target::Entry(entry));
            }
        }
        if let Some(node) = self.tree.find_child_by_name(module, name) {
            return Some(Target::Module(node));
        }
        let swift_test =
            self.tree.node(module).language == Some(Language::Swift) && self.tree.is_test(module);
        for &glob in self
            .module(module)
            .map(|scope| scope.globs.as_slice())
            .unwrap_or(&[])
        {
            if let Some(scope) = self.module(glob) {
                if let Some(&entry) = scope.exports.get(name) {
                    return Some(Target::Entry(entry));
                }
                if swift_test && let Some(&entry) = scope.package_decls.get(name) {
                    return Some(Target::Entry(entry));
                }
            }
        }
        None
    }

    /// A name in `module`, for code written at `place`. In Rust, where a
    /// package's crate roots share its node, the code's crate sees what it
    /// declares and imports there, and other crates' modules show it only
    /// child modules and what they export: a private `use` is seen from
    /// inside its module, by the crate that writes it.
    fn lookup_through(&self, place: Place, module: NodeId, name: &str) -> Option<Target> {
        let Some(root) = self.files[place.file].crate_root.as_deref() else {
            return self.lookup_direct(module, name);
        };
        let exported = || self.module(module)?.exports.get(name).copied();
        if !self.tree.is_within(place.module, module) {
            let entry = self.declared(module, name, Some(root)).or_else(exported);
            return entry.map(Target::Entry).or_else(|| {
                self.tree
                    .find_child_by_name(module, name)
                    .map(Target::Module)
            });
        }
        let scope = self.crate_scope(module, root);
        if let Some(&node) = scope.and_then(|scope| scope.namespaces.get(name)) {
            return Some(Target::Module(node));
        }
        let entry = self
            .declared(module, name, Some(root))
            .or_else(|| scope?.items.get(name).copied());
        if let Some(entry) = entry {
            return Some(Target::Entry(entry));
        }
        if let Some(node) = self.tree.find_child_by_name(module, name) {
            return Some(Target::Module(node));
        }
        // Another crate's module that this crate's tree runs through, as an
        // integration test's `mod read` does the library's, still shows what
        // it exports.
        let globs = scope.map_or(&[][..], |scope| scope.globs.as_slice());
        globs
            .iter()
            .find_map(|&glob| self.module(glob)?.exports.get(name).copied())
            .or_else(exported)
            .map(Target::Entry)
    }

    pub(super) fn package_root(&self, module: NodeId) -> NodeId {
        self.tree
            .package_of(module)
            .unwrap_or_else(|| self.tree.root())
    }

    pub(super) fn member_any(&self, entry: usize, name: &str) -> Option<usize> {
        let current = &self.entries[entry];
        if current.is_module() {
            let module = current.module?;
            return match self.lookup_direct(module, name)? {
                Target::Entry(found) => Some(found),
                Target::Module(child) => self.module(child).and_then(|scope| scope.entry),
            };
        }
        if current.kind != DefKind::Type {
            return None;
        }
        let find = |members: &std::collections::HashMap<
            usize,
            std::collections::HashMap<String, usize>,
        >| {
            members
                .get(&entry)
                .and_then(|members| members.get(name))
                .copied()
        };
        find(&self.type_variants)
            .or_else(|| find(&self.type_methods))
            .or_else(|| find(&self.type_fields))
    }

    /// Resolve a Swift nested type or static constant starting from `start_ty`
    /// (or any enclosing `DefKind::Type`), walking remaining path segments.
    pub(super) fn resolve_nested_from(
        &self,
        start_ty: usize,
        segments: &[String],
    ) -> Option<usize> {
        let (first, rest) = segments.split_first()?;
        let mut enclosing = Some(start_ty);
        let mut hit = None;
        for _ in 0..16 {
            let Some(ty) = enclosing else { break };
            if let Some(&member) = self.type_methods.get(&ty).and_then(|m| m.get(first))
                && matches!(self.entries[member].kind, DefKind::Type | DefKind::Constant)
            {
                hit = Some(member);
                break;
            }
            enclosing = self.entries[ty]
                .parent
                .filter(|&parent| self.entries[parent].kind == DefKind::Type);
        }
        let mut current = hit?;
        for segment in rest {
            current = self.member_any(current, segment)?;
        }
        Some(current)
    }

    /// A member named through a module imported whole or a module's path.
    pub(super) fn module_member(&self, module: NodeId, member: &str) -> Option<usize> {
        if let Some(scope) = self.module(module) {
            if let Some(&entry) = scope.exports.get(member) {
                return Some(entry);
            }
            if self.tree.node(module).language == Some(Language::Swift)
                && let Some(&entry) = scope.package_decls.get(member)
            {
                return Some(entry);
            }
            if member == "default"
                && let Some(entry) = scope.default_export
            {
                return Some(entry);
            }
        }
        match self.lookup_direct(module, member)? {
            Target::Entry(entry) => Some(entry),
            Target::Module(node) => self.module(node).and_then(|scope| scope.entry),
        }
    }
}
