//! Types: what a declared type is written as, which type of the workspace
//! it holds, and what each `impl` block, field and function says of the
//! types around it.
//!
//! A declared type is read through what only holds a value
//! (`Option<Arc<Queue>>` holds a `Queue`), so a local of that type reaches
//! `Queue`'s fields and methods.

use crate::ir::{self, DefKind, Type};
use crate::language::Language;
use crate::treesitter::lowered::{Lowered, asks};

use super::Binder;
use super::scope::Place;

pub(super) fn resolve_type(ty: &mut Type, symbol: &impl Fn(&Type) -> Option<ir::Symbol>) {
    if asks(ty.symbol.as_ref()) {
        ty.symbol = symbol(ty);
    }
    ty.form = match ty.symbol.as_deref() {
        Some("std::option::Option" | "core::option::Option" | "typing.Optional") => {
            Some(ir::Form::Optional)
        }
        Some("typing.Union") => Some(ir::Form::Union),
        Some("typing.Tuple") => Some(ir::Form::Tuple),
        _ => ty.form,
    };
    for arg in &mut ty.args {
        resolve_type(arg, symbol);
    }
}

/// A declared type as its language writes it: the path of what it names,
/// and what that is applied to. A slice or an array is `[]` applied to its
/// element in every language, a path no declared type can have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Written {
    pub path: Vec<String>,
    pub args: Vec<Written>,
}

impl Written {
    fn named(path: Vec<String>, args: Vec<Written>) -> Written {
        Written { path, args }
    }
}

fn is_lifetime(ty: &ir::Type) -> bool {
    ty.name.starts_with('\'')
}

/// What `ty`, in `language`, is written as.
pub(super) fn written(language: Language, ty: &ir::Type) -> Option<Written> {
    match language {
        Language::Go => go_written(ty),
        Language::Python => python_written(ty),
        Language::TypeScript => typescript_written(ty),
        Language::Rust => rust_written(ty),
        // C++ looks up types in the including file and its lexical namespace,
        // and C# in the namespaces around the code and those its file uses.
        Language::Cpp | Language::CSharp => None,
        Language::Swift => swift_written(ty),
        Language::Java | Language::Kotlin => jvm_written(ty),
    }
}

/// The JVM's collections that hold values of one type, as Java and Kotlin
/// name them: a local of one reaches what it holds, as one of a `List` does.
const JVM_SEQUENCES: [&str; 18] = [
    "ArrayList",
    "LinkedList",
    "Collection",
    "MutableList",
    "MutableCollection",
    "MutableIterable",
    "Iterator",
    "ListIterator",
    "Deque",
    "ArrayDeque",
    "HashSet",
    "LinkedHashSet",
    "TreeSet",
    "SortedSet",
    "MutableSet",
    "Stream",
    "AtomicReference",
    "CopyOnWriteArrayList",
];

/// The holders of `HOLDERS` that Java and Kotlin have.
const JVM_HOLDERS: [&str; 9] = [
    "Optional", "List", "Set", "Map", "HashMap", "Iterable", "Sequence", "Array", "Result",
];

/// A Java or Kotlin type: an array as `[]`, a nullable type or a
/// wildcard as what it may hold, and a collection of one type as a `List`.
/// A function type gives lookup no declaration to start from.
fn jvm_written(ty: &ir::Type) -> Option<Written> {
    let first = || ty.args.first().and_then(jvm_written);
    match ty.name.as_str() {
        "?" | "|" | "&" => first(),
        "[]" => Some(Written::named(vec!["[]".to_owned()], vec![first()?])),
        "fn" | "*" | "" => None,
        name if name.contains(['(', ')', '<', '>', '[', ' ']) => None,
        name => {
            let args: Vec<Written> = ty.args.iter().filter_map(jvm_written).collect();
            let last = name.rsplit('.').next().unwrap_or(name);
            let path = if args.len() == 1 && JVM_SEQUENCES.contains(&last) {
                vec!["List".to_owned()]
            } else {
                name.split('.').map(str::to_owned).collect()
            };
            // The holders of other languages, `Box` or `Cell`, are classes
            // of the workspace here: without arguments nothing sees through.
            let foreign = HOLDERS.contains(&last) && !JVM_HOLDERS.contains(&last);
            Some(Written::named(
                path,
                if foreign { Vec::new() } else { args },
            ))
        }
    }
}

