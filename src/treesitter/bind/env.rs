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
use super::scope::Place;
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
#[derive(Debug, Clone, Copy)]
pub(super) struct Extension {
    pub entry: usize,
    pub receiver: usize,
    pub exported: bool,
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
            (Language::Rust, Kind::Name) => Recv::Path(self.segments(node.name())),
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

/// `ty` written on `line`, naming nothing.
fn unnamed(mut ty: ir::Type, line: u32) -> ir::Type {
    ty.symbol = None;
    ty.line = line;
    ty.args = ty.args.into_iter().map(|arg| unnamed(arg, line)).collect();
    ty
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
        let place = self.place(file, decl.scope);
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
            if let Some(resolved) = self.resolve_written(place, &ty, self_type) {
                env.insert(param.name.clone(), resolved);
            }
        }
        for binding in &decl.bindings {
            let declared = binding
                .declared
                .as_ref()
                .and_then(|ty| self.written(file, ty));
            let resolved = match (declared, &binding.init) {
                (Some(ty), _) => self.resolve_written(place, &ty, self_type),
                (None, Some(init)) => self.init_type(reader, place, &env, init),
                (None, None) => None,
            };
            if let Some(resolved) = resolved {
                env.insert(binding.name.clone(), resolved);
            }
        }
        env
    }

    /// Record Kotlin extensions (with their receiver workspace type) and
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
                let place = self.place(index, decl.scope);
                if file.language == Language::Kotlin
                    && let Some(param) = decl
                        .def
                        .params
                        .first()
                        .filter(|param| param.name == "this" && !param.receiver)
                    && let Some(ty) = param.ty.as_ref().and_then(|ty| written(file.language, ty))
                    && let Some(receiver) =
                        self.resolve_written_direct(place, &ty, self.self_type(entry))
                {
                    self.extensions.insert(entry, receiver);
                    let owner = self.entries[entry].owner;
                    self.module_extensions
                        .entry(owner)
                        .or_default()
                        .entry(decl.name.clone())
                        .or_default()
                        .push(Extension {
                            entry,
                            receiver,
                            exported: decl.def.exported,
                        });
                }
                if decl.def.kind == DefKind::Type {
                    let supertypes: Vec<usize> = decl
                        .supertypes
                        .iter()
                        .filter_map(|bound| written(file.language, bound))
                        .filter_map(|bound| self.resolve_written(place, &bound, None))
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
                    let place = self.place(index, decl.scope);
                    let env: Env = self
                        .self_type(entry)
                        .map(|ty| ("this".to_owned(), ty))
                        .into_iter()
                        .collect();
                    if let Some(ty) =
                        self.init_type(reader, place, &env, &Init::Value(body.clone()))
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

    /// The type each untyped Kotlin field holds when its value is a call of
    /// a Kotlin function of the workspace that writes what it returns: `val
    /// label = line(x)` holds what `line` returns. Taken once every file is
    /// bound, it names nothing: the field's file never writes it, and a type
    /// it does not write is no use of what it names. A Java field always
    /// writes its type. Only a type that holds whatever the call is is
    /// taken: not one of a function another language writes, whose names
    /// read otherwise, nor one of an overloaded function, which the call
    /// may not be, nor one a call fills in or a delegate stands for.
    ///
    /// The lowering takes a call of a capitalized name for a constructor;
    /// when the name is a function's, `Button()`, the type it gave names
    /// that function, and is replaced by what the function returns, or by
    /// none.
    pub(super) fn returned_field_types(
        &self,
        files: &[Lowered],
    ) -> Vec<(usize, usize, Option<ir::Type>)> {
        let mut found = Vec::new();
        let mut functions: HashMap<(NodeId, Option<usize>, &str), usize> = HashMap::new();
        for entry in self
            .entries
            .iter()
            .filter(|entry| entry.kind == DefKind::Function)
        {
            *functions
                .entry((entry.owner, entry.parent, entry.name.as_str()))
                .or_default() += 1;
        }
        for (index, file) in files.iter().enumerate() {
            if file.language != Language::Kotlin {
                continue;
            }
            let reader = Reader {
                language: file.language,
                receiver: None,
                imports: &file.imports,
            };
            for (at, decl) in file.decls.iter().enumerate() {
                let (DefKind::Field, Some(body)) = (decl.def.kind, &decl.def.body) else {
                    continue;
                };
                if file.opaque.contains(&at) {
                    continue;
                }
                let Some(Value::Call(callee)) = reader.value(body) else {
                    continue;
                };
                let entry = self.files[index].decls[at];
                let place = self.place(index, decl.scope);
                let env: Env = self
                    .self_type(entry)
                    .map(|ty| ("this".to_owned(), ty))
                    .into_iter()
                    .collect();
                let Some(function) = self
                    .resolve_callee(place, &env, reader.language, &callee)
                    .map(|function| &self.entries[function])
                    .filter(|function| function.kind == DefKind::Function)
                else {
                    continue;
                };
                let named = decl.def.ty.as_ref().map(|ty| ty.symbol.as_ref());
                if named.is_some_and(|symbol| symbol != Some(&function.symbol)) {
                    continue;
                }
                let returned = function
                    .decl
                    .filter(|_| {
                        functions[&(function.owner, function.parent, function.name.as_str())] == 1
                    })
                    .filter(|&(file, at)| {
                        files[file].language == Language::Kotlin
                            && !files[file].opaque.contains(&at)
                    })
                    .and_then(|(file, at)| files[file].decls[at].def.ty.as_ref())
                    .map(|returned| unnamed(returned.clone(), decl.def.line));
                if returned.is_some() || named.is_some() {
                    found.push((index, at, returned));
                }
            }
        }
        found
    }

    fn init_type(&self, reader: Reader<'_>, place: Place, env: &Env, init: &Init) -> Option<usize> {
        match init {
            Init::Value(node) => match reader.value(node)? {
                Value::Struct(path) => self.type_from_path(place, env, &path),
                Value::Call(callee) => self.callee_return(place, env, reader.language, &callee),
                Value::Chain { base, fields } => {
                    let chain = Recv::Chain {
                        base: Box::new(base),
                        fields,
                    };
                    match self.eval_receiver(place, env, reader.language, &chain)? {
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
                let function = self.resolve_callee(place, env, reader.language, &callee)?;
                self.return_tuple_types
                    .get(&function)?
                    .get(*index)
                    .copied()
                    .flatten()
            }
            Init::Field { path, name } => {
                let owner = self
                    .resolve_path_in_env(place, env, path)
                    .or_else(|| self.type_from_path(place, env, path))?;
                let field = self.type_fields.get(&owner)?.get(name)?;
                self.field_types.get(field).copied()
            }
            Init::VariantPayload { path, index } => {
                let variant = self.resolve_path_in_env(place, env, path)?;
                let field = self.type_fields.get(&variant)?.get(&index.to_string())?;
                self.field_types.get(field).copied()
            }
        }
    }

    fn type_from_path(&self, place: Place, env: &Env, path: &[String]) -> Option<usize> {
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
        self.resolve_written(place, &ty, None)
    }

    fn resolve_path_in_env(&self, place: Place, env: &Env, segments: &[String]) -> Option<usize> {
        if let [first, member] = segments
            && first == "Self"
        {
            let ty = *env.get("self")?;
            return self.member_of_type(ty, member, true);
        }
        if self.tree.node(place.module).language == Some(Language::Swift)
            && let Some(&self_ty) = env.get("self")
            && let Some(found) = self.resolve_nested_from(self_ty, segments)
        {
            return Some(found);
        }
        self.resolve_path(place, segments)
    }

    /// The def a path written as code names: `Self` is the type `self` is,
    /// and a local's name names no def.
    pub(super) fn path_ref(&self, place: Place, env: &Env, segments: &[String]) -> Option<usize> {
        let first = segments.first()?;
        if segments.len() == 1 {
            if first == "Self" {
                return env.get("self").copied();
            }
            if first == "self" || first == "this" || env.contains_key(first) {
                return None;
            }
        }
        self.resolve_path_in_env(place, env, segments)
    }

    /// The member `member` of what `receiver` is: a method first when it is
    /// called, a field first when it is not.
    pub(super) fn member_ref(
        &self,
        place: Place,
        env: &Env,
        language: Language,
        receiver: &Recv,
        member: &str,
        is_call: bool,
    ) -> Option<usize> {
        match self.eval_receiver(place, env, language, receiver)? {
            Found::Module(node) => self.module_member(node, member),
            Found::Type(ty) => self.member_of_type(ty, member, is_call),
        }
    }

    /// A Kotlin extension named `name` in scope at `place` whose receiver
    /// type is `recv_ty` or one of its supertypes.
    pub(super) fn extension_for(&self, place: Place, recv_ty: usize, name: &str) -> Option<usize> {
        let match_list = |candidates: &[Extension], require_exported: bool| {
            self.inherited(recv_ty, |ty| {
                candidates
                    .iter()
                    .find(|ext| ext.receiver == ty && (!require_exported || ext.exported))
                    .map(|ext| ext.entry)
            })
        };
        let module = place.module;
        if let Some(candidates) = self
            .module_extensions
            .get(&module)
            .and_then(|names| names.get(name))
            && let Some(found) = match_list(candidates, false)
        {
            return Some(found);
        }
        if let Some(imported) = self.imported(place, name) {
            if let Some(&target) = self.extensions.get(&imported)
                && self
                    .inherited(recv_ty, |ty| (ty == target).then_some(ty))
                    .is_some()
            {
                return Some(imported);
            }
            let owner = self.entries[imported].owner;
            let declared = &self.entries[imported].name;
            if let Some(candidates) = self
                .module_extensions
                .get(&owner)
                .and_then(|names| names.get(declared))
                && let Some(found) = match_list(candidates, owner != module)
            {
                return Some(found);
            }
        }
        for glob in self.globs(place) {
            if let Some(candidates) = self
                .module_extensions
                .get(&glob)
                .and_then(|names| names.get(name))
                && let Some(found) = match_list(candidates, glob != module)
            {
                return Some(found);
            }
        }
        None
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
        place: Place,
        env: &Env,
        language: Language,
        callee: &Callee,
    ) -> Option<usize> {
        match callee {
            Callee::Path(segments) => self.resolve_path_in_env(place, env, segments),
            Callee::Method { receiver, method } => {
                match self.eval_receiver(place, env, language, receiver)? {
                    Found::Type(ty) => self
                        .inherited(ty, |ty| self.type_methods.get(&ty)?.get(method).copied())
                        .or_else(|| {
                            (language == Language::Kotlin)
                                .then(|| self.extension_for(place, ty, method))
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
        place: Place,
        env: &Env,
        language: Language,
        callee: &Callee,
    ) -> Option<usize> {
        match callee {
            Callee::Path(segments) => {
                let entry = self.resolve_path_in_env(place, env, segments)?;
                self.returned(entry)
            }
            Callee::Method { receiver, method } => {
                match self.eval_receiver(place, env, language, receiver)? {
                    Found::Type(ty) => {
                        if let Some(member) = self
                            .inherited(ty, |ty| self.type_methods.get(&ty)?.get(method).copied())
                        {
                            return self.returned(member);
                        }
                        if language == Language::Kotlin
                            && let Some(ext) = self.extension_for(place, ty, method)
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

    /// What `expression` evaluates to, when it is a type or a place of the
    /// workspace.
    pub(super) fn eval_receiver(
        &self,
        place: Place,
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
                let Some(entry) = self.resolve_path(place, segments) else {
                    if let [name] = segments.as_slice()
                        && let Some(ty) = self.implicit_self_member_type(language, env, name)
                    {
                        return Some(Found::Type(ty));
                    }
                    return self
                        .qualified_start(place, env, language, expression, &[])
                        .map(|(found, _)| found);
                };
                let found = &self.entries[entry];
                match found.kind {
                    DefKind::Type => Some(Found::Type(self.resolve_alias(entry))),
                    DefKind::Package | DefKind::Module => found.module.map(Found::Module),
                    _ => None,
                }
            }
            Recv::Chain { base, fields } => self
                .eval_receiver(place, env, language, base)
                .and_then(|found| self.eval_fields(place, language, found, fields))
                .or_else(|| {
                    let (found, fields) =
                        self.qualified_start(place, env, language, base, fields)?;
                    self.eval_fields(place, language, found, fields)
                }),
            Recv::Call(callee) => self
                .callee_return(place, env, language, callee)
                .map(Found::Type),
            Recv::Unknown => None,
        }
    }

    /// What the fields `fields` of `current` are, one after another.
    fn eval_fields(
        &self,
        place: Place,
        language: Language,
        mut current: Found,
        fields: &[String],
    ) -> Option<Found> {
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
                                _ if getter_properties => self.return_types.get(&member).copied(),
                                _ => None,
                            }
                        })
                        .or_else(|| {
                            (language == Language::Kotlin)
                                .then(|| self.extension_for(place, ty, field))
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

    /// Where a Java or Kotlin chain of fields on a name starts when the
    /// name is a package's, as `p.a.Queue.LIMIT`: the type or package the
    /// longest start of the chain names, and the fields after it. The
    /// longest start, not the name alone, picks among the builds that
    /// hold its first packages. A name the code can see as anything else
    /// hides the package, as Java's obscuring rule has it, even when what
    /// it names has no such field.
    fn qualified_start<'f>(
        &self,
        place: Place,
        env: &Env,
        language: Language,
        base: &Recv,
        fields: &'f [String],
    ) -> Option<(Found, &'f [String])> {
        let Recv::Path(start) = base else {
            return None;
        };
        let first = start.first()?;
        if matches!(first.as_str(), "this" | "self" | "Self" | "super")
            || env.contains_key(first)
            || self.sees(place, first)
            || self.implicit_self_member(language, env, first).is_some()
        {
            return None;
        }
        let path: Vec<String> = start.iter().chain(fields).cloned().collect();
        (start.len()..=path.len()).rev().find_map(|end| {
            let entry = self.resolve_qualified(place, &path[..end])?;
            let found = match self.entries[entry].kind {
                DefKind::Type => Found::Type(self.resolve_alias(entry)),
                DefKind::Package | DefKind::Module => Found::Module(self.entries[entry].module?),
                _ => return None,
            };
            Some((found, &fields[end - start.len()..]))
        })
    }

    /// The unqualified member of `self` (Swift) or `this` (Java/Kotlin) a
    /// name is, following supertypes, whether or not its type is known.
    fn implicit_self_member(&self, language: Language, env: &Env, name: &str) -> Option<usize> {
        let self_ty = match language {
            Language::Swift => *env.get("self")?,
            Language::Java | Language::Kotlin => *env.get("this")?,
            _ => return None,
        };
        self.inherited(self_ty, |ty| {
            self.type_fields
                .get(&ty)
                .and_then(|fields| fields.get(name))
                .or_else(|| self.type_methods.get(&ty)?.get(name))
                .copied()
        })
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
