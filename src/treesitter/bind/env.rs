//! The types of a def's locals, and what a path or a member written in it
//! names.
//!
//! Every def gets an environment from its receiver, its parameters and its
//! locals, each typed by what it is declared as or bound to: a struct
//! literal, a call's result, a field reached through another local. That is
//! what makes `q.push(x)` name `Queue::push` rather than nothing, and what
//! lets a chain of fields reach a field of a field's type.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::tree::NodeId;
use crate::treesitter::lowered::{Decl, Import, ImportKind, Init, Lowered};

use super::Binder;
use super::types::written;

/// A local's name, and the workspace type it holds.
pub(super) type Env = HashMap<String, usize>;

/// What a value a member is reached through is, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Recv {
    SelfValue,
    Local(String),
    Path(Vec<String>),
    Chain {
        base: Box<Recv>,
        fields: Vec<String>,
    },
    Call(Box<Callee>),
    Unknown,
}

/// What a call calls, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Callee {
    Path(Vec<String>),
    Method { receiver: Recv, method: String },
}

/// What gives a local its value, as far as its type goes.
enum Value {
    Struct(Vec<String>),
    Call(Callee),
    Chain { base: Recv, fields: Vec<String> },
    Var(String),
}

/// What a value evaluates to, when it is a type or a module of the workspace.
#[derive(Debug, Clone, Copy)]
pub(super) enum Found {
    Type(usize),
    Module(NodeId),
}

/// A Kotlin extension registered in its declaring module.
#[derive(Debug, Clone)]
pub(super) struct Extension {
    pub entry: usize,
    /// The workspace type it extends; none when that type is outside the
    /// workspace.
    pub receiver: Option<usize>,
    /// The last name of the type it extends, a `Companion` passed over.
    pub extended: String,
    pub exported: bool,
}

/// The receiver of a call to a Kotlin extension, as far as the workspace
/// knows it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Extended<'a> {
    /// A value of a workspace type, or the type itself.
    Type(usize),
    /// A class or object outside the workspace, by name: only an extension
    /// of it, or of its companion, is called on it.
    Named(&'a str),
    /// A value of a type outside the workspace or of a type not known.
    Unknown,
}

/// How the code of one def is read: its language, what it calls its
/// receiver, and what its file imports.
#[derive(Debug, Clone, Copy)]
pub(super) struct Reader<'a> {
    pub language: Language,
    /// The name a Go method gives its receiver.
    pub receiver: Option<&'a str>,
    pub imports: &'a [Import],
}

