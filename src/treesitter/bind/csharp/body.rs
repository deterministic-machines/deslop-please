//! C# code, bound from the inside out: what a value holds says which member a
//! name after it is, and what a call or a member gives says what the value
//! around it holds.

use super::super::emit::field_path;
use super::At;
use super::held::Held;
use crate::ir::{self, DefKind, Kind, Node};
use crate::treesitter::bind::Binder;
use crate::treesitter::lowered::asks;

/// The code being bound.
struct Site<'a> {
    at: At<'a>,
    /// An instance runs it.
    this: bool,
    /// The locals in scope, the innermost last.
    locals: Vec<(String, Option<Held>)>,
}

/// What a name or a member stands for.
#[derive(Default)]
struct Target {
    /// The def it is, or, for a call that several overloads take, one of them.
    entry: Option<usize>,
    /// What it is reached through.
    receiver: Option<Held>,
    /// It is an extension called as a member of the receiver.
    extends: bool,
}

/// How many arguments a call gives what is named, when it is called.
type Called = Option<usize>;

impl Binder {
    pub(super) fn bind_csharp_def(&self, at: At<'_>, def: &mut ir::Def) {
        let mut site = Site {
            at,
            this: matches!(def.kind, DefKind::Type | DefKind::Field)
                || def.params.first().is_some_and(|param| param.receiver),
            locals: def
                .params
                .iter()
                .filter(|param| !param.receiver)
                .map(|param| {
                    // A setter's `value` is of the property's type.
                    let ty = param.ty.as_ref().or(def.ty.as_ref());
                    (param.name.clone(), ty.and_then(|ty| self.held(at, ty)))
                })
                .collect(),
        };
        let types = def
            .ty
            .iter_mut()
            .chain(&mut def.implements)
            .chain(def.params.iter_mut().filter_map(|param| param.ty.as_mut()))
            .chain(&mut def.bounds);
        for ty in types {
            self.bind_csharp_type(at, ty);
        }
        for annotation in &mut def.annotations {
            self.bind_attribute(&mut site, annotation);
        }
        let defaults = def
            .params
            .iter_mut()
            .filter_map(|param| param.default.as_mut());
        for node in defaults.chain(&mut def.body) {
            self.value(&mut site, node);
        }
    }

    pub(super) fn bind_csharp_body(&self, at: At<'_>, body: &mut Node) {
        let mut site = Site {
            at,
            this: false,
            locals: Vec::new(),
        };
        self.value(&mut site, body);
    }

    /// Bind an attribute, whose class may be named `Route` or
    /// `RouteAttribute`.
    fn bind_attribute(&self, site: &mut Site<'_>, node: &mut Node) {
        let (name, arguments) = match node.kind {
            Kind::Call => match node.children.split_first_mut() {
                Some((name, arguments)) => (name, arguments),
                None => return,
            },
            _ => (node, &mut [][..]),
        };
        let arity = name.ty.as_ref().map_or(0, |ty| ty.args.len());
        let full = format!("{}Attribute", name.name());
        let found = [name.name(), &full].iter().find_map(|name| {
            let path: Vec<&str> = name.split('.').collect();
            self.csharp_type(site.at, &path, Some(arity))
        });
        match found {
            Some(entry) => {
                name.symbol = Some(self.entries[entry].symbol.clone());
                self.written_types(site, name);
            }
            None => {
                self.value(site, name);
            }
        }
        for argument in arguments {
            self.value(site, argument);
        }
    }

    /// Bind the types written on `node`.
    fn written_types(&self, site: &Site<'_>, node: &mut Node) {
        if let Some(ty) = &mut node.ty {
            self.bind_csharp_type(site.at, ty);
        }
    }

    /// Bind each of `nodes`: what each holds.
    fn values(&self, site: &mut Site<'_>, nodes: &mut [Node]) -> Vec<Option<Held>> {
        nodes
            .iter_mut()
            .map(|node| self.value(site, node))
            .collect()
    }

