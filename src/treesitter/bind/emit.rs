//! The last pass: a symbol for every def, the symbol of what each node and
//! type that asks names, and the workspace's IR.
//!
//! A def's symbol is its module's path and its name there, so it reads as
//! what it is: `deslop::lint::Finding::message`. A name no def of the
//! workspace answers is written as the path its file imports it by, when
//! that is a path at all, so a reader can match what lies outside the
//! workspace, such as the clock: `std::thread::sleep`.

use std::collections::HashMap;

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::tree::NodeId;
use crate::treesitter::lowered::{ASK, Import, ImportKind, InlineModule, Lowered, Scope, asks};

use super::Binder;
use super::env::{Env, Extended, Found, Outside, Reader, Recv};
use super::lambda::Lambda;
use super::scope::Place;

/// Where the code being bound is written.
struct Site<'a> {
    place: Place,
    env: &'a Env,
    cpp: Option<super::cpp::Site<'a>>,
    /// The Kotlin locals declared with a type outside the workspace.
    outside: &'a Outside,
    scope: Scope,
    reader: Reader<'a>,
    /// Inside a Swift instance method, computed property, `init`, or `deinit`.
    swift_implicit_self: bool,
    /// Inside a Java or Kotlin instance method, constructor, extension,
    /// field initializer, or type initializer block with an implicit `this`.
    jvm_implicit_this: bool,
    /// The type of the def's own `this`, when it has one.
    this: Option<usize>,
    /// The type the def is written in, whose Kotlin member extensions are
    /// in scope in it.
    class: Option<usize>,
    /// The receivers of the Kotlin lambdas around the code, innermost
    /// first: each a workspace type, or `None` when it is unknown.
    receivers: &'a [Option<usize>],
    imports: &'a [Import],
    inline_modules: &'a [InlineModule],
}

impl Binder {
    /// A symbol for every def: modules first, then each file's declarations
    /// in order, each made unique by a `#2`, `#3` when it would not be.
    pub(super) fn name_symbols(&mut self, definitions: &[usize], files: &[Lowered]) {
        for &entry in definitions {
            let symbol = self.symbol_for(entry, files);
            let mut unique = symbol.clone();
            let mut count = 1;
            while self.symbols.contains(&unique) {
                count += 1;
                unique = format!("{symbol}#{count}");
            }
            self.symbols.insert(unique.clone());
            self.entries[entry].symbol = unique;
        }
    }

    fn symbol_for(&self, entry: usize, files: &[Lowered]) -> String {
        let found = &self.entries[entry];
        if let Some(module) = found.module {
            return self.tree.display(module);
        }
        let module = self.module_symbol(found.owner);
        let Some((file, at)) = found.decl else {
            return format!("{module}::{}", found.name);
        };
        let decl = &files[file].decls[at];
        if decl.def.kind == DefKind::Impl {
            let ty = self.written_text(file, decl.def.ty.as_ref());
            return match self.written_text(file, decl.def.implements.as_ref()) {
                Some(trait_name) => {
                    format!("{module}::impl {trait_name} for {}", ty.unwrap_or_default())
                }
                None => format!("{module}::impl {}", ty.unwrap_or_default()),
            };
        }
        let written_in = decl.parent.map(|parent| self.files[file].decls[parent]);
        match written_in {
            // A field of a variant is named under it: `Kind::Ready::0`.
            Some(parent) if self.entries[parent].kind == DefKind::Variant => {
                format!("{}::{}", self.entries[parent].symbol, decl.name)
            }
            // What an `impl` block for no type of the workspace holds is
            // named under the block.
            Some(parent)
                if self.entries[parent].kind == DefKind::Impl && found.parent.is_none() =>
            {
                format!("{}::{}", self.entries[parent].symbol, decl.name)
            }
            _ => format!("{module}::{}", found.name),
        }
    }

    /// The last segment a declared type is written with.
    fn written_text(&self, file: usize, ty: Option<&ir::Type>) -> Option<String> {
        self.written(file, ty?)?.path.last().cloned()
    }

    /// The symbol of a package or a module; `.` for the workspace.
    fn module_symbol(&self, module: NodeId) -> String {
        self.module_entries.get(&module).map_or_else(
            || self.tree.display(module),
            |&entry| self.entries[entry].symbol.clone(),
        )
    }

