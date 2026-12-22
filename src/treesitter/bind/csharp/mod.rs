//! C# names. A name is looked up in the types around the code, with what they
//! extend, then in each namespace around it from the innermost out, then in the
//! namespaces its file or its project uses. A namespace may be written in
//! several projects: code sees its own project and those that one refers to.
//!
//! The parts of a `partial` type are one def, and `Result` and `Result<T>` are
//! two types. `body` binds code by the types of its values.

mod body;
mod held;

use std::collections::{HashMap, HashSet};

use super::Binder;
use super::overload::Overload;
use crate::ir::{self, DefKind};
use crate::language::Language;
use crate::tree::NodeId;
use crate::treesitter::lowered::{ImportKind, Lowered, Scope, asks};

use held::Held;

/// What binding knows of the C# code of the workspace.
#[derive(Default)]
pub(super) struct Names {
    /// The types written straight in each namespace, by the namespace's whole
    /// name and then their own.
    types: HashMap<String, HashMap<String, Vec<usize>>>,
    /// The whole name of every namespace, and of those around it.
    namespaces: HashSet<String>,
    /// By the file's place among the workspace's.
    files: HashMap<usize, FileNames>,
    /// How many type parameters each type takes, when it takes any.
    arities: HashMap<usize, usize>,
    interfaces: HashSet<usize>,
    /// The fields a record is deconstructed into.
    components: HashMap<usize, Vec<usize>>,
    members: HashMap<usize, Member>,
    /// Extension methods, by name.
    extensions: HashMap<String, Vec<Extension>>,
    /// The name of every member of a type, once there are extensions.
    member_names: HashSet<String>,
}

/// What one file's code names things by.
#[derive(Default)]
struct FileNames {
    /// The namespace of the file's own module, then of each inline one.
    namespaces: Vec<String>,
    /// `using Ring = Shop.Core.Ring;`, by the name it gives.
    aliases: HashMap<String, Vec<String>>,
    usings: Vec<String>,
    /// The types whose static members `using static` brings in.
    statics: Vec<usize>,
}

/// What using a member of a type gives.
struct Member {
    /// What it holds, or returns.
    held: Option<Held>,
    /// What each parameter a call gives takes.
    params: Vec<Option<Held>>,
    /// What a lambda given for each parameter takes.
    lambdas: Vec<Option<Vec<Option<Held>>>>,
    instance: bool,
}

struct Extension {
    entry: usize,
    namespace: String,
    /// What it is called on, when that is of the workspace.
    on: Option<Held>,
    /// It is called on a value of any type: `this T value`.
    any: bool,
    takes: Overload,
}

/// Where a name is written.
#[derive(Debug, Clone, Copy)]
struct At<'a> {
    file: usize,
    namespace: &'a str,
    /// The type around it.
    class: Option<usize>,
}

/// The namespace around `namespace`, the global one around the outermost.
fn around(namespace: &str) -> Option<&str> {
    if namespace.is_empty() {
        return None;
    }
    Some(namespace.rsplit_once('.').map_or("", |(outer, _)| outer))
}

fn join(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_owned()
    } else {
        format!("{namespace}.{name}")
    }
}