    /// Bind `node` and what is inside it: what its value holds.
    fn value(&self, site: &mut Site<'_>, node: &mut Node) -> Option<Held> {
        match node.kind {
            Kind::Local => self.local(site, node.name()),
            Kind::Name => {
                let target = self.lone(site, node, None);
                self.written_types(site, node);
                self.holds(target.entry?)
            }
            Kind::Field => {
                let target = self.member(site, node, None);
                self.written_types(site, node);
                match target.entry {
                    Some(entry) => self.holds(entry),
                    None => target.receiver?.property(node.name()),
                }
            }
            Kind::Call => self.call(site, node),
            Kind::New => {
                let made = self.lone(site, node, None).entry.map(Held::One);
                self.written_types(site, node);
                for child in &mut node.children {
                    self.initialized(site, made.as_ref(), child);
                }
                made
            }
            Kind::Other if matches!(node.name(), "new" | "with") => {
                let (value, written) = node.children.split_first_mut()?;
                let made = self.value(site, value);
                for child in written {
                    self.initialized(site, made.as_ref(), child);
                }
                made
            }
            Kind::Other => {
                let held = node.ty.as_ref().and_then(|ty| self.held(site.at, ty));
                self.written_types(site, node);
                let last = self.values(site, &mut node.children).pop().flatten();
                match node.name() {
                    "new[]" | "default" => held,
                    "case" => last,
                    _ => None,
                }
            }
            Kind::View => {
                let held = node.ty.as_ref().and_then(|ty| self.held(site.at, ty));
                self.written_types(site, node);
                self.values(site, &mut node.children);
                held
            }
            Kind::Let => {
                self.bound(site, node, None);
                None
            }
            Kind::Bind => {
                let value = match node.children.as_mut_slice() {
                    [value, _] => self.value(site, value),
                    _ => None,
                };
                if let Some(pattern) = node.children.last_mut() {
                    self.pattern(site, pattern, value);
                }
                None
            }
            Kind::Loop => self.repeated(site, node),
            Kind::Closure => self.closure(site, node, &[]),
            Kind::Block => {
                let around = site.locals.len();
                // A local function is in scope before it is written too.
                for child in &node.children {
                    if let (Kind::Let, [function]) = (child.kind, child.children.as_slice())
                        && let Some(ty) = &function.ty
                        && function.kind == Kind::Closure
                    {
                        let returned = self.held(site.at, ty);
                        site.locals.push((child.name().to_owned(), returned));
                    }
                }
                self.values(site, &mut node.children);
                site.locals.truncate(around);
                None
            }
            Kind::Index => {
                let ranged = node
                    .children
                    .get(1)
                    .is_some_and(|index| index.kind == Kind::Other && index.name() == ":");
                let value = self.values(site, &mut node.children).into_iter().next()??;
                match value {
                    Held::One(ty) => self.holds(self.member_of_type(ty, "this[]", true)?),
                    many if ranged => Some(many),
                    other => other.indexed(),
                }
            }
            Kind::Await => {
                let value = self.values(site, &mut node.children).pop()??;
                Some(value.awaited())
            }
            // One arm runs: any that says what it gives says it for all.
            Kind::Branch => self
                .values(site, &mut node.children)
                .into_iter()
                .skip(1)
                .flatten()
                .next(),
            Kind::Op => {
                let values = self.values(site, &mut node.children);
                (node.name() == "??")
                    .then(|| values.into_iter().flatten().next())
                    .flatten()
            }
            Kind::Assign
            | Kind::Address
            | Kind::Ref
            | Kind::Deref
            | Kind::Spread
            | Kind::Propagate => self
                .values(site, &mut node.children)
                .into_iter()
                .next()
                .flatten(),
            Kind::Group => Some(Held::Tuple(self.values(site, &mut node.children))),
            Kind::Init | Kind::Return | Kind::Lit => {
                self.values(site, &mut node.children);
                None
            }
        }
    }