    /// The symbol of every node and type in file `index` that asks for one.
    pub(super) fn bind_file(&self, index: usize, file: &mut Lowered) {
        let Lowered {
            language,
            imports,
            inline_modules,
            decls,
            bodies,
            ..
        } = file;
        let language = *language;
        let file_reader = Reader {
            language,
            receiver: None,
            imports,
        };
        for (at, decl) in decls.iter_mut().enumerate() {
            let receiver = decl
                .def
                .params
                .first()
                .filter(|param| param.receiver)
                .map(|param| param.name.clone());
            let reader = Reader {
                receiver: receiver.as_deref(),
                ..file_reader
            };
            let env = if decl.def.kind == DefKind::Impl || language == Language::Cpp {
                Env::new()
            } else {
                self.local_env(index, decl, self.files[index].decls[at], reader)
            };
            let outside = match (language, decl.def.kind) {
                (Language::Kotlin, kind) if kind != DefKind::Impl => {
                    self.outside_locals(index, decl, self.files[index].decls[at])
                }
                _ => Outside::new(),
            };
            let swift_implicit_self = language == Language::Swift
                && (receiver.as_deref() == Some("self")
                    || (decl.def.kind == DefKind::Function
                        && decl.name == "init"
                        && env.contains_key("self")));
            let jvm_implicit_this = matches!(language, Language::Java | Language::Kotlin)
                && (decl.def.params.first().is_some_and(|p| p.name == "this")
                    || matches!(decl.def.kind, DefKind::Type | DefKind::Field));
            let mut site = Site {
                place: self.place(index, decl.scope),
                env: &env,
                cpp: (language == Language::Cpp)
                    .then(|| self.cpp_site(index, at, &decl.def.params)),
                outside: &outside,
                scope: decl.scope,
                reader,
                swift_implicit_self,
                jvm_implicit_this,
                this: env.get("this").copied(),
                class: self.entries[self.files[index].decls[at]].parent,
                receivers: &[],
                imports,
                inline_modules,
            };
            let def = &mut decl.def;
            let types = def
                .ty
                .iter_mut()
                .chain(&mut def.implements)
                .chain(def.params.iter_mut().filter_map(|param| param.ty.as_mut()))
                .chain(&mut def.bounds);
            for ty in types {
                self.bind_type(&site, ty);
            }
            let defaults = def
                .params
                .iter_mut()
                .filter_map(|param| param.default.as_mut());
            for node in def
                .annotations
                .iter_mut()
                .chain(defaults)
                .chain(&mut def.body)
            {
                self.bind_body(&mut site, node);
            }
        }
        let empty = Env::new();
        let no_outside = Outside::new();
        for (scope, body) in bodies.iter_mut() {
            let mut site = Site {
                place: self.place(index, *scope),
                env: &empty,
                cpp: (language == Language::Cpp).then(|| self.cpp_site(index, decls.len(), &[])),
                outside: &no_outside,
                scope: *scope,
                reader: file_reader,
                swift_implicit_self: false,
                jvm_implicit_this: false,
                this: None,
                class: None,
                receivers: &[],
                imports,
                inline_modules,
            };
            self.bind_body(&mut site, body);
        }
    }

    fn bind_type(&self, site: &Site<'_>, ty: &mut ir::Type) {
        if let Some(cpp) = &site.cpp {
            self.bind_cpp_type(cpp, ty);
            return;
        }
        super::types::resolve_type(ty, &|ty| {
            let path = site.reader.segments(&ty.name);
            self.path_symbol(site, &path, false)
        });
    }

    fn bind_body(&self, site: &mut Site<'_>, node: &mut ir::Node) {
        if let Some(cpp) = &mut site.cpp {
            self.bind_cpp_node(cpp, node, false);
        } else {
            self.bind_node(site, node, None, None);
        }
    }