/// Whether code in `inner` is in the namespace `outer`.
fn is_within(inner: &str, outer: &str) -> bool {
    outer.is_empty()
        || inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

impl Binder {
    /// Make each `partial` type one entry, and enter every type and `using`
    /// under its namespace.
    pub(super) fn index_csharp(&mut self, files: &[Lowered]) {
        let ours: Vec<usize> = (0..files.len())
            .filter(|&index| files[index].language == Language::CSharp)
            .collect();
        if ours.is_empty() {
            return;
        }
        self.join_parts(files, &ours);
        let mut shared: HashMap<NodeId, FileNames> = HashMap::new();
        for &index in &ours {
            let file = &files[index];
            let mut names = FileNames {
                namespaces: std::iter::once(&file.csharp.namespace)
                    .chain(file.inline_modules.iter().map(|module| &module.name))
                    .cloned()
                    .collect(),
                ..FileNames::default()
            };
            for namespace in &names.namespaces {
                let mut current = Some(namespace.as_str()).filter(|name| !name.is_empty());
                while let Some(name) = current {
                    if !self.csharp.namespaces.insert(name.to_owned()) {
                        break;
                    }
                    current = around(name).filter(|name| !name.is_empty());
                }
            }
            for (at, decl) in file.decls.iter().enumerate() {
                if decl.def.kind != DefKind::Type {
                    continue;
                }
                let entry = self.files[index].decls[at];
                let known = file.csharp.decls[at];
                if known.arity > 0 {
                    self.csharp.arities.insert(entry, known.arity);
                }
                if known.interface {
                    self.csharp.interfaces.insert(entry);
                }
                if decl.parent.is_none() {
                    let namespace = &names.namespaces[scope_index(decl.scope)];
                    let named = self
                        .csharp
                        .types
                        .entry(namespace.clone())
                        .or_default()
                        .entry(decl.name.clone())
                        .or_default();
                    if !named.contains(&entry) {
                        named.push(entry);
                    }
                }
            }
            let package = self.package_root(self.files[index].module);
            for import in &file.imports {
                let into = if import.reexport {
                    shared.entry(package).or_default()
                } else {
                    &mut names
                };
                match &import.kind {
                    ImportKind::Named { name, alias } => {
                        let mut path = import.path.clone();
                        path.push(name.clone());
                        into.aliases
                            .insert(alias.clone().unwrap_or_else(|| name.clone()), path);
                    }
                    _ => into.usings.push(import.path.join(".")),
                }
            }
            self.csharp.files.insert(index, names);
        }
        for &index in &ours {
            let package = self.package_root(self.files[index].module);
            let Some(mut names) = self.csharp.files.remove(&index) else {
                continue;
            };
            if let Some(shared) = shared.get(&package) {
                names.usings.extend(shared.usings.iter().cloned());
                for (name, path) in &shared.aliases {
                    let known = names.aliases.entry(name.clone());
                    known.or_insert_with(|| path.clone());
                }
            }
            if let Some(project) = self.layout.csharp_projects.get(&package) {
                names.usings.extend(project.usings.iter().cloned());
            }
            // `using Queue;` in `namespace Shop` may be `Shop.Queue`.
            for using in &mut names.usings {
                let whole = names.namespaces.iter().find_map(|namespace| {
                    std::iter::successors(Some(namespace.as_str()), |inner| around(inner))
                        .map(|outer| join(outer, using))
                        .find(|whole| self.csharp.namespaces.contains(whole))
                });
                if let Some(whole) = whole {
                    *using = whole;
                }
            }
            self.csharp.files.insert(index, names);
        }
    }

    /// Give every part of a `partial` type or method the entry of one of them:
    /// a method's with a body, or a type's in the file named for it, or else
    /// the first.
    fn join_parts(&mut self, files: &[Lowered], ours: &[usize]) {
        let mut parts: HashMap<(NodeId, String), Vec<(usize, usize)>> = HashMap::new();
        for &index in ours {
            let file = &files[index];
            // How each declaration is told from others of its module.
            let mut paths: Vec<String> = Vec::with_capacity(file.decls.len());
            for (at, decl) in file.decls.iter().enumerate() {
                let known = file.csharp.decls[at];
                let mut path = decl
                    .parent
                    .map(|parent| format!("{}.", paths[parent]))
                    .unwrap_or_default();
                path.push_str(&decl.name);
                if known.arity > 0 {
                    path.push_str(&format!("`{}", known.arity));
                }
                if decl.def.kind == DefKind::Function {
                    let types: Vec<&str> = decl
                        .def
                        .params
                        .iter()
                        .filter_map(|param| param.ty.as_ref())
                        .map(|ty| ty.name.as_str())
                        .collect();
                    path.push_str(&format!("({})", types.join(",")));
                }
                if known.partial {
                    let module = self.entries[self.files[index].decls[at]].owner;
                    let parts = parts.entry((module, path.clone())).or_default();
                    parts.push((index, at));
                }
                paths.push(path);
            }
        }
        for parts in parts.into_values().filter(|parts| parts.len() > 1) {
            let main = parts
                .iter()
                .copied()
                .find(|&(file, at)| {
                    let decl = &files[file].decls[at];
                    if decl.def.kind == DefKind::Function {
                        return decl.def.body.is_some();
                    }
                    let name = files[file].path.rsplit('/').next().unwrap_or_default();
                    name.strip_suffix(".cs") == Some(decl.name.as_str())
                })
                .unwrap_or(parts[0]);
            let entry = self.files[main.0].decls[main.1];
            for (file, at) in parts {
                let part = std::mem::replace(&mut self.files[file].decls[at], entry);
                if part != entry {
                    self.redeclarations.insert(part, entry);
                }
            }
        }
    }

    /// What each type extends, what each member holds and takes, and the
    /// extension methods, once types know their members.
    pub(super) fn bind_csharp_types(&mut self, files: &[Lowered]) {
        let mut ours: Vec<usize> = self.csharp.files.keys().copied().collect();
        ours.sort_unstable();
        for &index in &ours {
            let at = self.csharp_at(index, Scope::File, None);
            // A `using` that names a type is `using static`.
            let statics: Vec<usize> = self.csharp.files[&index]
                .usings
                .iter()
                .filter(|using| !self.csharp.namespaces.contains(using.as_str()))
                .filter_map(|using| {
                    let path: Vec<&str> = using.split('.').collect();
                    self.csharp_type(at, &path, None)
                })
                .collect();
            if let Some(names) = self.csharp.files.get_mut(&index) {
                names.statics = statics;
            }
        }
        for &index in &ours {
            for (at, decl) in files[index].decls.iter().enumerate() {
                if decl.supertypes.is_empty() {
                    continue;
                }
                let entry = self.files[index].decls[at];
                let place = self.csharp_at(index, decl.scope, self.entries[entry].parent);
                let found: Vec<usize> = decl
                    .supertypes
                    .iter()
                    .filter_map(|ty| self.csharp_named(place, ty))
                    .filter(|&supertype| supertype != entry)
                    .collect();
                self.supertypes.entry(entry).or_default().extend(found);
            }
        }
        for &index in &ours {
            for (at, decl) in files[index].decls.iter().enumerate() {
                let entry = self.files[index].decls[at];
                let class = self.entries[entry].parent;
                if decl.def.kind == DefKind::Type || self.entries[entry].decl != Some((index, at)) {
                    continue;
                }
                let place = self.csharp_at(index, decl.scope, class);
                let given = decl.def.params.iter().filter(|param| !param.receiver);
                let types = given.map(|param| param.ty.as_ref());
                let member = Member {
                    held: match decl.def.kind {
                        DefKind::Variant => class.map(Held::One),
                        _ => decl.def.ty.as_ref().and_then(|ty| self.held(place, ty)),
                    },
                    params: types
                        .clone()
                        .map(|ty| ty.and_then(|ty| self.held(place, ty)))
                        .collect(),
                    lambdas: types
                        .map(|ty| ty.and_then(|ty| self.lambda_takes(place, ty)))
                        .collect(),
                    instance: decl.def.kind == DefKind::Field
                        || decl.def.params.first().is_some_and(|param| param.receiver),
                };
                if files[index].csharp.decls[at].extension
                    && let Some(ty) = decl.def.params.first().and_then(|param| param.ty.as_ref())
                {
                    let extension = Extension {
                        entry,
                        namespace: place.namespace.to_owned(),
                        on: member.params[0].clone(),
                        any: ty.name == "object"
                            || (ty.form.is_none()
                                && !asks(ty.symbol.as_ref())
                                && ty.name.starts_with(char::is_uppercase)),
                        takes: Overload::of(entry, decl),
                    };
                    let named = self.csharp.extensions.entry(decl.name.clone());
                    named.or_default().push(extension);
                }
                if files[index].csharp.decls[at].component
                    && let Some(class) = class
                {
                    self.csharp.components.entry(class).or_default().push(entry);
                }
                self.csharp.members.insert(entry, member);
            }
        }
        if !self.csharp.extensions.is_empty() {
            self.csharp.member_names = self
                .csharp
                .members
                .keys()
                .filter(|&&entry| !self.is_csharp_extension(entry))
                .filter_map(|&entry| self.entries[entry].name.rsplit("::").next())
                .map(str::to_owned)
                .collect();
        }
    }

    fn is_csharp_extension(&self, entry: usize) -> bool {
        self.entries[entry]
            .name
            .rsplit("::")
            .next()
            .and_then(|name| self.csharp.extensions.get(name))
            .is_some_and(|named| named.iter().any(|extension| extension.entry == entry))
    }

    /// Where code in `scope` of file `file` is, in the type `class`.
    fn csharp_at(&self, file: usize, scope: Scope, class: Option<usize>) -> At<'_> {
        At {
            file,
            namespace: &self.csharp.files[&file].namespaces[scope_index(scope)],
            class,
        }
    }

    /// `class`, then each type around it.
    fn classes_around(&self, class: Option<usize>) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(class, |&class| {
            self.entries[class]
                .parent
                .filter(|&outer| self.entries[outer].kind == DefKind::Type)
        })
    }

    /// The type of the workspace that `ty` names, whatever it is applied to.
    fn csharp_named(&self, at: At<'_>, ty: &ir::Type) -> Option<usize> {
        if !asks(ty.symbol.as_ref()) {
            return None;
        }
        let path: Vec<&str> = ty.name.split('.').collect();
        self.csharp_type(at, &path, Some(ty.args.len()))
    }

    /// The type `path` names at `at`, applied to `arity` types when that is
    /// known.
    fn csharp_type(&self, at: At<'_>, path: &[&str], arity: Option<usize>) -> Option<usize> {
        let (&first, rest) = path.split_first()?;
        let alone = if rest.is_empty() { arity } else { None };
        if let Some(found) = self
            .classes_around(at.class)
            .find_map(|class| self.nested(class, first, alone))
        {
            return self.nested_path(found, rest);
        }
        let mut namespace = Some(at.namespace);
        while let Some(current) = namespace {
            if let Some(found) = self.csharp_in(at.file, current, first, alone) {
                return self.nested_path(found, rest);
            }
            if !rest.is_empty() && self.csharp.namespaces.contains(&join(current, first)) {
                return self.csharp_from(at.file, current, path, arity);
            }
            namespace = around(current);
        }
        let names = &self.csharp.files[&at.file];
        if let Some(target) = names.aliases.get(first) {
            let whole: Vec<&str> = target
                .iter()
                .map(String::as_str)
                .chain(rest.iter().copied())
                .collect();
            return std::iter::successors(Some(at.namespace), |inner| around(inner))
                .find_map(|namespace| self.csharp_from(at.file, namespace, &whole, None));
        }
        let found = names
            .usings
            .iter()
            .find_map(|using| self.csharp_in(at.file, using, first, alone))
            .or_else(|| {
                let statics = names.statics.iter();
                statics
                    .copied()
                    .find_map(|class| self.nested(class, first, alone))
            })?;
        self.nested_path(found, rest)
    }

    /// The type `path` leads to from the namespace `namespace`.
    fn csharp_from(
        &self,
        file: usize,
        namespace: &str,
        path: &[&str],
        arity: Option<usize>,
    ) -> Option<usize> {
        let mut namespace = namespace.to_owned();
        for (at, segment) in path.iter().enumerate() {
            let rest = &path[at + 1..];
            let alone = if rest.is_empty() { arity } else { None };
            if let Some(found) = self.csharp_in(file, &namespace, segment, alone) {
                return self.nested_path(found, rest);
            }
            namespace = join(&namespace, segment);
            if !self.csharp.namespaces.contains(&namespace) {
                return None;
            }
        }
        None
    }

    /// The type `name` written straight in `namespace` that code of `file`
    /// sees: its own project's before another's, and none when several others
    /// have one.
    fn csharp_in(
        &self,
        file: usize,
        namespace: &str,
        name: &str,
        arity: Option<usize>,
    ) -> Option<usize> {
        let named = self.csharp.types.get(namespace)?.get(name)?;
        let takes = |entry: usize, wanted: usize| self.arity(entry) == wanted;
        let mut seen: Vec<usize> = named
            .iter()
            .copied()
            .filter(|&entry| self.csharp_sees(file, entry))
            .filter(|&entry| arity.is_none_or(|arity| takes(entry, arity)))
            .collect();
        if arity.is_none() && seen.iter().any(|&entry| takes(entry, 0)) {
            seen.retain(|&entry| takes(entry, 0));
        }
        let own = self.package_root(self.files[file].module);
        match seen.as_slice() {
            [only] => Some(*only),
            several => several
                .iter()
                .copied()
                .find(|&entry| self.package_root(self.entries[entry].owner) == own),
        }
    }

    /// Whether the project of `file` is, or refers to, the one `entry` is in.
    fn csharp_sees(&self, file: usize, entry: usize) -> bool {
        let projects = &self.layout.csharp_projects;
        let sees = |package: NodeId| projects.get(&package)?.sees.as_ref();
        let target = self.package_root(self.entries[entry].owner);
        sees(self.package_root(self.files[file].module)).is_none_or(|seen| seen.contains(&target))
            || sees(target).is_none()
    }

    /// How many type parameters the type `entry` takes.
    fn arity(&self, entry: usize) -> usize {
        self.csharp.arities.get(&entry).copied().unwrap_or(0)
    }

    /// The type `name` declared in `class`, or in what it extends.
    fn nested(&self, class: usize, name: &str, arity: Option<usize>) -> Option<usize> {
        self.inherited(class, |class| {
            self.type_methods
                .get(&class)?
                .get(name)
                .copied()
                .filter(|&member| {
                    self.entries[member].kind == DefKind::Type
                        && arity.is_none_or(|arity| self.arity(member) == arity)
                })
        })
    }

    fn nested_path(&self, class: usize, path: &[&str]) -> Option<usize> {
        path.iter()
            .try_fold(class, |class, name| self.nested(class, name, None))
    }

    /// The path outside the workspace that `path` names: its first name read
    /// through an alias, or the path as written when it has more than one. None
    /// for a path into a namespace or a type of the workspace.
    fn csharp_external(&self, at: At<'_>, path: &[&str]) -> Option<ir::Symbol> {
        let (first, rest) = path.split_first()?;
        let mut whole: Vec<&str> = match self.csharp.files[&at.file].aliases.get(*first) {
            Some(target) => target.iter().map(String::as_str).collect(),
            None if rest.is_empty() => return None,
            None => vec![first],
        };
        whole.extend(rest);
        let symbol = whole.join(".");
        let inside = self.csharp.namespaces.contains(&symbol)
            || self.symbols.contains(&symbol)
            || (1..=whole.len()).any(|end| self.csharp_type(at, &whole[..end], None).is_some());
        (!inside).then_some(symbol)
    }

    /// The symbol of every node and type in C# file `index` that asks for one.
    pub(super) fn bind_csharp_file(&self, index: usize, file: &mut Lowered) {
        for (at, decl) in file.decls.iter_mut().enumerate() {
            let entry = self.files[index].decls[at];
            let class = match decl.def.kind {
                DefKind::Type => Some(entry),
                _ => self.entries[entry].parent,
            };
            let place = self.csharp_at(index, decl.scope, class);
            let def = &mut decl.def;
            if def.implements.is_none() && !def.constructor {
                def.implements = self
                    .interface_of(entry)
                    .map(|interface| ir::Type::new(self.csharp_name(interface), def.line));
            }
            self.bind_csharp_def(place, def);
        }
        for (scope, body) in &mut file.bodies {
            self.bind_csharp_body(self.csharp_at(index, *scope, None), body);
        }
    }

    /// The interface of the workspace whose member the method `entry` is,
    /// which C# code need not say.
    fn interface_of(&self, entry: usize) -> Option<usize> {
        let class = self.entries[entry].parent?;
        if !self.csharp.members.get(&entry)?.instance
            || self.entries[entry].kind != DefKind::Function
            || self.csharp.interfaces.contains(&class)
        {
            return None;
        }
        let name = self.csharp_name(entry);
        self.inherited(class, |ty| {
            let member = self.type_methods.get(&ty)?.contains_key(name);
            (member && self.csharp.interfaces.contains(&ty)).then_some(ty)
        })
    }

    /// The name of `entry` alone: `Inner` for `Queue::Inner`.
    fn csharp_name(&self, entry: usize) -> &str {
        let name = &self.entries[entry].name;
        name.rsplit("::").next().unwrap_or(name)
    }

    /// Bind a type, and say whether its values are objects where its
    /// declaration, not its use, knows.
    fn bind_csharp_type(&self, at: At<'_>, ty: &mut ir::Type) {
        super::types::resolve_type(ty, &|ty| {
            if let Some(entry) = self.csharp_named(at, ty) {
                return Some(self.entries[entry].symbol.clone());
            }
            let path: Vec<&str> = ty.name.split('.').collect();
            self.csharp_external(at, &path)
        });
        self.leave_sharing(ty);
    }

    fn leave_sharing(&self, ty: &mut ir::Type) {
        for arg in &mut ty.args {
            self.leave_sharing(arg);
        }
        let named = match ty.form {
            Some(ir::Form::Optional) => ty.args.first(),
            _ => Some(&*ty),
        };
        let ours = named
            .and_then(|ty| ty.symbol.as_ref())
            .is_some_and(|symbol| self.symbols.contains(symbol));
        if ours {
            ty.sharing = None;
        }
    }
}

/// The place of `scope` among a file's namespaces.
fn scope_index(scope: Scope) -> usize {
    match scope {
        Scope::File => 0,
        Scope::Inline(index) => index + 1,
    }
}
