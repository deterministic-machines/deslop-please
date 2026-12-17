//! C++ declarations are visible through textual includes. The directory owns
//! the code for architecture checks; lookup uses each file's headers instead.

use super::Binder;
use crate::ir::{DefKind, Form, Kind, Node, Param, Type};
use crate::treesitter::lang::cpp::ANONYMOUS_NAMESPACE;
use crate::treesitter::lowered::{Lowered, asks};
use std::collections::HashMap;

/// The class of a value and its built-in pointer indirections. An arrow
/// on a class value calls operator->; only raw pointer dereferences are known.
#[derive(Clone, Copy)]
pub(super) struct ValueType {
    class: usize,
    pointers: usize,
}

impl Binder {
    pub(super) fn index_cpp(&mut self, files: &mut [Lowered]) {
        for &i in self.cpp_visible.keys() {
            for (&entry, decl) in self.files[i].decls.iter().zip(&files[i].decls) {
                self.cpp_names
                    .entry(self.entries[entry].name.clone())
                    .or_default()
                    .push(entry);
                if decl.def.kind == DefKind::Type && !decl.supertypes.is_empty() {
                    self.cpp_derived.insert(entry);
                }
            }
        }
        // A definition may see repeated declarations in several headers. Only
        // fold a declaration if exactly one matching definition sees it.
        let mut definitions = HashMap::<usize, Vec<usize>>::new();
        for (&i, visible) in &self.cpp_visible {
            for (at, decl) in files[i].decls.iter().enumerate() {
                if decl.signature.is_none() || decl.def.body.is_none() {
                    continue;
                }
                let entry = self.files[i].decls[at];
                for &candidate in &self.cpp_names[&self.entries[entry].name] {
                    let (f, d) = self.entries[candidate].decl.unwrap();
                    let prototype = &files[f].decls[d];
                    if visible.contains_key(&f)
                        && prototype.def.body.is_none()
                        && prototype.signature == decl.signature
                        && (i == f || prototype.parent.is_some() || prototype.def.exported)
                    {
                        definitions.entry(candidate).or_default().push(entry);
                    }
                }
            }
        }
        let mut bodies = HashMap::<usize, Vec<usize>>::new();
        for (prototype, defs) in definitions {
            let [body] = defs.as_slice() else { continue };
            bodies.entry(*body).or_default().push(prototype);
        }
        for (body, prototypes) in bodies {
            let prototype = prototypes[0];
            let parent = self.entries[prototype].parent;
            if prototypes.iter().any(|&p| self.entries[p].parent != parent) {
                continue;
            }
            let (f, d) = self.entries[prototype].decl.unwrap();
            let (bf, bd) = self.entries[body].decl.unwrap();
            let proto = &files[f].decls[d].def;
            let receiver = proto.params.first().is_some_and(|p| p.receiver);
            let public = proto.exported;
            let def = &mut files[bf].decls[bd].def;
            if !receiver && def.params.first().is_some_and(|p| p.receiver) {
                def.params.remove(0);
            }
            def.exported = public;
            self.entries[body].parent = parent;
            for prototype in prototypes {
                self.redeclarations.insert(prototype, body);
            }
        }
        // `void a::b() {}` defines a member only if `a` is a class; otherwise
        // it defines a function of namespace `a`, which has no `this`.
        let cpp_files: Vec<usize> = self.cpp_visible.keys().copied().collect();
        for i in cpp_files {
            for (at, decl) in files[i].decls.iter_mut().enumerate() {
                let entry = self.files[i].decls[at];
                if self.redeclarations.contains_key(&entry) || self.entries[entry].parent.is_some()
                {
                    continue;
                }
                let Some(owner) = decl
                    .def
                    .params
                    .first()
                    .filter(|param| param.receiver)
                    .and_then(|param| param.ty.as_ref())
                else {
                    continue;
                };
                let class = self
                    .cpp_lookup(
                        Position { file: i, at },
                        &self.entries[entry].name,
                        &owner.name,
                        true,
                    )
                    .filter(|&class| self.entries[class].kind == DefKind::Type);
                match class {
                    Some(class) => self.entries[entry].parent = Some(class),
                    None => {
                        decl.def.params.remove(0);
                    }
                }
            }
        }
        // An unnamed namespace implicitly imports its names into the enclosing
        // scope. These lookup aliases never participate in declaration merging.
        let anonymous = format!("{ANONYMOUS_NAMESPACE}::");
        for &i in self.cpp_visible.keys() {
            for &entry in &self.files[i].decls {
                let name = &self.entries[entry].name;
                if name.contains(&anonymous) {
                    let mut alias = name.clone();
                    while let Some(at) = alias.rfind(&anonymous) {
                        alias.replace_range(at..at + anonymous.len(), "");
                        self.cpp_names.entry(alias.clone()).or_default().push(entry);
                    }
                }
            }
        }
        for &i in self.cpp_visible.keys() {
            for (at, decl) in files[i].decls.iter().enumerate() {
                let entry = self.files[i].decls[at];
                if let Some(ty) = &decl.def.ty
                    && let Some(target) =
                        self.cpp_type(Position { file: i, at }, &self.entries[entry].name, ty)
                {
                    self.cpp_value_types.insert(entry, target);
                }
            }
        }
    }