    /// Bind `node` and what is inside it. `args`: it is what a call of that
    /// many arguments calls; `new`: the struct literal it is a field of.
    fn bind_node(
        &self,
        site: &Site<'_>,
        node: &mut ir::Node,
        args: Option<usize>,
        new: Option<&str>,
    ) {
        if site.reader.language == Language::Kotlin && node.kind == Kind::Closure {
            self.bind_closure(site, node, &Lambda::default());
            return;
        }
        let callee = args.is_some();
        // In Swift, Java and Kotlin, bind a `Field`'s receiver child first so
        // implicit `self`/`this` bases (`items.add(x)`) are rewritten to
        // `Field("items", [Local("self"/"this")])` before `field_path` or
        // receiver chain evaluation inspects them.
        let children_first = matches!(
            site.reader.language,
            Language::Swift | Language::Java | Language::Kotlin
        ) && node.kind == Kind::Field;
        if children_first {
            for child in &mut node.children {
                self.bind_node(site, child, None, None);
            }
        }
        if asks(node.symbol.as_ref()) {
            // Swift allows implicit `self.` member access inside methods,
            // computed properties, and initializers. Materialize instance
            // members as `Field(name, [Local("self")])` so field-leak and
            // wrapper analysis read them identically to explicit `self.x`.
            if site.reader.language == Language::Swift
                && node.kind == Kind::Name
                && !node.name().contains('.')
                && !site.env.contains_key(node.name())
                && let Some(&self_ty) = site.env.get("self")
                && let Some(entry) = self.member_of_type(self_ty, node.name(), callee)
            {
                let kind = self.entries[entry].kind;
                let is_instance = matches!(kind, DefKind::Field | DefKind::Function);
                if site.swift_implicit_self && is_instance {
                    node.kind = Kind::Field;
                    node.symbol = Some(self.entries[entry].symbol.clone());
                    if node.children.is_empty() {
                        node.children
                            .push(ir::Node::named(Kind::Local, node.line, "self"));
                    }
                    if let Some(ty) = &mut node.ty {
                        self.bind_type(site, ty);
                    }
                    return;
                }
                if !is_instance || (!site.swift_implicit_self && kind == DefKind::Function) {
                    node.symbol = Some(self.entries[entry].symbol.clone());
                    if let Some(ty) = &mut node.ty {
                        self.bind_type(site, ty);
                    }
                    return;
                }
            }
            // Java and Kotlin allow bare access to inherited members, to
            // members of a Kotlin extension receiver and of a lambda's
            // receiver. Materialize fields and methods as
            // `Field(name, [Local("this")])` so `place_access` and receiver
            // chains treat them identically to direct class members. A
            // Kotlin extension called bare stays a name. Kotlin's lowering
            // writes a local in scope as one, so a name is none.
            if matches!(site.reader.language, Language::Java | Language::Kotlin)
                && node.kind == Kind::Name
                && !node.name().contains('.')
                && (site.reader.language == Language::Kotlin || !site.env.contains_key(node.name()))
                && let Some((entry, receiver)) = self.implicit_member(site, node.name(), callee)
            {
                let kind = self.entries[entry].kind;
                if matches!(kind, DefKind::Field | DefKind::Function) && !self.is_extension(entry) {
                    node.kind = Kind::Field;
                    if node.children.is_empty() {
                        let mut this = ir::Node::named(Kind::Local, node.line, "this");
                        this.ty = receiver.map(|ty| self.named(ty, node.line));
                        node.children.push(this);
                    }
                }
                node.symbol = self
                    .overload(entry, args)
                    .map(|entry| self.entries[entry].symbol.clone());
                if let Some(ty) = &mut node.ty {
                    self.bind_type(site, ty);
                }
                return;
            }
            node.symbol = match node.kind {
                Kind::Field => {
                    let value = node
                        .children
                        .first()
                        .map(|value| site.reader.receiver(value));
                    let found = value
                        .as_ref()
                        .and_then(|value| {
                            self.member_ref(
                                site.place,
                                site.env,
                                site.reader.language,
                                value,
                                node.name(),
                                callee,
                            )
                        })
                        .or_else(|| self.extension(site, value.as_ref(), node.name()));
                    match found {
                        Some(entry) => self
                            .overload(entry, args)
                            .map(|entry| self.entries[entry].symbol.clone()),
                        // Go, Python, TypeScript and Swift write a module's or
                        // external type's member as a field of its name.
                        None if site.reader.language != Language::Rust => {
                            field_path(node).and_then(|path| self.external(site, &path, callee))
                        }
                        None => None,
                    }
                }
                Kind::Init => {
                    let value = Recv::Path(site.reader.segments(new.unwrap_or_default()));
                    self.member_ref(
                        site.place,
                        site.env,
                        site.reader.language,
                        &value,
                        node.name(),
                        false,
                    )
                    .map(|entry| self.entries[entry].symbol.clone())
                }
                _ => {
                    let path = site.reader.segments(node.name());
                    match self.path_ref(site.place, site.env, &path) {
                        Some(entry) => self
                            .overload(entry, args)
                            .map(|entry| self.entries[entry].symbol.clone()),
                        None => self.external(site, &path, callee),
                    }
                }
            };
        }
        if let Some(ty) = &mut node.ty {
            self.bind_type(site, ty);
        }
        if !children_first {
            let kind = node.kind;
            let name = node.name.clone();
            let given = node.children.len().saturating_sub(1);
            for at in 0..node.children.len() {
                // A lambda passed to a Kotlin call takes what its callee,
                // bound before it, says; one a typed local holds, what the
                // local's function type says.
                let lambda = (site.reader.language == Language::Kotlin
                    && node.children[at].kind == Kind::Closure)
                    .then(|| match kind {
                        Kind::Call if at > 0 => {
                            Some(self.lambda(site.place, site.env, site.reader, &node.children, at))
                        }
                        Kind::Let => node
                            .ty
                            .as_ref()
                            .and_then(|ty| self.lambda_type(site.place, ty)),
                        _ => None,
                    })
                    .flatten();
                let child = &mut node.children[at];
                match lambda {
                    Some(lambda) => self.bind_closure(site, child, &lambda),
                    None => {
                        let new = (kind == Kind::New).then_some(name.as_deref()).flatten();
                        let args = (kind == Kind::Call && at == 0).then_some(given);
                        self.bind_node(site, child, args, new);
                    }
                }
            }
        }
    }