impl Reader<'_> {
    /// Whether an import of the file binds `name`.
    fn imported(self, name: &str) -> bool {
        self.imports.iter().any(|import| match &import.kind {
            ImportKind::Named { name: named, alias } => alias.as_deref().unwrap_or(named) == name,
            ImportKind::Namespace { alias } | ImportKind::Default { alias } => alias == name,
            ImportKind::Glob | ImportKind::SideEffect => false,
        })
    }

    /// Whether `import * as name` binds `name`.
    fn namespace(self, name: &str) -> bool {
        self.imports.iter().any(|import| {
            !import.reexport
                && matches!(&import.kind, ImportKind::Namespace { alias } if alias == name)
        })
    }

    /// A path's segments: `a::b::C` in Rust, `pkg.T` in Go.
    pub fn segments(self, name: &str) -> Vec<String> {
        if name.is_empty() {
            return Vec::new();
        }
        let separator = match self.language {
            Language::Rust => "::",
            _ => ".",
        };
        name.split(separator).map(str::to_owned).collect()
    }

    /// What a node wraps without changing what it names, as a receiver: in
    /// Rust a borrow, a dereference, a unary operator, an index, `?` or
    /// `.await`. In Go this includes pointer operations and unary operators.
    fn wrapped(self, node: &ir::Node) -> Option<&ir::Node> {
        let wraps = match (self.language, node.kind) {
            (_, Kind::Deref | Kind::Ref | Kind::Address | Kind::Propagate) => true,
            (Language::Rust, Kind::Await | Kind::Index)
            | (Language::TypeScript | Language::Swift, Kind::Await) => true,
            (Language::Go, Kind::Op) => node.children.len() == 1,
            // Kotlin's `x!!` is `x`, or a throw.
            (Language::Kotlin, Kind::View) => node.name() == "!!",
            (Language::Rust, Kind::Op) => node.children.len() == 1 && !node.name().ends_with('!'),
            _ => false,
        };
        wraps.then(|| node.children.first()).flatten()
    }

    /// What `node` is, as the value a member is reached through.
    pub fn receiver(self, node: &ir::Node) -> Recv {
        match (self.language, node.kind) {
            (Language::Go, Kind::Local) if Some(node.name()) == self.receiver => Recv::SelfValue,
            (Language::Go, Kind::Name) => Recv::Path(self.segments(node.name())),
            // A Python name is a path when it is a class's, as its capital
            // says, or an import's; otherwise a variable of its module.
            (Language::Python, Kind::Name | Kind::Local) if node.name() == "self" => {
                Recv::SelfValue
            }
            (Language::Python, Kind::Name)
                if node.name().chars().next().is_some_and(char::is_uppercase)
                    || self.imported(node.name()) =>
            {
                Recv::Path(self.segments(node.name()))
            }
            // A TypeScript name is a path when it is a class's, as its
            // capital says, or a module's an `import * as` binds.
            (Language::TypeScript, Kind::Local) if node.name() == "this" => Recv::SelfValue,
            (Language::TypeScript, Kind::Name | Kind::Local)
                if node.name().chars().next().is_some_and(char::is_uppercase)
                    || self.namespace(node.name()) =>
            {
                Recv::Path(self.segments(node.name()))
            }
            (Language::TypeScript, Kind::Name | Kind::Local) => Recv::Local(node.name().to_owned()),
            // A Java or Kotlin name no local binds is a class's, an object's
            // or a package's; `this` is a local the method's type gives.
            (Language::Java | Language::Kotlin, Kind::Name) => {
                Recv::Path(self.segments(node.name()))
            }
            (Language::Swift, Kind::Local) if node.name() == "self" => Recv::SelfValue,
            (Language::Swift, Kind::Name)
                if node.name().chars().next().is_some_and(char::is_uppercase)
                    || self.namespace(node.name()) =>
            {
                Recv::Path(self.segments(node.name()))
            }
            (Language::Swift, Kind::Name) => Recv::Local(node.name().to_owned()),
            (_, Kind::Local) if node.name() == "self" => Recv::SelfValue,
            (_, Kind::Local) => Recv::Local(node.name().to_owned()),
            (_, Kind::Name) if node.name().contains("::") || !node.children.is_empty() => {
                Recv::Path(self.segments(node.name()))
            }
            (_, Kind::Name) => Recv::Local(node.name().to_owned()),
            (_, Kind::Field) => {
                self.chain(node)
                    .map_or(Recv::Unknown, |(base, fields)| Recv::Chain {
                        base: Box::new(base),
                        fields,
                    })
            }
            (_, Kind::Call) => match node.children.first() {
                Some(function) => Recv::Call(Box::new(self.callee(function))),
                None => Recv::Unknown,
            },
            _ => self
                .wrapped(node)
                .map_or(Recv::Unknown, |inner| self.receiver(inner)),
        }
    }

    /// A chain of fields, outermost last, and what it starts from.
    fn chain(self, node: &ir::Node) -> Option<(Recv, Vec<String>)> {
        let mut fields = Vec::new();
        let mut current = node;
        while current.kind == Kind::Field {
            fields.push(current.name().to_owned());
            current = current.children.first()?;
        }
        fields.reverse();
        Some((self.receiver(current), fields))
    }

    pub fn callee(self, node: &ir::Node) -> Callee {
        match (self.language, node.kind) {
            (_, Kind::Field) => Callee::Method {
                receiver: node
                    .children
                    .first()
                    .map_or(Recv::Unknown, |value| self.receiver(value)),
                method: node.name().to_owned(),
            },
            (_, Kind::Name) => Callee::Path(self.segments(node.name())),
            (
                Language::Go
                | Language::Python
                | Language::TypeScript
                | Language::Swift
                | Language::Java
                | Language::Kotlin,
                Kind::Local,
            ) => Callee::Path(vec![node.name().to_owned()]),
            // `new X()` calls what `X` names.
            (Language::TypeScript | Language::Java, Kind::Other) if node.name() == "new" => node
                .children
                .first()
                .map_or(Callee::Path(Vec::new()), |made| self.callee(made)),
            // A Go index in call position may supply a type argument.
            (Language::Go, Kind::Index) if node.name().is_empty() => node
                .children
                .first()
                .map_or(Callee::Path(Vec::new()), |operand| self.callee(operand)),
            (Language::Go, Kind::Other) if node.name() == "[T]" => node
                .children
                .first()
                .map_or(Callee::Path(Vec::new()), |inner| self.callee(inner)),
            _ => Callee::Path(Vec::new()),
        }
    }

    fn value(self, node: &ir::Node) -> Option<Value> {
        if matches!(
            self.language,
            Language::TypeScript | Language::Java | Language::Kotlin
        ) {
            return self.typescript_value(node);
        }
        match node.kind {
            Kind::New => Some(Value::Struct(self.segments(node.name()))),
            // `new(T)` makes a `T`.
            Kind::Call
                if self.language == Language::Go
                    && node.children.len() == 2
                    && node.children[0].kind == Kind::Name
                    && node.children[0].name() == "new" =>
            {
                type_path(&node.children[1]).map(|path| Value::Struct(self.segments(path)))
            }
            Kind::Call => Some(Value::Call(self.callee(node.children.first()?))),
            Kind::Field => {
                let (base, fields) = self.chain(node)?;
                Some(Value::Chain { base, fields })
            }
            Kind::Local | Kind::Name
                if matches!(self.language, Language::Go | Language::Python) =>
            {
                Some(Value::Var(node.name().to_owned()))
            }
            Kind::Local | Kind::Name => {
                let name = node.name();
                (node.children.is_empty() && !name.contains("::") && name != "self")
                    .then(|| Value::Var(name.to_owned()))
            }
            // Taking a Go address preserves the underlying type for lookup.
            Kind::Ref | Kind::Address => self.value(node.children.first()?),
            _ if matches!(self.language, Language::Go | Language::Python) => None,
            _ => self.value(self.wrapped(node)?),
        }
    }
}