    fn candidates<'a>(
        &'a self,
        position: Position,
        name: &str,
    ) -> impl Iterator<Item = usize> + 'a {
        self.cpp_names
            .get(name)
            .into_iter()
            .flatten()
            .filter(move |&&entry| {
                let (f, mut at) = self.entries[entry].decl.unwrap();
                if f != position.file {
                    return self.cpp_visible[&position.file]
                        .get(&f)
                        .is_some_and(|&start| start <= position.at);
                }
                // An inline method body can see members declared later in its class.
                let mut owner = self.entries[entry].parent;
                while let Some(parent) = owner {
                    let (parent_file, parent_at) = self.entries[parent].decl.unwrap();
                    if parent_file != f {
                        break;
                    }
                    at = parent_at;
                    owner = self.entries[parent].parent;
                }
                at <= position.at
            })
            .map(|&entry| self.redeclarations.get(&entry).copied().unwrap_or(entry))
    }

    fn cpp_exact(&self, position: Position, name: &str) -> Result<Option<usize>, ()> {
        let mut matches = self.candidates(position, name);
        let Some(first) = matches.next() else {
            return Ok(None);
        };
        if matches.all(|entry| entry == first) {
            Ok(Some(first))
        } else {
            Err(())
        }
    }

    fn cpp_lookup(
        &self,
        position: Position,
        scope: &str,
        name: &str,
        type_name: bool,
    ) -> Option<usize> {
        if let Some(global) = name.strip_prefix("::") {
            return self.cpp_exact(position, global).ok().flatten();
        }
        let mut current = scope;
        while let Some((outer, _)) = current.rsplit_once("::") {
            // Type lookup inside a class finds its injected class name, even
            // when the class declares a constructor with the same spelling.
            if type_name
                && outer.rsplit("::").next() == Some(name)
                && let Some(entry) = self.cpp_exact(position, outer).ok()?
                && self.entries[entry].kind == DefKind::Type
            {
                return Some(entry);
            }
            if let Some(entry) = self.cpp_exact(position, &format!("{outer}::{name}")).ok()? {
                return Some(entry);
            }
            // A name a derived class does not declare may be its base's, which
            // hides any outer one: lookup cannot go on past the class.
            if let Ok(Some(class)) = self.cpp_exact(position, outer)
                && self.cpp_derived.contains(&class)
            {
                return None;
            }
            current = outer;
        }
        self.cpp_exact(position, name).ok().flatten()
    }

    fn cpp_type(&self, position: Position, scope: &str, ty: &Type) -> Option<ValueType> {
        let mut ty = ty;
        let mut pointers = 0;
        while matches!(
            ty.form,
            Some(Form::Reference | Form::MutableReference | Form::Pointer)
        ) {
            pointers += usize::from(ty.form == Some(Form::Pointer));
            ty = ty.args.first()?;
        }
        self.cpp_lookup(position, scope, &ty.name, true)
            .filter(|&entry| self.entries[entry].kind == DefKind::Type)
            .map(|class| ValueType { class, pointers })
    }

    pub(super) fn cpp_site<'a>(&'a self, file: usize, at: usize, params: &[Param]) -> Site<'a> {
        let scope = self.files[file]
            .decls
            .get(at)
            .map_or("", |&entry| self.entries[entry].name.as_str());
        let position = Position { file, at };
        let locals = params
            .iter()
            .map(|param| {
                let mut ty = param
                    .ty
                    .as_ref()
                    .and_then(|ty| self.cpp_type(position, scope, ty));
                if param.receiver
                    && let Some(ty) = &mut ty
                {
                    ty.pointers = 1;
                }
                (param.name.clone(), ty)
            })
            .collect();
        Site {
            position,
            scope,
            locals,
        }
    }
}

#[derive(Clone, Copy)]
struct Position {
    file: usize,
    at: usize,
}