    /// Bind a Kotlin lambda, which takes what `lambda` says, in a scope of
    /// its own.
    fn bind_closure(&self, site: &Site<'_>, node: &mut ir::Node, lambda: &Lambda) {
        let receivers: Vec<Option<usize>> = lambda
            .receiver
            .into_iter()
            .chain(site.receivers.iter().copied())
            .collect();
        // Past a receiver of unknown type the def's own `this` is out of
        // reach: that receiver may have any member.
        let own = site.this.filter(|_| !receivers.contains(&None));
        let env = self.lambda_env(site.place, site.env, site.reader, own, node, lambda);
        // A lambda's receiver is its `this`, not the value of a type outside
        // the workspace an extension's `this` is.
        let mut outside = None;
        if lambda.receiver.is_some() && site.outside.contains_key("this") {
            let mut without = site.outside.clone();
            without.remove("this");
            outside = Some(without);
        }
        let inner = Site {
            env: &env,
            outside: outside.as_ref().unwrap_or(site.outside),
            receivers: &receivers,
            cpp: None,
            ..*site
        };
        if let Some(ty) = &mut node.ty {
            self.bind_type(&inner, ty);
        }
        for child in &mut node.children {
            self.bind_node(&inner, child, None, None);
        }
    }

    /// The member of an implicit receiver that a bare name in Java or
    /// Kotlin is, before anything of its module, the innermost receiver
    /// first: each Kotlin lambda's around the code, then the def's own
    /// `this`. A member is one the type has from its supertypes too, or a
    /// Kotlin extension of it; a member the class declares itself its
    /// lowering already writes on `this`, out of a lambda. A receiver of
    /// unknown type ends the search: it may have the member, so a name
    /// past it names nothing rather than a guess. A member the code may
    /// not see, of a receiver that is not its own `this`, names
    /// nothing when a receiver around has the name too: which one the code
    /// sees is unknown. With the member comes the type of the receiver that
    /// has it, unless that is the innermost, which `this` is.
    fn implicit_member(
        &self,
        site: &Site<'_>,
        name: &str,
        callee: bool,
    ) -> Option<(usize, Option<usize>)> {
        // The search ends at a receiver of unknown type, which may have it.
        let known = site.receivers.iter().map_while(|&receiver| receiver);
        let own = site.jvm_implicit_this && site.receivers.iter().all(Option::is_some);
        let receivers: Vec<usize> = known.chain(site.this.filter(|_| own)).collect();
        let member = |ty: usize| {
            self.member_of_type(ty, name, callee).or_else(|| {
                (site.reader.language == Language::Kotlin)
                    .then(|| self.extension_for(site.place, Extended::Type(ty), name))
                    .flatten()
                    .filter(|&extension| self.extension_in_scope(site, extension, &receivers))
            })
        };
        let innermost = site.receivers.first().copied().unwrap_or(site.this);
        for (depth, &ty) in receivers.iter().enumerate() {
            let Some(found) = member(ty) else {
                continue;
            };
            let hidden = !self.entries[found].exported && self.entries[found].parent != site.this;
            if hidden
                && receivers[depth + 1..]
                    .iter()
                    .any(|&outer| member(outer).is_some_and(|other| other != found))
            {
                return None;
            }
            return Some((found, (Some(ty) != innermost).then_some(ty)));
        }
        None
    }