impl Reader<'_> {
    /// A TypeScript, Java or Kotlin value, as far as its type goes: what
    /// `new` makes, what a call returns, a chain of members, or another
    /// variable. An awaited value's type needs more than the expression that
    /// yields it.
    fn typescript_value(self, node: &ir::Node) -> Option<Value> {
        match node.kind {
            Kind::Call => {
                let callee = node.children.first()?;
                match callee.children.first() {
                    Some(made)
                        if callee.kind == Kind::Other
                            && callee.name() == "new"
                            && matches!(made.kind, Kind::Name | Kind::Local) =>
                    {
                        Some(Value::Struct(self.segments(made.name())))
                    }
                    _ => Some(Value::Call(self.callee(callee))),
                }
            }
            Kind::Field => {
                let (base, fields) = self.chain(node)?;
                Some(Value::Chain { base, fields })
            }
            Kind::Local | Kind::Name if node.name() != "this" => {
                Some(Value::Var(node.name().to_owned()))
            }
            _ => None,
        }
    }
}

/// The path of the type `new(T)` is given, through a pointer or
/// parentheses.
fn type_path(node: &ir::Node) -> Option<&str> {
    match node.kind {
        Kind::Name => Some(node.name()),
        Kind::Other if matches!(node.name(), "*" | "()") => type_path(node.children.first()?),
        _ => None,
    }
}