/// A TypeScript type's name for member lookup. Use the first type when
/// syntax supplies several possibilities and write array shorthand as
/// `[]`. Structural types give lookup no declaration to start from.
fn typescript_written(ty: &ir::Type) -> Option<Written> {
    let first = || ty.args.first().and_then(typescript_written);
    match ty.name.as_str() {
        "|" | "&" | "readonly" | "?" | "..." | "keyof" => first(),
        // `typeof x` is read as `x`, but `typeof a.b` as nothing.
        "typeof" => ty
            .args
            .first()
            .filter(|arg| !arg.name.contains('.') && arg.args.is_empty())
            .and_then(typescript_written),
        "[]" if ty.args.len() == 1 => Some(Written::named(vec!["[]".to_owned()], vec![first()?])),
        "[]" => first(),
        "()" | "fn" | "new" | "{}" | "?:" | "infer" | "is" | "asserts" | "<>" | "=>" | "" => None,
        name if name.contains(['`', '{', '(', '<', '[', ' ']) => None,
        name => Some(Written::named(
            name.split('.').map(str::to_owned).collect(),
            ty.args.iter().filter_map(typescript_written).collect(),
        )),
    }
}

/// A Python type, a union read as its first member that is not `None`.
fn python_written(ty: &ir::Type) -> Option<Written> {
    if ty.name == "|" {
        return ty.args.iter().filter_map(python_written).find(|member| {
            !matches!(
                member.path.last().map(String::as_str),
                Some("None" | "NoneType")
            )
        });
    }
    let plain = !ty.name.is_empty()
        && ty
            .name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '.' || c == '_');
    plain.then(|| {
        Written::named(
            ty.name.split('.').map(str::to_owned).collect(),
            ty.args.iter().filter_map(python_written).collect(),
        )
    })
}

/// A Swift type, with optionals, `some`/`any` and compositions seen through,
/// array shorthand written as `[]` and dictionary shorthand as `Dictionary<K, V>`.
fn swift_written(ty: &ir::Type) -> Option<Written> {
    let mut args = ty.args.iter();
    let named = |name: &str, args: Vec<Written>| Some(Written::named(vec![name.to_owned()], args));
    match ty.name.as_str() {
        "?" | "some" | "any" | "&" | "Type" => swift_written(args.next()?),
        "[]" => named("[]", vec![swift_written(args.next()?)?]),
        "[:]" => named("Dictionary", args.filter_map(swift_written).collect()),
        "()" => Some(Written::named(
            Vec::new(),
            args.filter_map(swift_written).collect(),
        )),
        "fn" | "" => None,
        name if name.contains(['(', ')', '<', '>', '[', ']', ' ']) => None,
        name => Some(Written::named(
            name.split('.').map(str::to_owned).collect(),
            args.filter_map(swift_written).collect(),
        )),
    }
}

/// A Go type, with pointers, variadic parameters and constraints seen
/// through, slices and arrays written as `[]`, and maps and channels named
/// `Map` and `chan`. A function's several results are the first that is not
/// an `error`.
fn go_written(ty: &ir::Type) -> Option<Written> {
    let mut args = ty.args.iter();
    let named = |name: &str, args: Vec<Written>| Some(Written::named(vec![name.to_owned()], args));
    match ty.name.as_str() {
        "*" | "..." | "~" | "|" => go_written(args.next()?),
        "[]" => named("[]", vec![go_written(args.next()?)?]),
        "map" => named(
            "Map",
            vec![go_written(args.next()?)?, go_written(args.next()?)?],
        ),
        "chan" | "<-chan" | "chan<-" => named(
            "chan",
            args.next().and_then(go_written).into_iter().collect(),
        ),
        "()" => args.find_map(|arg| {
            go_written(arg).filter(|found| found.path.last().map(String::as_str) != Some("error"))
        }),
        "fn" | "struct" | "interface" => None,
        name if name.starts_with('[') => named("[]", vec![go_written(args.next()?)?]),
        "" => None,
        name => Some(Written::named(
            name.split('.').map(str::to_owned).collect(),
            args.filter_map(go_written).collect(),
        )),
    }
}