    /// Whether a Kotlin extension is in scope at `site` with these
    /// receivers around: one declared in a class only where an instance of
    /// the class is one, or in the class.
    fn extension_in_scope(&self, site: &Site<'_>, extension: usize, receivers: &[usize]) -> bool {
        self.entries[extension].parent.is_none_or(|owner| {
            receivers.iter().copied().chain(site.class).any(|receiver| {
                self.inherited(receiver, |ty| (ty == owner).then_some(ty))
                    .is_some()
            })
        })
    }

    /// The type `ty` as Kotlin code names it, carried by the `this` of a
    /// receiver around the innermost: `local this` of `Queue.Inner` is
    /// `this@Inner`.
    fn named(&self, ty: usize, line: u32) -> ir::Type {
        ir::Type::new(self.entries[ty].name.replace("::", "."), line)
    }

    /// The Kotlin extension in scope at `site` that a call on `receiver`
    /// calls. A name that is no local and nothing of the workspace, written
    /// with a capital, is a class or an object outside it.
    fn extension(&self, site: &Site<'_>, receiver: Option<&Recv>, name: &str) -> Option<usize> {
        if site.reader.language != Language::Kotlin {
            return None;
        }
        let receiver = receiver?;
        let extended =
            match self.eval_receiver(site.place, site.env, site.reader.language, receiver) {
                Some(Found::Type(ty)) => Extended::Type(ty),
                Some(Found::Module(_)) => return None,
                None => match receiver {
                    Recv::Local(name) if let Some(declared) = site.outside.get(name) => {
                        Extended::Value(declared)
                    }
                    Recv::Path(path)
                        if let [name] = path.as_slice()
                            && let Some(declared) = site.outside.get(name) =>
                    {
                        Extended::Value(declared)
                    }
                    Recv::Path(path)
                        if self.path_ref(site.place, site.env, path).is_none()
                            && let Some(last) = path.last()
                            && last.chars().next().is_some_and(char::is_uppercase) =>
                    {
                        Extended::Class(last)
                    }
                    _ => Extended::Unknown,
                },
            };
        self.extension_for(site.place, extended, name)
    }

    /// The symbol of the def a path names, or the path it stands for outside
    /// the workspace.
    fn path_symbol(&self, site: &Site<'_>, path: &[String], callee: bool) -> Option<ir::Symbol> {
        match self.path_ref(site.place, site.env, path) {
            Some(entry) => Some(self.entries[entry].symbol.clone()),
            None => self.external(site, path, callee),
        }
    }

