//! Which Rust functions do work that is worth doing once: it grows with
//! what they are given, and depends on nothing else.

use std::collections::{HashMap, HashSet};

use super::names;
use crate::analysis::ItemId;
use crate::analysis::items::Index;
use crate::analysis::lang;
use crate::ir::{Def, DefKind, Form, Kind, Node, Type};

/// The functions of `all` that do such work, each with whether the values
/// of each of its parameters differ in size.
pub(super) fn find(index: &Index<'_>, all: &[(ItemId, &Def)]) -> HashMap<ItemId, Vec<bool>> {
    let mut types = Types::new(index);
    let mut users: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
    let mut outside = HashSet::new();
    let mut works = Vec::new();
    for &(item, def) in all {
        let mut body = Body::default();
        if let Some(node) = &def.body {
            lang::walk(node, &mut |node, above| body.read(index, node, above));
        }
        for used in body.uses {
            users.entry(used).or_default().push(item);
        }
        outside.extend(body.assigns);
        let mut given = def.params.iter().filter_map(|param| param.ty.as_ref());
        if body.outside || given.any(|ty| holds_cell(index, ty)) {
            outside.insert(item);
        }
        let collects = def.ty.as_ref().is_some_and(|ty| types.collects(ty));
        if (body.loops || body.computes && collects) && gives_something(def) {
            works.push((item, def));
        }
    }
    dispatch(index, &mut users, &mut outside);
    let mut open: Vec<ItemId> = outside.iter().copied().collect();
    while let Some(item) = open.pop() {
        let more = users.remove(&item).unwrap_or_default();
        open.extend(more.into_iter().filter(|&caller| outside.insert(caller)));
    }
    works
        .into_iter()
        .filter(|(item, _)| !outside.contains(item))
        .map(|(item, def)| (item, types.sized(def)))
        .collect()
}

/// Adds that a trait's method runs each implementation of it, and that one
/// with neither a body nor an implementation can do anything.
fn dispatch(
    index: &Index<'_>,
    users: &mut HashMap<ItemId, Vec<ItemId>>,
    outside: &mut HashSet<ItemId>,
) {
    let functions = || {
        let functions = index
            .defs
            .iter()
            .filter(|def| def.kind == DefKind::Function);
        functions.filter_map(|def| Some((index.item(Some(&def.symbol))?, def)))
    };
    let mut implementations: HashMap<_, Vec<ItemId>> = HashMap::new();
    for (item, def) in functions() {
        if let Some(of) = &def.implements {
            let method = (lang::last(&of.name), lang::last(&def.name));
            implementations.entry(method).or_default().push(item);
        }
    }
    for (item, def) in functions() {
        let of = index.item(def.of.as_deref()).map(|of| index.def(of));
        let method = of.map(|of| (lang::last(&of.name), lang::last(&def.name)));
        match method.and_then(|method| implementations.get(&method)) {
            Some(all) => {
                for &implementation in all {
                    users.entry(implementation).or_default().push(item);
                }
            }
            None if def.body.is_none() => _ = outside.insert(item),
            None => {}
        }
    }
}

/// What the code of a body says of the work it does.
#[derive(Default)]
struct Body {
    loops: bool,
    computes: bool,
    /// It asks something that can answer otherwise the next time.
    outside: bool,
    /// The functions and statics it names.
    uses: Vec<ItemId>,
    /// What it assigns to by name: a `static mut`.
    assigns: Vec<ItemId>,
}

impl Body {
    fn read(&mut self, index: &Index<'_>, node: &Node, above: &[&Node]) {
        self.loops |= node.kind == Kind::Loop;
        self.computes |= match node.kind {
            Kind::Op => !node.children.is_empty(),
            // `Vec::new()` is no work, and `names.to_vec()` is.
            Kind::Call => node.children.len() > 1 || node.children[0].kind == Kind::Field,
            _ => false,
        };
        self.outside |= node.kind == Kind::Await;
        let Some(item) = index.item(node.symbol.as_deref()) else {
            let runs = lang::is_callee(node, above) || node.kind == Kind::Op;
            let name = node.symbol.as_deref().or(runs.then(|| node.name()));
            self.outside |= name.is_some_and(names::asks_outside)
                || node.kind == Kind::Name && names::is_static(node.name());
            return;
        };
        let def = index.def(item);
        if matches!(def.kind, DefKind::Function | DefKind::Constant) {
            self.uses.push(item);
        }
        if let [.., assign] = above
            && assign.kind == Kind::Assign
            && std::ptr::eq(&assign.children[0], node)
        {
            self.assigns.push(item);
        }
        self.outside |= def.ty.as_ref().is_some_and(|ty| holds_cell(index, ty));
    }
}

/// Whether the result of `def` is there to be shared: whoever asks for a copy
/// wants one more, and nothing comes of a function that gives nothing.
fn gives_something(def: &Def) -> bool {
    let is_unit = |ty: &Type| ty.form == Some(Form::Tuple) && ty.args.is_empty();
    let copies = |of: &Type| lang::last(&of.name) == "Clone";
    !def.implements.as_ref().is_some_and(copies)
        && def.ty.as_ref().is_some_and(|ty| {
            !is_unit(ty) && !(ty.name == "Result" && ty.args.first().is_some_and(is_unit))
        })
}