/// A Rust type, with references, pointers, `impl`, `dyn` and qualified
/// types seen through.
fn rust_written(ty: &ir::Type) -> Option<Written> {
    let mut args = ty.args.iter().filter(|arg| !is_lifetime(arg));
    match ty.name.as_str() {
        "&" | "&mut" | "*const" | "*mut" | "impl" | "dyn" | "for" => rust_written(args.next()?),
        "+" => args.find_map(rust_written),
        "as" => rust_written(args.nth(1)?),
        "[]" => Some(Written::named(
            vec!["[]".to_owned()],
            vec![rust_written(args.next()?)?],
        )),
        "()" => Some(Written::named(
            Vec::new(),
            args.filter_map(element).collect(),
        )),
        "fn" => Some(Written::named(
            vec!["fn".to_owned()],
            args.filter_map(rust_written).collect(),
        )),
        "!" => Some(Written::named(Vec::new(), Vec::new())),
        name if name.is_empty() || name.contains(['(', ')', '<', '>', ' ']) => None,
        name => Some(Written::named(
            name.split("::").map(str::to_owned).collect(),
            args.filter_map(rust_written).collect(),
        )),
    }
}

/// A tuple element gives lookup its outer type. The arguments of a
/// generic element do not identify the element's own declaration.
fn element(ty: &Type) -> Option<Written> {
    // `<A as B>` is read as `A`.
    if ty.name == "as" {
        return rust_written(ty.args.iter().find(|arg| !is_lifetime(arg))?);
    }
    let mut found = rust_written(ty)?;
    let generic = !matches!(
        ty.name.as_str(),
        "&" | "&mut"
            | "*const"
            | "*mut"
            | "impl"
            | "dyn"
            | "for"
            | "+"
            | "as"
            | "[]"
            | "()"
            | "fn"
            | "!"
    );
    if generic {
        found.args.clear();
    }
    Some(found)
}

/// What holds a value and is seen through to reach it.
const HOLDERS: [&str; 42] = [
    "[]",
    "Optional",
    "List",
    "Dict",
    "Dictionary",
    "Sequence",
    "Iterable",
    "Awaitable",
    "list",
    "dict",
    "set",
    "Option",
    "Result",
    "Box",
    "Arc",
    "Rc",
    "RefCell",
    "Ref",
    "RefMut",
    "Mutex",
    "MutexGuard",
    "RwLock",
    "RwLockReadGuard",
    "RwLockWriteGuard",
    "OnceLock",
    "Cell",
    "Vec",
    "VecDeque",
    "HashMap",
    "BTreeMap",
    "Promise",
    "Array",
    "ArraySlice",
    "ContiguousArray",
    "Readonly",
    "ReadonlyArray",
    "Set",
    "Map",
    "Weak",
    "Task",
    "AsyncStream",
    "CheckedContinuation",
];

/// `Option<Arc<Queue>>` as `Queue`.
fn peel_holder(ty: &Written) -> &Written {
    let mut current = ty;
    loop {
        let Some(name) = current.path.last().map(String::as_str) else {
            return current;
        };
        let inner = if HOLDERS.contains(&name) {
            match name {
                "Result" | "Task" => current.args.first(),
                "Map" | "HashMap" | "BTreeMap" | "Dictionary" => current.args.last(),
                _ if current.args.len() == 1 => current.args.first(),
                _ => None,
            }
        } else if name.ends_with("Map") && current.args.len() == 2 {
            current.args.last()
        } else {
            return current;
        };
        let Some(inner) = inner else {
            return current;
        };
        current = inner;
    }
}

