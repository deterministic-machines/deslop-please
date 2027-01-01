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
    let mut callers: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
    let mut outside = HashSet::new();
    let mut works = Vec::new();
    for &(item, def) in all {
        let mut body = Body::default();
        if let Some(node) = &def.body {
            lang::walk(node, &mut |node, above| body.read(index, node, above));
        }
        for called in body.calls {
            callers.entry(called).or_default().push(item);
        }
        let mut given = def.params.iter().filter_map(|param| param.ty.as_ref());
        if body.outside || given.any(holds_cell) {
            outside.insert(item);
        }
        let collects = def.ty.as_ref().is_some_and(|ty| types.collects(ty));
        if (body.loops || body.computes && collects)
            && gives_something(def)
            && !types.is_chosen_by_caller(def)
        {
            works.push((item, def));
        }
    }
    let mut open: Vec<ItemId> = outside.iter().copied().collect();
    while let Some(item) = open.pop() {
        let more = callers.remove(&item).unwrap_or_default();
        open.extend(more.into_iter().filter(|&caller| outside.insert(caller)));
    }
    works
        .into_iter()
        .filter(|(item, _)| !outside.contains(item))
        .map(|(item, def)| (item, types.sized(def)))
        .collect()
}

/// What the code of a body says of the work it does.
#[derive(Default)]
struct Body {
    loops: bool,
    computes: bool,
    /// It asks something that can answer otherwise the next time.
    outside: bool,
    calls: Vec<ItemId>,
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
            self.outside |= name.is_some_and(names::asks_outside);
            return;
        };
        let def = index.def(item);
        match def.kind {
            DefKind::Function => self.calls.push(item),
            DefKind::Field | DefKind::Constant => {
                self.outside |= def.ty.as_ref().is_some_and(holds_cell);
            }
            _ => {}
        }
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

/// Whether what a `ty` holds can change while it is only borrowed.
fn holds_cell(ty: &Type) -> bool {
    ty.walk()
        .iter()
        .any(|ty| names::is_cell(lang::last(&ty.name)))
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
    /// What each type's `impl` blocks write it as.
    implemented: HashMap<&'w str, Vec<&'w Type>>,
}

impl<'a, 'w> Types<'a, 'w> {
    fn new(index: &'a Index<'w>) -> Self {
        let mut types = Types {
            index,
            fields: HashMap::new(),
            collections: HashSet::new(),
            fixed: HashMap::new(),
            implemented: HashMap::new(),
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
            if let (DefKind::Impl, Some(ty)) = (def.kind, &def.ty) {
                types.implemented.entry(of).or_default().push(ty);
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

    /// Whether the result of `def` is of a type that what it is given does not
    /// settle, as that of `parse` is: two calls can ask for different ones.
    fn is_chosen_by_caller(&self, def: &Def) -> bool {
        let own = def.of.as_deref().and_then(|of| self.implemented.get(of));
        let given: Vec<&Type> = own
            .into_iter()
            .flatten()
            .copied()
            .chain(def.params.iter().filter_map(|param| param.ty.as_ref()))
            .flat_map(Type::walk)
            .collect();
        def.ty.iter().flat_map(Type::walk).any(|ty| {
            names::is_type_parameter(ty) && given.iter().all(|given| given.name != ty.name)
        })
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