    /// The path outside the workspace that `path` names: its first segment
    /// read through the imports of the module it is written in and those
    /// around it, or, in Rust, Python, Java and Kotlin, the path as written
    /// when it has more than one segment. Go writes the package's import
    /// path, and TypeScript the specifier imported from, or the path as
    /// written.
    fn external(&self, site: &Site<'_>, path: &[String], callee: bool) -> Option<ir::Symbol> {
        let (first, rest) = path.split_first()?;
        if site.reader.language == Language::TypeScript {
            let symbol = std::iter::once(specified(site, first).unwrap_or_else(|| first.clone()))
                .chain(rest.iter().cloned())
                .collect::<Vec<_>>()
                .join(".");
            return (!self.symbols.contains(&symbol)).then_some(symbol);
        }
        if site.reader.language == Language::Python {
            let mut full = match imported(site, first) {
                Some(full) => full,
                None if rest.is_empty() => return None,
                None => vec![first.clone()],
            };
            full.extend(rest.iter().cloned());
            let symbol = full.join(".");
            return (!full.is_empty() && !self.symbols.contains(&symbol)).then_some(symbol);
        }
        if matches!(site.reader.language, Language::Java | Language::Kotlin) {
            let mut full = match imported(site, first) {
                Some(full) => full,
                // What a star import of a package outside the workspace may
                // give: `delay(100)` after `import kotlinx.coroutines.*`.
                None if rest.is_empty()
                    && callee
                    && self.outside_globs(site.imports).next().is_some() =>
                {
                    vec![first.clone()]
                }
                None if rest.is_empty() => return None,
                // A class of the workspace with no member of the name.
                None if self
                    .path_ref(site.place, site.env, std::slice::from_ref(first))
                    .is_some() =>
                {
                    return None;
                }
                None => vec![first.clone()],
            };
            full.extend(rest.iter().cloned());
            if self.in_jvm_package(&full) {
                return None;
            }
            let symbol = full.join(".");
            return (!self.symbols.contains(&symbol)).then_some(symbol);
        }
        if site.reader.language == Language::Go {
            let package = imported(site, first)?.join("/");
            let inside = self.package_names.keys().any(|name| {
                package
                    .strip_prefix(name.as_str())
                    .is_some_and(|below| below.is_empty() || below.starts_with('/'))
            });
            if inside {
                return None;
            }
            let symbol = std::iter::once(package)
                .chain(rest.iter().cloned())
                .collect::<Vec<_>>()
                .join(".");
            return (!self.symbols.contains(&symbol)).then_some(symbol);
        }
        if site.reader.language == Language::Swift {
            if matches!(first.as_str(), "self" | "Self" | "super" | "")
                || first.starts_with('.')
                || self.package_names.contains_key(first)
                || self
                    .path_ref(site.place, site.env, std::slice::from_ref(first))
                    .is_some()
            {
                return None;
            }
            let mut full = match imported(site, first) {
                Some(full) => full,
                None if rest.is_empty() && callee => vec![first.clone()],
                None if !rest.is_empty()
                    && first.chars().next().is_some_and(char::is_uppercase) =>
                {
                    vec![first.clone()]
                }
                None => return None,
            };
            if full
                .first()
                .is_some_and(|head| self.package_names.contains_key(head))
            {
                return None;
            }
            full.extend(rest.iter().cloned());
            let symbol = full.join(".");
            return (!self.symbols.contains(&symbol) && symbol != ASK).then_some(symbol);
        }
        if matches!(first.as_str(), "crate" | "self" | "super" | "Self" | "")
            || self.package_names.contains_key(first)
        {
            return None;
        }
        let mut full = match imported(site, first) {
            Some(full) => full,
            None if rest.is_empty() => return None,
            None => vec![first.clone()],
        };
        if full
            .first()
            .is_some_and(|first| matches!(first.as_str(), "crate" | "self" | "super"))
            || full
                .first()
                .is_some_and(|first| self.package_names.contains_key(first))
        {
            return None;
        }
        full.extend(rest.iter().cloned());
        let symbol = full.join("::");
        (!self.symbols.contains(&symbol) && symbol != ASK).then_some(symbol)
    }

    /// The packages and classes outside the workspace that Java or Kotlin
    /// `imports` take every name of: `java.time` for `import java.time.*`.
    fn outside_globs<'i>(&'i self, imports: &'i [Import]) -> impl Iterator<Item = &'i [String]> {
        imports
            .iter()
            .filter(|import| {
                matches!(import.kind, ImportKind::Glob) && !self.in_jvm_package(&import.path)
            })
            .map(|import| import.path.as_slice())
    }