impl Binder {
    /// Place each `impl` block under its type and its items with it, and
    /// work out the types fields hold and functions return.
    pub(super) fn bind_types(&mut self, files: &[Lowered]) {
        // Pre-register nested types under their enclosing type so aliases and
        // `extension Outer.Inner` blocks can resolve qualified nested paths.
        for (index, file) in files.iter().enumerate() {
            for (at, decl) in file.decls.iter().enumerate() {
                if decl.def.kind != DefKind::Type {
                    continue;
                }
                let Some(parent_at) = decl.parent else {
                    continue;
                };
                let parent = self.files[index].decls[parent_at];
                if self.entries[parent].kind == DefKind::Type {
                    let entry = self.files[index].decls[at];
                    self.register_member(parent, &decl.name, entry, decl.def.kind);
                }
            }
        }
        // Aliases first, so that what is looked up through one sees through it.
        for (index, file) in files.iter().enumerate() {
            for (at, decl) in file.decls.iter().enumerate() {
                // TypeScript aliases can be structural or computed. Member
                // lookup does not treat them as names of one declaration.
                if decl.def.kind != DefKind::Type || file.language == Language::TypeScript {
                    continue;
                }
                let Some(ty) = decl.def.ty.as_ref().and_then(|ty| self.written(index, ty)) else {
                    continue;
                };
                let entry = self.files[index].decls[at];
                let place = self.place(index, decl.scope);
                if let Some(target) = self.resolve_written_raw(place, &ty, None)
                    && target != entry
                {
                    self.type_aliases.insert(entry, target);
                    if self.resolve_written_entry(place, &ty, None) != Some(target) {
                        self.holding_aliases.insert(entry);
                    }
                }
            }
        }
        let mut targets: Vec<Option<usize>> = vec![None; self.entries.len()];
        let mut traits: Vec<Option<String>> = vec![None; self.entries.len()];
        for (index, file) in files.iter().enumerate() {
            for (at, decl) in file.decls.iter().enumerate() {
                if decl.def.kind != DefKind::Impl {
                    continue;
                }
                let entry = self.files[index].decls[at];
                let place = self.place(index, decl.scope);
                let package = self.tree.package_of(self.entries[entry].owner);
                let resolved = decl
                    .def
                    .ty
                    .as_ref()
                    .filter(|ty| {
                        file.language != Language::Swift
                            || (ty.form.is_none()
                                && !matches!(
                                    ty.name.as_str(),
                                    "?" | "[]"
                                        | "[:]"
                                        | "()"
                                        | "some"
                                        | "any"
                                        | "&"
                                        | "fn"
                                        | "Type"
                                ))
                    })
                    .and_then(|ty| self.written(index, ty))
                    .and_then(|ty| self.resolve_written_direct(place, &ty, None));
                if let Some(target) = resolved {
                    self.self_types.insert(entry, target);
                }
                // An `impl` block belongs to a type of its own package only, so
                // that one for a type of another crate depends on nothing back.
                let target = resolved
                    .filter(|&target| self.tree.package_of(self.entries[target].owner) == package);
                if let Some(target) = target {
                    self.entries[entry].parent = Some(target);
                }
                targets[entry] = target;
                traits[entry] = decl
                    .def
                    .implements
                    .as_ref()
                    .and_then(|ty| self.written(index, ty))
                    .and_then(|ty| ty.path.last().cloned());
            }
        }
        for (index, file) in files.iter().enumerate() {
            for (at, decl) in file.decls.iter().enumerate() {
                if decl.def.kind == DefKind::Impl {
                    continue;
                }
                let Some(parent_at) = decl.parent else {
                    continue;
                };
                let entry = self.files[index].decls[at];
                let parent = self.files[index].decls[parent_at];
                match self.entries[parent].kind {
                    DefKind::Impl => {
                        let is_trait = file.decls[parent_at].trait_impl;
                        if let Some(&self_type) = self.self_types.get(&parent) {
                            self.self_types.insert(entry, self_type);
                        }
                        let Some(target) = targets[parent] else {
                            continue;
                        };
                        self.entries[entry].parent = Some(target);
                        let type_name = self.entries[target].name.clone();
                        self.entries[entry].name = if is_trait {
                            let trait_name =
                                traits[parent].clone().unwrap_or_else(|| type_name.clone());
                            format!("<{type_name} as {trait_name}>::{}", decl.name)
                        } else {
                            format!("{type_name}::{}", decl.name)
                        };
                        self.register_member(target, &decl.name, entry, decl.def.kind);
                    }
                    DefKind::Type => {
                        self.entries[entry].parent = Some(parent);
                        // A field or a variant is named under its type: `RunQueue::items`.
                        // In Java, Kotlin, Swift and C#, every member of a type (methods,
                        // nested types, constants) is named under it too.
                        let member_scoped = matches!(
                            file.language,
                            Language::Swift
                                | Language::Java
                                | Language::Kotlin
                                | Language::Cpp
                                | Language::CSharp
                        );
                        if matches!(decl.def.kind, DefKind::Field | DefKind::Variant)
                            || member_scoped
                        {
                            let type_name = self.entries[parent].name.clone();
                            self.entries[entry].name = format!("{type_name}::{}", decl.name);
                        }
                        self.register_member(parent, &decl.name, entry, decl.def.kind);
                    }
                    DefKind::Variant => {
                        self.entries[entry].parent = Some(parent);
                        self.register_member(parent, &decl.name, entry, decl.def.kind);
                    }
                    _ => {}
                }
            }
        }
        self.bind_member_imports();
        for (index, file) in files.iter().enumerate() {
            for (at, decl) in file.decls.iter().enumerate() {
                let entry = self.files[index].decls[at];
                let place = self.place(index, decl.scope);
                let self_type = self.self_type(entry);
                let Some(ty) = decl.def.ty.as_ref().and_then(|ty| self.written(index, ty)) else {
                    continue;
                };
                match decl.def.kind {
                    DefKind::Field => {
                        if let Some(target) = self.resolve_written(place, &ty, self_type) {
                            self.field_types.insert(entry, target);
                        }
                    }
                    DefKind::Function => {
                        if let Some(target) = self.resolve_written(place, &ty, self_type) {
                            self.return_types.insert(entry, target);
                        } else if ty.path.is_empty() && !ty.args.is_empty() {
                            let elements: Vec<Option<usize>> = ty
                                .args
                                .iter()
                                .map(|arg| self.resolve_written(place, arg, self_type))
                                .collect();
                            if elements.iter().any(Option::is_some) {
                                self.return_tuple_types.insert(entry, elements);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// The type `Self` is in what `entry` writes: its `impl` block's, or the
    /// type it is part of.
    pub(super) fn self_type(&self, entry: usize) -> Option<usize> {
        self.self_types.get(&entry).copied().or_else(|| {
            self.entries[entry]
                .parent
                .filter(|&parent| self.entries[parent].kind == DefKind::Type)
        })
    }

    fn register_member(&mut self, parent: usize, name: &str, entry: usize, kind: DefKind) {
        let members = match kind {
            DefKind::Field => &mut self.type_fields,
            DefKind::Variant => &mut self.type_variants,
            _ => &mut self.type_methods,
        };
        members
            .entry(parent)
            .or_default()
            .insert(name.to_owned(), entry);
    }

    /// The workspace type a declared type holds, written at `place`, with
    /// `Self` as `self_type`, aliases followed.
    pub(super) fn resolve_written(
        &self,
        place: Place,
        ty: &Written,
        self_type: Option<usize>,
    ) -> Option<usize> {
        self.resolve_written_raw(place, ty, self_type)
            .map(|entry| self.resolve_alias(entry))
    }

    /// Follow type aliases to what they stand for, never in a loop.
    pub(super) fn resolve_alias(&self, entry: usize) -> usize {
        self.follow_aliases(entry, true)
    }

    /// Follow type aliases, through those that stand for what their type
    /// holds only when `through_holders`.
    fn follow_aliases(&self, mut entry: usize, through_holders: bool) -> usize {
        for _ in 0..16 {
            if !through_holders && self.holding_aliases.contains(&entry) {
                break;
            }
            match self.type_aliases.get(&entry) {
                Some(&target) if target != entry => entry = target,
                _ => break,
            }
        }
        entry
    }

    /// Resolve `ty` directly without peeling holder wrappers (`Option<T>`,
    /// `[T]`), used for `impl` / `extension` targets so `extension [Item]`
    /// does not attach to `Item`. An alias that holds a type is not followed
    /// either: `impl Sum for Qs` with `type Qs = [Q]` is not written for `Q`.
    pub(super) fn resolve_written_direct(
        &self,
        place: Place,
        ty: &Written,
        self_type: Option<usize>,
    ) -> Option<usize> {
        self.resolve_written_entry(place, ty, self_type)
            .map(|entry| self.follow_aliases(entry, false))
    }

    fn resolve_written_raw(
        &self,
        place: Place,
        ty: &Written,
        self_type: Option<usize>,
    ) -> Option<usize> {
        self.resolve_written_entry(place, peel_holder(ty), self_type)
    }

    fn resolve_written_entry(
        &self,
        place: Place,
        ty: &Written,
        self_type: Option<usize>,
    ) -> Option<usize> {
        if ty.path.is_empty() {
            return None;
        }
        if ty.path.last().map(String::as_str) == Some("Self") {
            return self_type;
        }
        let entry = if self.tree.node(place.module).language == Some(Language::Swift)
            && let Some(st) = self_type
            && let Some(nested) = self.resolve_nested_from(st, &ty.path)
        {
            nested
        } else {
            self.resolve_path(place, &ty.path)?
        };
        (self.entries[entry].kind == DefKind::Type).then_some(entry)
    }
}