/// Whether what a `ty` holds can change while it is only borrowed, or is
/// unknown, as another crate's is.
fn holds_cell(index: &Index<'_>, ty: &Type) -> bool {
    ty.walk().iter().any(|ty| {
        let stands_for = index.item(ty.symbol.as_deref()).map(|item| index.def(item));
        match stands_for {
            Some(def) if def.kind == DefKind::Type => {
                def.ty.as_ref().is_some_and(|ty| holds_cell(index, ty))
            }
            Some(_) => false,
            None => {
                ty.form == Some(Form::Pointer)
                    || names::is_cell(lang::last(&ty.name))
                    || ty.symbol.as_deref().is_some_and(names::asks_outside)
            }
        }
    })
}

/// What the types of the workspace hold.
struct Types<'a, 'w> {
    index: &'a Index<'w>,
    /// The types of each type's fields, those of its variants among them.
    fields: HashMap<&'w str, Vec<&'w Type>>,
    /// The types with a collection in a field, but for the iterators, which
    /// are made before the work is done.
    collections: HashSet<&'w str>,
    fixed: HashMap<ItemId, bool>,
}

impl<'a, 'w> Types<'a, 'w> {
    fn new(index: &'a Index<'w>) -> Self {
        let mut types = Types {
            index,
            fields: HashMap::new(),
            collections: HashSet::new(),
            fixed: HashMap::new(),
        };
        let mut iterators = HashSet::new();
        for def in &index.defs {
            let Some(of) = def.of.as_deref() else {
                continue;
            };
            if def
                .implements
                .as_ref()
                .is_some_and(|of| lang::last(&of.name) == "Iterator")
            {
                iterators.insert(of);
            }
            if let (DefKind::Field, Some(ty)) = (def.kind, &def.ty) {
                let holder = index.item(Some(of)).map(|holder| index.def(holder));
                let holder = holder
                    .filter(|holder| holder.kind == DefKind::Variant)
                    .and_then(|variant| variant.of.as_deref());
                types
                    .fields
                    .entry(holder.unwrap_or(of))
                    .or_default()
                    .push(ty);
            }
        }
        types.collections = types
            .fields
            .iter()
            .filter(|(of, held)| {
                !iterators.contains(*of) && held.iter().any(|ty| types.collects(ty))
            })
            .map(|(of, _)| *of)
            .collect();
        types
    }

    /// Whether making a `ty` makes a collection.
    fn collects(&self, ty: &Type) -> bool {
        match (ty.form, lang::last(&ty.name)) {
            (Some(Form::Tuple), _) => ty.args.iter().any(|part| self.collects(part)),
            (Some(_), _) => false,
            (None, "Option" | "Result" | "Box") => {
                ty.args.first().is_some_and(|held| self.collects(held))
            }
            (None, name) => {
                names::is_collection(name)
                    || ty
                        .symbol
                        .as_deref()
                        .is_some_and(|symbol| self.collections.contains(symbol))
            }
        }
    }

    /// Whether the values of each parameter of `def` differ in size.
    fn sized(&mut self, def: &Def) -> Vec<bool> {
        let receiver = self.index.item(def.of.as_deref());
        let mut sized = Vec::new();
        for param in &def.params {
            sized.push(match (&param.ty, receiver) {
                (_, Some(of)) if param.receiver => !self.is_fixed_item(of),
                (Some(ty), _) => !self.is_fixed(ty),
                (None, _) => true,
            });
        }
        sized
    }

    fn is_fixed(&mut self, ty: &Type) -> bool {
        match ty.form {
            Some(Form::Reference | Form::MutableReference | Form::Array) => {
                let mut held = ty
                    .args
                    .iter()
                    .filter(|arg| arg.form != Some(Form::Lifetime));
                held.next().is_some_and(|held| self.is_fixed(held))
            }
            Some(Form::Tuple) => ty.args.iter().all(|part| self.is_fixed(part)),
            Some(_) => false,
            None => match self.index.item(ty.symbol.as_deref()) {
                Some(item) => self.is_fixed_item(item),
                None if matches!(&*ty.name, "Bound" | "Option" | "Range") => {
                    ty.args.iter().all(|held| self.is_fixed(held))
                }
                None => names::is_fixed(lang::last(&ty.name)),
            },
        }
    }

    fn is_fixed_item(&mut self, item: ItemId) -> bool {
        if let Some(&fixed) = self.fixed.get(&item) {
            return fixed;
        }
        // A type that holds itself is as long as the chain it makes.
        self.fixed.insert(item, false);
        let def = self.index.def(item);
        let fields = self
            .fields
            .get(def.symbol.as_str())
            .cloned()
            .unwrap_or_default();
        let fixed = def.kind == DefKind::Type
            && fields
                .into_iter()
                .chain(&def.ty)
                .all(|ty| self.is_fixed(ty));
        self.fixed.insert(item, fixed);
        fixed
    }
}