    fn local(&self, site: &Site<'_>, name: &str) -> Option<Held> {
        match name {
            "this" => site.at.class.map(Held::One),
            "base" => self
                .supertypes
                .get(&site.at.class?)?
                .iter()
                .find(|ty| !self.csharp.interfaces.contains(ty))
                .map(|&ty| Held::One(ty)),
            _ => site
                .locals
                .iter()
                .rev()
                .find(|(local, _)| local == name)?
                .1
                .clone(),
        }
    }

    /// What using `entry` as a value gives.
    fn holds(&self, entry: usize) -> Option<Held> {
        match self.entries[entry].kind {
            DefKind::Type => Some(Held::One(entry)),
            _ => self.csharp.members.get(&entry)?.held.clone(),
        }
    }

    /// What a call of `entry` returns: of overloads that no count of arguments
    /// tells apart, what they all do.
    fn returns(&self, entry: usize, extends: bool, args: usize) -> Option<Held> {
        if self.entries[entry].kind != DefKind::Function {
            return None;
        }
        if extends || self.overload(entry, Some(args)).is_some() {
            return self.holds(self.picked(entry, extends, Some(args))?);
        }
        let mut all = self.overloads_of(entry).map(|entry| self.holds(entry));
        let first = all.next()??;
        all.all(|other| other.as_ref() == Some(&first))
            .then_some(first)
    }

    /// The overload a use of `entry` names. An extension is picked by what it
    /// is called on.
    fn picked(&self, entry: usize, extends: bool, called: Called) -> Option<usize> {
        if extends {
            Some(entry)
        } else {
            self.overload(entry, called)
        }
    }

    /// Bind a name written alone: a member of a type around the code, a type,
    /// or a member `using static` brings in.
    fn lone(&self, site: &Site<'_>, node: &mut Node, called: Called) -> Target {
        if !asks(node.symbol.as_ref()) {
            return Target::default();
        }
        let name = node.name().to_owned();
        let path: Vec<&str> = name.split('.').collect();
        let arity = node.ty.as_ref().map_or(0, |ty| ty.args.len());
        let mut found = None;
        if path.len() == 1 && node.kind == Kind::Name {
            let member =
                self.classes_around(site.at.class)
                    .enumerate()
                    .find_map(|(depth, class)| {
                        let member = self.member_of_type(class, &name, called.is_some())?;
                        Some((depth, member))
                    });
            if let Some((depth, member)) = member {
                let instance = self
                    .csharp
                    .members
                    .get(&member)
                    .is_some_and(|member| member.instance);
                if depth == 0 && site.this && instance {
                    node.kind = Kind::Field;
                    node.children = vec![Node::named(Kind::Local, node.line, "this")];
                }
                found = Some(member);
            }
        }
        if called.is_none() {
            found = found.or_else(|| self.csharp_type(site.at, &path, Some(arity)));
        }
        let entry = found.or_else(|| {
            let statics = &self.csharp.files[&site.at.file].statics;
            statics
                .iter()
                .find_map(|&class| self.member_of_type(class, &name, called.is_some()))
        });
        node.symbol = match entry {
            Some(entry) => self
                .overload(entry, called)
                .map(|entry| self.entries[entry].symbol.clone()),
            None => self.csharp_external(site.at, &path),
        };
        Target {
            entry,
            ..Target::default()
        }
    }