impl Binder {
    /// The types `decl`'s code can name: `self`, its parameters, and each of
    /// its locals in the order they are written.
    pub(super) fn local_env(
        &self,
        file: usize,
        decl: &Decl,
        entry: usize,
        reader: Reader<'_>,
    ) -> Env {
        let module = self.scope_of(file, decl.scope);
        let mut env = Env::new();
        let jvm = matches!(reader.language, Language::Java | Language::Kotlin);
        let has_this = !jvm
            || decl.def.kind != DefKind::Function
            || decl.def.params.first().is_some_and(|p| p.name == "this");
        let self_type = if jvm && decl.def.kind == DefKind::Type {
            Some(entry)
        } else {
            self.self_type(entry)
        };
        if let Some(parent) = self_type {
            env.insert("Self".to_owned(), parent);
            if has_this {
                env.insert("self".to_owned(), parent);
                env.insert("this".to_owned(), parent);
            }
        }
        for param in decl.def.params.iter().filter(|param| !param.receiver) {
            let Some(ty) = param.ty.as_ref().and_then(|ty| self.written(file, ty)) else {
                continue;
            };
            if let Some(resolved) = self.resolve_written(module, &ty, self_type) {
                env.insert(param.name.clone(), resolved);
            }
        }
        for binding in &decl.bindings {
            let declared = binding
                .declared
                .as_ref()
                .and_then(|ty| self.written(file, ty));
            let resolved = match (declared, &binding.init) {
                (Some(ty), _) => self.resolve_written(module, &ty, self_type),
                (None, Some(init)) => self.init_type(reader, module, &env, init),
                (None, None) => None,
            };
            if let Some(resolved) = resolved {
                env.insert(binding.name.clone(), resolved);
            }
        }
        env
    }