pub(super) struct Site<'a> {
    position: Position,
    scope: &'a str,
    locals: Vec<(String, Option<ValueType>)>,
}

impl Site<'_> {
    fn local(&self, name: &str) -> Option<ValueType> {
        self.locals.iter().rev().find(|(local, _)| local == name)?.1
    }
}

impl Binder {
    pub(super) fn bind_cpp_type(&self, site: &Site<'_>, ty: &mut Type) {
        super::types::resolve_type(ty, &|ty| {
            self.cpp_type(site.position, site.scope, ty)
                .map(|ty| self.entries[ty.class].symbol.clone())
        });
    }

    fn cpp_initializer(&self, site: &mut Site<'_>, binding: &mut Node) -> Option<ValueType> {
        let value = binding
            .children
            .first_mut()
            .and_then(|value| self.bind_cpp_node(site, value, false));
        if let Some(ty) = &mut binding.ty {
            self.bind_cpp_type(site, ty);
            if ty.name != "auto" {
                return self.cpp_type(site.position, site.scope, ty);
            }
        }
        value
    }

    /// Return the statically known value type to a surrounding member access.
    pub(super) fn bind_cpp_node(
        &self,
        site: &mut Site<'_>,
        node: &mut Node,
        called: bool,
    ) -> Option<ValueType> {
        if matches!(
            node.kind,
            Kind::Block | Kind::Branch | Kind::Loop | Kind::Closure
        ) {
            let start = site.locals.len();
            let mut children = node.children.iter_mut().peekable();
            if node.kind == Kind::Closure {
                // Initializers in a capture list all see the enclosing scope.
                let mut parameters = Vec::new();
                while let Some(binding) = children.next_if(|child| child.kind == Kind::Let) {
                    let ty = self.cpp_initializer(site, binding);
                    parameters.push((binding.name().to_owned(), ty));
                }
                site.locals.extend(parameters);
            }
            for child in children {
                self.bind_cpp_node(site, child, false);
            }
            site.locals.truncate(start);
            return None;
        }
        if node.kind == Kind::Let {
            let index = site.locals.len();
            let declared = node
                .ty
                .as_ref()
                .and_then(|ty| self.cpp_type(site.position, site.scope, ty));
            site.locals.push((node.name().to_owned(), declared));
            site.locals[index].1 = self.cpp_initializer(site, node);
            return None;
        }
        if let Some(ty) = &mut node.ty {
            self.bind_cpp_type(site, ty);
        }
        let mut children = node.children.iter_mut();
        let base = children
            .next()
            .and_then(|child| self.bind_cpp_node(site, child, node.kind == Kind::Call));
        for child in children {
            self.bind_cpp_node(site, child, false);
        }
        if node.kind == Kind::Local {
            return if called {
                None
            } else {
                site.local(node.name())
            };
        }
        match node.kind {
            Kind::Call => return if called { None } else { base },
            Kind::Deref | Kind::Ref | Kind::Address if !called => {
                let mut ty = base?;
                ty.pointers = if node.kind == Kind::Deref {
                    ty.pointers.checked_sub(1)?
                } else {
                    ty.pointers + 1
                };
                return Some(ty);
            }
            _ => {}
        }
        if !asks(node.symbol.as_ref()) {
            return None;
        }
        let name = node.name().to_owned();
        let entry = match node.kind {
            Kind::Name => self.cpp_lookup(site.position, site.scope, &name, false),
            Kind::Field => base.filter(|ty| ty.pointers == 0).and_then(|owner| {
                let qualified = format!("{}::{name}", self.entries[owner.class].name);
                self.cpp_exact(site.position, &qualified).ok().flatten()
            }),
            _ => None,
        };
        node.symbol = entry
            .map(|entry| self.entries[entry].symbol.clone())
            .or_else(|| {
                (node.kind == Kind::Name && name.trim_start_matches("::").starts_with("std::"))
                    .then(|| name.trim_start_matches("::").to_owned())
            });
        let entry = entry?;
        if node.kind == Kind::Name
            && !name.contains("::")
            && let Some(receiver) = site.local("this")
            && self.entries[entry].parent == Some(receiver.class)
        {
            node.kind = Kind::Field;
            node.children
                .push(Node::named(Kind::Local, node.line, "this"));
        }
        match (called, self.entries[entry].kind) {
            (true, DefKind::Type) => Some(ValueType {
                class: entry,
                pointers: 0,
            }),
            (true, DefKind::Function) | (false, DefKind::Field) => {
                self.cpp_value_types.get(&entry).copied()
            }
            _ => None,
        }
    }
}