    /// Bind a member and what it is reached through.
    fn member(&self, site: &mut Site<'_>, node: &mut Node, called: Called) -> Target {
        let receiver = match node.children.first_mut() {
            Some(value) => self.value(site, value),
            None => None,
        };
        if !asks(node.symbol.as_ref()) {
            return Target::default();
        }
        let mut target = Target::default();
        if let Some(Held::One(ty)) = receiver {
            target.entry = self.member_of_type(ty, node.name(), called.is_some());
        }
        let path = receiver.is_none().then(|| field_path(node)).flatten();
        let path: Vec<&str> = path.iter().flatten().map(String::as_str).collect();
        if target.entry.is_none() && called.is_none() && !path.is_empty() {
            let arity = node.ty.as_ref().map_or(0, |ty| ty.args.len());
            target.entry = self.csharp_type(site.at, &path, Some(arity));
        }
        if target.entry.is_none() {
            let args = called.unwrap_or(0);
            target.entry = self.extension_of(site.at, receiver.as_ref(), node.name(), args);
            target.extends = target.entry.is_some();
        }
        node.symbol = match target.entry {
            Some(entry) => self
                .picked(entry, target.extends, called)
                .map(|entry| self.entries[entry].symbol.clone()),
            None => self.csharp_external(site.at, &path),
        };
        target.receiver = receiver;
        target
    }

    /// The extension in scope at `at` that a call on `value` of `args`
    /// arguments names: one for what the value holds, before one for any
    /// value. What is known of neither leaves the extension only when no other
    /// has its name, nor any member of the workspace.
    fn extension_of(
        &self,
        at: At<'_>,
        value: Option<&Held>,
        name: &str,
        args: usize,
    ) -> Option<usize> {
        let usings = &self.csharp.files[&at.file].usings;
        let seen: Vec<&super::Extension> = self
            .csharp
            .extensions
            .get(name)?
            .iter()
            .filter(|extension| extension.takes.takes(args + 1))
            .filter(|extension| {
                super::is_within(at.namespace, &extension.namespace)
                    || usings.contains(&extension.namespace)
            })
            .filter(|extension| self.csharp_sees(at.file, extension.entry))
            .collect();
        let only = |fits: &dyn Fn(&super::Extension) -> bool| {
            let mut fitting = seen.iter().filter(|extension| fits(extension));
            match (fitting.next(), fitting.next()) {
                (Some(only), None) => Some(only.entry),
                _ => None,
            }
        };
        let Some(value) = value else {
            return (!self.csharp.member_names.contains(name))
                .then(|| only(&|_| true))
                .flatten();
        };
        only(&|extension| {
            let on = extension.on.as_ref();
            on.is_some_and(|wanted| self.fits(value, wanted))
        })
        .or_else(|| only(&|extension| extension.any))
        .or_else(|| {
            // `this IEnumerable<T> items` takes any sequence.
            let outside = |extension: &super::Extension| extension.on.is_none() && !extension.any;
            (!matches!(value, Held::One(_)))
                .then(|| only(&outside))
                .flatten()
        })
    }

    /// Bind a call: what it returns.
    fn call(&self, site: &mut Site<'_>, node: &mut Node) -> Option<Held> {
        self.written_types(site, node);
        let (callee, args) = node.children.split_first_mut()?;
        if callee.kind == Kind::Other && callee.name() == "new" {
            let made = self.values(site, &mut callee.children).pop().flatten();
            self.values(site, args);
            return made;
        }
        let count = args.len();
        let mut called = None;
        let target = match callee.kind {
            Kind::Field => self.member(site, callee, Some(count)),
            Kind::Name => self.lone(site, callee, Some(count)),
            // A local called is a function, held as what it returns.
            _ => {
                called = self.value(site, callee);
                Target::default()
            }
        };
        let method = callee.name();
        let member = target
            .entry
            .and_then(|entry| self.picked(entry, target.extends, Some(count)))
            .and_then(|entry| self.csharp.members.get(&entry));
        let mut lambdas = Vec::new();
        for (at, arg) in args.iter_mut().enumerate() {
            // An extension's first parameter is what it is called on.
            let param = at + usize::from(target.extends);
            match arg.kind {
                Kind::Closure => {
                    let takes = match (member, &target.receiver) {
                        (Some(member), _) => member
                            .lambdas
                            .get(param)
                            .cloned()
                            .flatten()
                            .unwrap_or_default(),
                        (None, Some(value)) if target.entry.is_none() => value.given(method),
                        _ => Vec::new(),
                    };
                    lambdas.push(self.closure(site, arg, &takes));
                }
                // `out var x`.
                Kind::Let => {
                    let left = match (member, &target.receiver) {
                        (Some(member), _) => member.params.get(param).cloned().flatten(),
                        (None, Some(value)) => value.left(method),
                        _ => None,
                    };
                    self.bound(site, arg, left);
                }
                _ => {
                    self.value(site, arg);
                }
            }
        }
        match target.entry {
            Some(entry) => self.returns(entry, target.extends, count),
            None => called.or_else(|| target.receiver?.returned(method, &lambdas)),
        }
    }