    /// Record Kotlin extensions (with the workspace type they extend, if any) and
    /// Java/Kotlin type supertypes across all files first, then infer untyped
    /// field types once every type's hierarchy and extensions are known.
    pub(super) fn bind_jvm(&mut self, files: &[Lowered]) {
        // Pass 1: extensions and supertypes across all JVM files.
        for (index, file) in files.iter().enumerate() {
            if !matches!(file.language, Language::Java | Language::Kotlin) {
                continue;
            }
            for (at, decl) in file.decls.iter().enumerate() {
                let entry = self.files[index].decls[at];
                let module = self.scope_of(index, decl.scope);
                if file.language == Language::Kotlin
                    && let Some(param) = decl
                        .def
                        .params
                        .first()
                        .filter(|param| param.name == "this" && !param.receiver)
                    && let Some(ty) = param.ty.as_ref().and_then(|ty| written(file.language, ty))
                {
                    let receiver = self.extended_type(module, &ty, self.self_type(entry));
                    let mut names = ty.path.iter().rev();
                    let extended = match names.next() {
                        Some(last) if last == "Companion" => names.next(),
                        last => last,
                    };
                    let owner = self.entries[entry].owner;
                    self.module_extensions
                        .entry(owner)
                        .or_default()
                        .entry(decl.name.clone())
                        .or_default()
                        .push(Extension {
                            entry,
                            receiver,
                            extended: extended.cloned().unwrap_or_default(),
                            exported: decl.def.exported,
                        });
                }
                if decl.def.kind == DefKind::Type {
                    let supertypes: Vec<usize> = decl
                        .supertypes
                        .iter()
                        .filter_map(|bound| written(file.language, bound))
                        .filter_map(|bound| self.resolve_written(module, &bound, None))
                        .filter(|&supertype| {
                            supertype != entry && self.entries[supertype].kind == DefKind::Type
                        })
                        .collect();
                    if !supertypes.is_empty() {
                        self.supertypes.insert(entry, supertypes);
                    }
                }
            }
        }
        // Pass 2: infer untyped field types once all supertypes and extensions exist.
        for _ in 0..4 {
            let mut changed = false;
            for (index, file) in files.iter().enumerate() {
                if !matches!(file.language, Language::Java | Language::Kotlin) {
                    continue;
                }
                let reader = Reader {
                    language: file.language,
                    receiver: None,
                    imports: &file.imports,
                };
                for (at, decl) in file.decls.iter().enumerate() {
                    let entry = self.files[index].decls[at];
                    if self.field_types.contains_key(&entry) {
                        continue;
                    }
                    let (DefKind::Field, None, Some(body)) =
                        (decl.def.kind, &decl.def.ty, &decl.def.body)
                    else {
                        continue;
                    };
                    let module = self.scope_of(index, decl.scope);
                    let env: Env = self
                        .self_type(entry)
                        .map(|ty| ("this".to_owned(), ty))
                        .into_iter()
                        .collect();
                    if let Some(ty) =
                        self.init_type(reader, module, &env, &Init::Value(body.clone()))
                    {
                        self.field_types.insert(entry, ty);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn init_type(
        &self,
        reader: Reader<'_>,
        module: NodeId,
        env: &Env,
        init: &Init,
    ) -> Option<usize> {
        match init {
            Init::Value(node) => match reader.value(node)? {
                Value::Struct(path) => self.type_from_path(module, env, &path),
                Value::Call(callee) => self.callee_return(module, env, reader.language, &callee),
                Value::Chain { base, fields } => {
                    let chain = Recv::Chain {
                        base: Box::new(base),
                        fields,
                    };
                    match self.eval_receiver(module, env, reader.language, &chain)? {
                        Found::Type(ty) => Some(ty),
                        Found::Module(_) => None,
                    }
                }
                Value::Var(name) => env
                    .get(&name)
                    .copied()
                    .or_else(|| self.implicit_self_member_type(reader.language, env, &name)),
            },
            Init::TupleElement { call, index } => {
                let Value::Call(callee) = reader.value(call)? else {
                    return None;
                };
                let function = self.resolve_callee(module, env, reader.language, &callee)?;
                self.return_tuple_types
                    .get(&function)?
                    .get(*index)
                    .copied()
                    .flatten()
            }
            Init::VariantPayload { path, index } => {
                let variant = self.resolve_path_in_env(module, env, path)?;
                let field = self.type_fields.get(&variant)?.get(&index.to_string())?;
                self.field_types.get(field).copied()
            }
        }
    }

    fn type_from_path(&self, module: NodeId, env: &Env, path: &[String]) -> Option<usize> {
        if let [name] = path {
            if let Some(&ty) = env.get(name) {
                return Some(ty);
            }
            if name == "Self" {
                return env.get("self").copied();
            }
        }
        let ty = super::types::Written {
            path: path.to_vec(),
            args: Vec::new(),
        };
        self.resolve_written(module, &ty, None)
    }

    fn resolve_path_in_env(&self, module: NodeId, env: &Env, segments: &[String]) -> Option<usize> {
        if let [first, member] = segments
            && first == "Self"
        {
            let ty = *env.get("self")?;
            return self.member_of_type(ty, member, true);
        }
        if self.tree.node(module).language == Some(Language::Swift)
            && let Some(&self_ty) = env.get("self")
            && let Some(found) = self.resolve_nested_from(self_ty, segments)
        {
            return Some(found);
        }
        self.resolve_path(module, segments)
    }

    /// The def a path written as code names: `Self` is the type `self` is,
    /// and a local's name names no def.
    pub(super) fn path_ref(&self, module: NodeId, env: &Env, segments: &[String]) -> Option<usize> {
        let first = segments.first()?;
        if segments.len() == 1 {
            if first == "Self" {
                return env.get("self").copied();
            }
            if first == "self" || first == "this" || env.contains_key(first) {
                return None;
            }
        }
        self.resolve_path_in_env(module, env, segments)
    }

    /// The member `member` of what `receiver` is: a method first when it is
    /// called, a field first when it is not.
    pub(super) fn member_ref(
        &self,
        module: NodeId,
        env: &Env,
        language: Language,
        receiver: &Recv,
        member: &str,
        is_call: bool,
    ) -> Option<usize> {
        match self.eval_receiver(module, env, language, receiver)? {
            Found::Module(node) => self.module_member(node, member),
            Found::Type(ty) => self.member_of_type(ty, member, is_call),
        }
    }

    /// The workspace type a Kotlin extension extends, written as `ty`. A
    /// companion's members are its class's, so an extension of `Foo.Companion`
    /// extends `Foo`.
    fn extended_type(
        &self,
        module: NodeId,
        ty: &super::types::Written,
        self_type: Option<usize>,
    ) -> Option<usize> {
        self.resolve_written_direct(module, ty, self_type)
            .or_else(|| {
                let (_, class) = ty.path.split_last()?;
                let class = super::types::Written {
                    path: class.to_vec(),
                    args: Vec::new(),
                };
                self.resolve_written_direct(module, &class, self_type)
            })
    }

    /// The Kotlin extension named `name` in scope in `module` that a call on
    /// `receiver` calls. One whose receiver type is the receiver's or the
    /// nearest of its supertypes comes first; then one of a type outside the
    /// workspace, which a receiver of a workspace type may still extend and
    /// one outside it or of a type not known may be. Of several that fit as
    /// well, the first declared is taken.
    pub(super) fn extension_for(
        &self,
        module: NodeId,
        receiver: Extended<'_>,
        name: &str,
    ) -> Option<usize> {
        let visible = |ext: &&Extension, exported_only: bool| !exported_only || ext.exported;
        let of_receiver_type = |candidates: &[Extension], exported_only: bool| {
            let Extended::Type(recv_ty) = receiver else {
                return None;
            };
            self.inherited(recv_ty, |ty| {
                candidates
                    .iter()
                    .filter(|ext| visible(ext, exported_only))
                    .find(|ext| ext.receiver == Some(ty))
                    .map(|ext| ext.entry)
            })
        };
        let of_library_type = |candidates: &[Extension], exported_only: bool| {
            candidates
                .iter()
                .filter(|ext| visible(ext, exported_only) && ext.receiver.is_none())
                .find(|ext| match receiver {
                    Extended::Named(named) => ext.extended == named,
                    Extended::Type(_) | Extended::Unknown => true,
                })
                .map(|ext| ext.entry)
        };
        self.extension_in_scope(module, name, of_receiver_type)
            .or_else(|| self.extension_in_scope(module, name, of_library_type))
    }

    /// The first extension `pick` takes of those named `name` in scope in
    /// `module`, looked for where Kotlin looks: the module's own, then those
    /// of an explicit import's module, then those of each star import. `pick`
    /// is told whether only exported ones are visible.
    fn extension_in_scope(
        &self,
        module: NodeId,
        name: &str,
        pick: impl Fn(&[Extension], bool) -> Option<usize>,
    ) -> Option<usize> {
        let declared_in = |owner: NodeId, name: &str| {
            self.module_extensions
                .get(&owner)
                .and_then(|names| names.get(name))
                .and_then(|candidates| pick(candidates, owner != module))
        };
        if let Some(found) = declared_in(module, name) {
            return Some(found);
        }
        if let Some(&imported) = self
            .module_imports
            .get(&module)
            .and_then(|imports| imports.get(name))
            && let Some(found) =
                declared_in(self.entries[imported].owner, &self.entries[imported].name)
        {
            return Some(found);
        }
        self.module_globs
            .get(&module)
            .into_iter()
            .flatten()
            .find_map(|&glob| declared_in(glob, name))
    }

    pub(super) fn member_of_type(
        &self,
        ty: usize,
        member: &str,
        prefer_method: bool,
    ) -> Option<usize> {
        self.inherited(ty, |ty| {
            let find = |members: &HashMap<usize, HashMap<String, usize>>| {
                members
                    .get(&ty)
                    .and_then(|members| members.get(member))
                    .copied()
            };
            if prefer_method {
                find(&self.type_methods)
                    .or_else(|| find(&self.type_fields))
                    .or_else(|| find(&self.type_variants))
            } else {
                find(&self.type_fields)
                    .or_else(|| find(&self.type_variants))
                    .or_else(|| find(&self.type_methods))
            }
        })
    }

    /// What `find` finds in `ty`, or else in the nearest of the types it
    /// extends and implements.
    pub(super) fn inherited(
        &self,
        ty: usize,
        find: impl Fn(usize) -> Option<usize>,
    ) -> Option<usize> {
        let mut seen = HashSet::from([ty]);
        let mut next = VecDeque::from([ty]);
        while let Some(ty) = next.pop_front() {
            if let Some(found) = find(ty) {
                return Some(found);
            }
            for &supertype in self.supertypes.get(&ty).into_iter().flatten() {
                if seen.insert(supertype) {
                    next.push_back(supertype);
                }
            }
        }
        None
    }

    fn resolve_callee(
        &self,
        module: NodeId,
        env: &Env,
        language: Language,
        callee: &Callee,
    ) -> Option<usize> {
        match callee {
            Callee::Path(segments) => self.resolve_path_in_env(module, env, segments),
            Callee::Method { receiver, method } => {
                match self.eval_receiver(module, env, language, receiver)? {
                    Found::Type(ty) => self
                        .inherited(ty, |ty| self.type_methods.get(&ty)?.get(method).copied())
                        .or_else(|| {
                            (language == Language::Kotlin)
                                .then(|| self.extension_for(module, Extended::Type(ty), method))
                                .flatten()
                        }),
                    Found::Module(target) => self.module_member(target, method),
                }
            }
        }
    }

    /// The workspace type a call returns.
    fn callee_return(
        &self,
        module: NodeId,
        env: &Env,
        language: Language,
        callee: &Callee,
    ) -> Option<usize> {
        match callee {
            Callee::Path(segments) => {
                let entry = self.resolve_path_in_env(module, env, segments)?;
                self.returned(entry)
            }
            Callee::Method { receiver, method } => {
                match self.eval_receiver(module, env, language, receiver)? {
                    Found::Type(ty) => {
                        if let Some(member) = self
                            .inherited(ty, |ty| self.type_methods.get(&ty)?.get(method).copied())
                        {
                            return self.returned(member);
                        }
                        if language == Language::Kotlin
                            && let Some(ext) =
                                self.extension_for(module, Extended::Type(ty), method)
                        {
                            return self.returned(ext);
                        }
                        TRANSPARENT_METHODS.contains(&method.as_str()).then_some(ty)
                    }
                    Found::Module(target) => self.returned(self.module_member(target, method)?),
                }
            }
        }
    }

    /// What calling `entry` gives: a function's return type, or a tuple
    /// struct itself, as `Wrap(x)` does.
    fn returned(&self, entry: usize) -> Option<usize> {
        match self.entries[entry].kind {
            DefKind::Function => self.return_types.get(&entry).copied(),
            DefKind::Type => Some(self.resolve_alias(entry)),
            _ => None,
        }
    }

    /// What `expression` evaluates to, when it is a type or a module of the
    /// workspace.
    pub(super) fn eval_receiver(
        &self,
        module: NodeId,
        env: &Env,
        language: Language,
        expression: &Recv,
    ) -> Option<Found> {
        match expression {
            Recv::SelfValue => env.get("self").copied().map(Found::Type),
            Recv::Local(name) => env
                .get(name)
                .copied()
                .or_else(|| self.implicit_self_member_type(language, env, name))
                .map(Found::Type),
            Recv::Path(segments) => {
                if let [name] = segments.as_slice() {
                    if name == "this" {
                        return env
                            .get("this")
                            .or_else(|| env.get("self"))
                            .copied()
                            .map(Found::Type);
                    }
                    if name == "self" || name == "Self" {
                        return env.get("self").copied().map(Found::Type);
                    }
                    if let Some(&ty) = env.get(name) {
                        return Some(Found::Type(ty));
                    }
                }
                let Some(entry) = self.resolve_path(module, segments) else {
                    if let [name] = segments.as_slice() {
                        return self
                            .implicit_self_member_type(language, env, name)
                            .map(Found::Type);
                    }
                    return None;
                };
                let found = &self.entries[entry];
                match found.kind {
                    DefKind::Type => Some(Found::Type(self.resolve_alias(entry))),
                    DefKind::Package | DefKind::Module => found.module.map(Found::Module),
                    _ => None,
                }
            }
            Recv::Chain { base, fields } => {
                let mut current = self.eval_receiver(module, env, language, base)?;
                let getter_properties = matches!(language, Language::Swift | Language::Kotlin);
                for field in fields {
                    current = match current {
                        Found::Type(ty) => {
                            let next = self
                                .inherited(ty, |ty| {
                                    let field = self.type_fields.get(&ty)?.get(field)?;
                                    self.field_types.get(field).copied()
                                })
                                .or_else(|| {
                                    let member = self.inherited(ty, |ty| {
                                        self.type_methods.get(&ty)?.get(field).copied()
                                    })?;
                                    match self.entries[member].kind {
                                        DefKind::Type => Some(self.resolve_alias(member)),
                                        _ if getter_properties => {
                                            self.return_types.get(&member).copied()
                                        }
                                        _ => None,
                                    }
                                })
                                .or_else(|| {
                                    (language == Language::Kotlin)
                                        .then(|| {
                                            self.extension_for(module, Extended::Type(ty), field)
                                        })
                                        .flatten()
                                        .and_then(|ext| self.return_types.get(&ext).copied())
                                })?;
                            Found::Type(next)
                        }
                        Found::Module(node) => {
                            let entry = self.module_member(node, field)?;
                            let found = &self.entries[entry];
                            match found.kind {
                                DefKind::Type => Found::Type(entry),
                                DefKind::Package | DefKind::Module => Found::Module(found.module?),
                                _ => return None,
                            }
                        }
                    };
                }
                Some(current)
            }
            Recv::Call(callee) => self
                .callee_return(module, env, language, callee)
                .map(Found::Type),
            Recv::Unknown => None,
        }
    }

    /// The workspace type of an unqualified member of `self` (Swift) or `this`
    /// (Java/Kotlin), following supertypes.
    fn implicit_self_member_type(
        &self,
        language: Language,
        env: &Env,
        name: &str,
    ) -> Option<usize> {
        let self_ty = match language {
            Language::Swift => *env.get("self")?,
            Language::Java | Language::Kotlin => *env.get("this")?,
            _ => return None,
        };
        if let Some(ty) = self.inherited(self_ty, |ty| {
            let field = self.type_fields.get(&ty)?.get(name)?;
            self.field_types.get(field).copied()
        }) {
            return Some(ty);
        }
        let member =
            self.inherited(self_ty, |ty| self.type_methods.get(&ty)?.get(name).copied())?;
        match self.entries[member].kind {
            DefKind::Type => Some(self.resolve_alias(member)),
            _ if matches!(language, Language::Swift | Language::Kotlin) => {
                self.return_types.get(&member).copied()
            }
            _ => None,
        }
    }
}

/// Standard wrapper, container and borrow methods that give back what their
/// receiver holds, when that type has no method of the name itself.
const TRANSPARENT_METHODS: &[&str] = &[
    "as_deref",
    "as_deref_mut",
    "as_mut",
    "as_ref",
    "borrow",
    "borrow_mut",
    "clone",
    "cloned",
    "copied",
    "deref",
    "deref_mut",
    "downgrade",
    "drain",
    "entry",
    "expect",
    "first",
    "first_mut",
    "get",
    "get_mut",
    "get_or_insert",
    "get_or_insert_default",
    "get_or_insert_with",
    "get_unchecked",
    "get_unchecked_mut",
    "into_inner",
    "into_iter",
    "iter",
    "iter_mut",
    "last",
    "last_mut",
    "lock",
    "ok",
    "ok_or",
    "ok_or_else",
    "or_default",
    "or_insert",
    "or_insert_with",
    "pop",
    "pop_back",
    "pop_front",
    "read",
    "remove",
    "take",
    "to_owned",
    "try_borrow",
    "try_borrow_mut",
    "try_lock",
    "try_read",
    "try_write",
    "unwrap",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "upgrade",
    "values",
    "values_mut",
    "write",
];