    /// Whether a Java or Kotlin path starts in a package of the workspace:
    /// its first segments are the package's directories, and the next is
    /// what one of them declares, or there is no next.
    fn in_jvm_package(&self, path: &[String]) -> bool {
        self.package_names.values().any(|&package| {
            if !matches!(
                self.tree.node(package).language,
                Some(Language::Java | Language::Kotlin)
            ) {
                return false;
            }
            let mut module = package;
            for (at, segment) in path.iter().enumerate() {
                match self.tree.find_child_by_name(module, segment) {
                    Some(child) => module = child,
                    None => {
                        return at > 0
                            && self
                                .module_decls
                                .get(&module)
                                .is_some_and(|decls| decls.contains_key(segment));
                    }
                }
            }
            true
        })
    }

    /// The workspace's IR, out of the bound files.
    pub(super) fn emit(&self, definitions: Vec<usize>, files: Vec<Lowered>) -> ir::Workspace {
        let mut module_bodies: HashMap<NodeId, (String, u32, Vec<ir::Node>)> = HashMap::new();
        let mut out_files = Vec::new();
        let mut decl_defs: Vec<Option<ir::Def>> = Vec::new();
        decl_defs.resize_with(self.entries.len(), || None);
        for (index, file) in files.into_iter().enumerate() {
            let context = &self.files[index];
            let mut body = None;
            for (scope, node) in file.bodies {
                match scope {
                    Scope::File => body = Some(node),
                    Scope::Inline(_) => {
                        let module = self.scope_of(index, scope);
                        let line = node.line;
                        let entry = module_bodies
                            .entry(module)
                            .or_insert_with(|| (file.path.clone(), line, Vec::new()));
                        entry.2.push(node);
                    }
                }
            }
            for (at, inline) in file.inline_modules.iter().enumerate() {
                let module = self.scope_of(index, Scope::Inline(at));
                module_bodies
                    .entry(module)
                    .or_insert_with(|| (file.path.clone(), inline.line, Vec::new()))
                    .1 = inline.line;
            }
            for (at, decl) in file.decls.into_iter().enumerate() {
                let entry = context.decls[at];
                let mut part = decl.def;
                match &mut decl_defs[entry] {
                    Some(def) => {
                        // The def is where its entry was made.
                        if self.entries[entry].decl == Some((index, at)) {
                            std::mem::swap(def, &mut part);
                        }
                        join(def, part);
                    }
                    first => *first = Some(part),
                }
            }
            out_files.push(ir::File {
                path: file.path,
                lines: file.lines,
                module: self.module_symbol(context.module),
                test: context.test,
                bench: context.bench,
                globs: match file.language {
                    Language::Java | Language::Kotlin => self
                        .outside_globs(&file.imports)
                        .map(|path| path.join("."))
                        .collect(),
                    _ => Vec::new(),
                },
                body,
            });
        }
        let root = self.tree.root();
        let mut defs = Vec::with_capacity(definitions.len());
        for at in definitions {
            let entry = &self.entries[at];
            let inside = Some(entry.owner)
                .filter(|&owner| owner != root)
                .map(|owner| self.module_symbol(owner));
            let of = entry
                .parent
                .map(|parent| self.entries[parent].symbol.clone());
            let def = match (entry.module, decl_defs[at].take()) {
                (Some(module), _) => {
                    let node = self.tree.node(module);
                    let mut def =
                        ir::Def::new(entry.symbol.clone(), entry.kind, entry.name.clone());
                    def.inside = inside;
                    def.test = node.test;
                    if entry.kind == DefKind::Package {
                        def.language = node.language.map(|language| language.name().to_owned());
                    }
                    if let Some((file, line, bodies)) = module_bodies.remove(&module) {
                        def.file = Some(file);
                        def.line = line;
                        def.body = match bodies.len() {
                            0 => None,
                            1 => bodies.into_iter().next(),
                            _ => Some(ir::Node::new(Kind::Block, line).with(bodies)),
                        };
                    }
                    def
                }
                (None, Some(mut def)) => {
                    def.symbol = entry.symbol.clone();
                    def.name = entry.name.clone();
                    def.inside = inside;
                    def.of = of;
                    def
                }
                (None, None) => ir::Def::new(entry.symbol.clone(), entry.kind, entry.name.clone()),
            };
            defs.push(def);
        }
        ir::Workspace {
            version: ir::VERSION,
            producer: "deslop-please".to_owned(),
            files: out_files,
            defs,
        }
    }
}