    /// Bind what an initializer writes into a value that holds `made`.
    fn initialized(&self, site: &mut Site<'_>, made: Option<&Held>, node: &mut Node) {
        if node.kind != Kind::Init {
            self.value(site, node);
            return;
        }
        let member = match made {
            Some(Held::One(ty)) => self.member_of_type(*ty, node.name(), false),
            _ => None,
        };
        node.symbol = member.map(|member| self.entries[member].symbol.clone());
        let held = member.and_then(|member| self.holds(member));
        for value in &mut node.children {
            if value.kind == Kind::Other && value.name() == "{}" {
                for inside in &mut value.children {
                    self.initialized(site, held.as_ref(), inside);
                }
            } else {
                self.value(site, value);
            }
        }
    }

    /// Bind a `let`, whose name holds what its type says, or else its value,
    /// or else `given`.
    fn bound(&self, site: &mut Site<'_>, node: &mut Node, given: Option<Held>) {
        let value = self.values(site, &mut node.children).pop().flatten();
        let held = match &node.ty {
            Some(ty) => self.held(site.at, ty),
            None => value.or(given),
        };
        self.written_types(site, node);
        site.locals.push((node.name().to_owned(), held));
    }

    /// Bind the names of a pattern to the parts of `value`.
    fn pattern(&self, site: &mut Site<'_>, node: &mut Node, value: Option<Held>) {
        let count = node.children.len();
        let parts = self.parts(value, count);
        for (child, part) in node.children.iter_mut().zip(parts) {
            match child.kind {
                Kind::Let => self.bound(site, child, part),
                Kind::Group => self.pattern(site, child, part),
                _ => {
                    self.value(site, child);
                }
            }
        }
    }

    /// Bind a loop. A name with no value of its own, after what a `foreach` or
    /// a clause of a query runs over, is each element of that.
    fn repeated(&self, site: &mut Site<'_>, node: &mut Node) -> Option<Held> {
        let around = site.locals.len();
        let mut last: Option<Held> = None;
        for child in &mut node.children {
            let given = last.take().and_then(Held::element);
            match child.kind {
                Kind::Let => self.bound(site, child, given),
                Kind::Bind if child.children.len() == 1 => {
                    self.pattern(site, &mut child.children[0], given);
                }
                _ => last = self.value(site, child),
            }
        }
        site.locals.truncate(around);
        (node.name() == "query")
            .then(|| last.map(|last| Held::Many(Box::new(last))))
            .flatten()
    }

    /// Bind a lambda whose parameters take `given`: what its expression gives.
    fn closure(
        &self,
        site: &mut Site<'_>,
        node: &mut Node,
        given: &[Option<Held>],
    ) -> Option<Held> {
        let around = site.locals.len();
        let returned = node.ty.as_ref().map(|ty| self.held(site.at, ty));
        self.written_types(site, node);
        let (body, params) = node.children.split_last_mut()?;
        for (at, param) in params.iter_mut().enumerate() {
            self.bound(site, param, given.get(at).cloned().flatten());
        }
        let value = self.value(site, body);
        site.locals.truncate(around);
        returned.unwrap_or(value)
    }
}