/// Add to `def` what another part of it says: a C# `partial` type is one def.
/// What the other says is given the line of `def`, whose file it is not in.
fn join(def: &mut ir::Def, mut part: ir::Def) {
    fn move_node(node: &mut ir::Node, line: u32) {
        node.line = line;
        if let Some(ty) = &mut node.ty {
            move_type(ty, line);
        }
        for child in &mut node.children {
            move_node(child, line);
        }
    }
    fn move_type(ty: &mut ir::Type, line: u32) {
        ty.line = line;
        for arg in &mut ty.args {
            move_type(arg, line);
        }
    }
    let line = def.line;
    let nodes = part.annotations.iter_mut().chain(&mut part.body);
    nodes.for_each(|node| move_node(node, line));
    part.bounds.iter_mut().for_each(|ty| move_type(ty, line));
    def.exported |= part.exported;
    def.bounds.append(&mut part.bounds);
    def.annotations.append(&mut part.annotations);
    match (&mut def.body, part.body) {
        (Some(body), Some(part)) => body.children.extend(part.children),
        (body @ None, part) => *body = part,
        _ => {}
    }
}

/// The path `name` stands for at `site`, by an import in its module or in
/// one around it in the same file.
fn imported(site: &Site<'_>, name: &str) -> Option<Vec<String>> {
    let mut scope = Some(site.scope);
    while let Some(current) = scope {
        let found = site
            .imports
            .iter()
            .filter(|import| import.scope == current)
            .find_map(|import| {
                binding(import, site.reader.language).filter(|(alias, _)| *alias == name)
            });
        if let Some((_, path)) = found {
            return Some(path);
        }
        scope = match current {
            Scope::File => None,
            Scope::Inline(index) => site.inline_modules.get(index).map(|module| module.parent),
        };
    }
    None
}

/// What a TypeScript import of `name` stands for: the module it is imported
/// from, `node:` left off, and the name imported there:
/// `timers/promises.setTimeout`.
fn specified(site: &Site<'_>, name: &str) -> Option<String> {
    let import = site.imports.iter().find(|import| match &import.kind {
        ImportKind::Named { name: named, alias } => alias.as_deref().unwrap_or(named) == name,
        ImportKind::Namespace { alias } | ImportKind::Default { alias } => alias == name,
        ImportKind::Glob | ImportKind::SideEffect | ImportKind::Include { .. } => false,
    })?;
    let specifier = import.specifier.as_deref()?;
    let module = specifier.strip_prefix("node:").unwrap_or(specifier);
    Some(match &import.kind {
        ImportKind::Named { name, .. } => format!("{module}.{name}"),
        _ => module.to_owned(),
    })
}

/// The name an import binds, and the path it stands for.
fn binding(import: &Import, language: Language) -> Option<(&str, Vec<String>)> {
    let mut path = match (&import.specifier, language) {
        // `node:timers/promises` is `timers/promises`.
        (Some(specifier), Language::TypeScript) => {
            let specifier = specifier.strip_prefix("node:").unwrap_or(specifier);
            specifier.split('/').map(str::to_owned).collect()
        }
        _ => import.path.clone(),
    };
    match &import.kind {
        ImportKind::Namespace { alias } | ImportKind::Default { alias } => Some((alias, path)),
        ImportKind::Named { name, alias } => {
            // Rust and Swift write the name in the path: `use std::time::Instant as Now`,
            // `import struct Core.Queue`.
            if !matches!(language, Language::Rust | Language::Swift) {
                path.push(name.clone());
            }
            Some((alias.as_deref().unwrap_or(name), path))
        }
        ImportKind::Glob | ImportKind::SideEffect | ImportKind::Include { .. } => None,
    }
}

/// The path a chain of fields on a name writes: `time.Sleep`.
pub(super) fn field_path(node: &ir::Node) -> Option<Vec<String>> {
    let mut path = Vec::new();
    let mut current = node;
    while current.kind == Kind::Field {
        path.push(current.name().to_owned());
        current = current.children.first()?;
    }
    if current.kind != Kind::Name || current.name().is_empty() {
        return None;
    }
    path.push(current.name().to_owned());
    path.reverse();
    Some(path)
}
