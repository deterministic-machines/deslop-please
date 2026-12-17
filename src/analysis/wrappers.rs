//! Forwarders call a workspace function with their parameters or receiver.
//! Accessors hand out or store fields of their type. Their signatures say
//! which field types can cross the boundary and whether the values are lent
//! or copied. A method written for a trait or interface is never a
//! forwarder, but it can be an accessor: only a call that resolves to that
//! impl reaches it, and the fields it hands out are its type's whichever
//! impl it is written in.
//!
//! Chains of forwarders are kept acyclic.

use std::collections::HashMap;

use super::code::Code;
use super::lang::{self, Access, Body, Shape, Types};
use super::{ItemId, ItemKind, Language, Program, Wrapper};
use crate::ir::{Form, Passing, Type};

/// Every wrapper of the workspace.
pub(super) fn find(program: &Program, code: &Code<'_>) -> HashMap<ItemId, Wrapper> {
    let bodies: Vec<(ItemId, Body<'_>)> = (0..program.items.len())
        .map(ItemId::new)
        .filter(|&item| program.items[item.index()].kind == ItemKind::Function)
        .map(|item| {
            let language = language(program, item);
            (item, lang::body(language, code.index.def(item)))
        })
        .collect();
    let mut wrappers = HashMap::new();
    for (item, body) in &bodies {
        if program.items[item.index()].trait_impl {
            continue;
        }
        if let Some(wrapper) = forwarder(program, code, *item, body, &wrappers) {
            wrappers.insert(*item, wrapper);
        }
    }
    for (item, body) in &bodies {
        if wrappers.contains_key(item) || body.computes {
            continue;
        }
        if let Some(wrapper) = accessor(program, code, *item, body) {
            wrappers.insert(*item, wrapper);
        }
    }
    wrappers
}

fn language(program: &Program, item: ItemId) -> Option<Language> {
    program
        .tree
        .node(program.items[item.index()].owner)
        .language
}

fn forwarder(
    program: &Program,
    code: &Code<'_>,
    item: ItemId,
    body: &Body<'_>,
    wrappers: &HashMap<ItemId, Wrapper>,
) -> Option<Wrapper> {
    let forwarding = body.forwarding.as_ref()?;
    let target = code.index.item(forwarding.callee.symbol.as_deref())?;
    let function = &program.items[target.index()];
    if target == item || function.kind != ItemKind::Function {
        return None;
    }
    // A method is reached through a value of its type, not of a module.
    if forwarding.callee.kind == crate::ir::Kind::Field && function.parent.is_none() {
        return None;
    }
    let mut fields = Vec::new();
    if !forwarding.fields.is_empty() {
        let parent = program.items[item.index()].parent?;
        if program.items[parent.index()].kind != ItemKind::Type {
            return None;
        }
        for field in &forwarding.fields {
            let field = code.index.item(field.symbol.as_deref())?;
            if program.items[field.index()].kind != ItemKind::Field {
                return None;
            }
            fields.push(field);
        }
        let first = &program.items[fields[0].index()];
        if first.parent != Some(parent) {
            return None;
        }
    }
    if reaches(wrappers, target, item) {
        return None;
    }
    Some(Wrapper::Forwarder { target, fields })
}

/// Whether following forwarders from `from` reaches `to`.
fn reaches(wrappers: &HashMap<ItemId, Wrapper>, from: ItemId, to: ItemId) -> bool {
    let mut at = from;
    for _ in 0..1024 {
        if at == to {
            return true;
        }
        match wrappers.get(&at) {
            Some(Wrapper::Forwarder { target, .. }) => at = *target,
            _ => return false,
        }
    }
    false
}

fn accessor(program: &Program, code: &Code<'_>, item: ItemId, body: &Body<'_>) -> Option<Wrapper> {
    let candidate = body.accessor.as_ref()?;
    let function = &program.items[item.index()];
    if !function.takes_self || candidate.ops.is_empty() {
        return None;
    }
    let parent = function.parent?;
    if program.items[parent.index()].kind != ItemKind::Type {
        return None;
    }
    let def = code.index.def(item);
    let passing = def.params.first().and_then(|param| param.passing);
    let types = lang::types(language(program, item));
    let written: Vec<_> = def
        .ty
        .iter()
        .chain(def.params.iter().filter_map(|param| param.ty.as_ref()))
        .flat_map(Type::walk)
        .map(|ty| (ty, lang::shape(ty)))
        .collect();
    let whole = passing == Some(Passing::Owned);
    let lends_to_write = candidate.lends_to_write
        || def.ty.as_ref().is_some_and(|ty| {
            ty.walk().into_iter().any(|part| {
                matches!(part.form, Some(Form::MutableReference | Form::Pointer))
                    || types.lends(lang::last(&part.name)) == Some(true)
            })
        });
    let writes = candidate.ops.values().any(|op| op.write);
    let to_read = passing == Some(Passing::SharedBorrow) && !writes && !lends_to_write;
    let copies_out = matches!(passing, Some(Passing::SharedBorrow | Passing::Copy))
        && !writes
        && !lends_to_write
        && def.ty.as_ref().is_some_and(|ty| {
            !ty.walk().into_iter().any(|part| {
                matches!(
                    part.form,
                    Some(Form::Reference | Form::MutableReference | Form::Pointer | Form::Lifetime)
                ) || types.lends(lang::last(&part.name)).is_some()
                    || shares(code, types, part, lang::shape(part).as_ref())
            })
        });

    let mut lent = Vec::new();
    let mut copied = Vec::new();
    for op in candidate.ops.values() {
        let field = code.index.item(op.field.as_deref())?;
        let entry = &program.items[field.index()];
        if entry.kind != ItemKind::Field || entry.parent != Some(parent) {
            return None;
        }
        let ty = code.index.def(field).ty.as_ref();
        let shape = ty.and_then(lang::shape);
        if let Some(ty) = ty
            && !type_mentioned(types, &written, ty, shape.as_ref())
        {
            return None;
        }
        let lends = !whole
            && !copies_out
            && (op.lent
                || (op.shared_borrow && !code.field_copies(program, field, Access::SharedBorrow))
                || ty.is_some_and(|ty| shares(code, types, ty, shape.as_ref())));
        if lends {
            if !lent.contains(&field) {
                lent.push(field);
            }
            copied.retain(|&other| other != field);
        } else if !lent.contains(&field) && !copied.contains(&field) {
            copied.push(field);
        }
    }
    Some(Wrapper::Accessor {
        lent,
        copied,
        to_read,
    })
}

/// Whether copying a value still shares what it holds.
fn shares(code: &Code<'_>, types: &Types, ty: &Type, shape: Option<&Shape>) -> bool {
    let mut inner = ty;
    while (inner.form == Some(Form::Optional)
        || (inner.symbol.is_none() && inner.name == "Optional" && inner.args.len() == 1))
        && let Some(arg) = inner.args.first()
    {
        inner = arg;
    }
    let instances = code
        .index
        .item(inner.symbol.as_deref())
        .and_then(|item| code.index.def(item).instances);
    lang::is_reference_field(ty, shape, instances, types)
}

/// Whether the signature writes the field type or what it hands out.
fn type_mentioned(
    types: &Types,
    written: &[(&Type, Option<Shape>)],
    field: &Type,
    shape: Option<&Shape>,
) -> bool {
    if written.is_empty() {
        return true;
    }
    let Some(shape) = shape else {
        return written.iter().any(|(ty, _)| same_type(ty, field));
    };
    let peeled = peel_holder(types, shape);
    let name = peeled.path.last().map(String::as_str);
    let handed_out = types
        .handed_out
        .iter()
        .find_map(|&(from, to)| (Some(from) == name).then_some(to));
    let sequence = name.is_some_and(|name| types.sequences.contains(&name));
    written.iter().any(|(ty, candidate)| {
        let Some(candidate) = candidate else {
            return false;
        };
        same_shape(candidate, shape)
            || same_shape(candidate, peeled)
            || handed_out.is_some_and(|name| candidate.path.last().is_some_and(|part| part == name))
            || (sequence
                && ty.form == Some(Form::Slice)
                && matches!((&candidate.args[..], &peeled.args[..]), ([slice], [element]) if same_shape(slice, element)))
    })
}

fn same_type(left: &Type, right: &Type) -> bool {
    left.name == right.name
        && left.form == right.form
        && left.args.len() == right.args.len()
        && left
            .args
            .iter()
            .zip(&right.args)
            .all(|(left, right)| same_type(left, right))
}

/// Whether two types have the same shape once references are taken off.
fn same_shape(left: &Shape, right: &Shape) -> bool {
    left.path == right.path
        && left.args.len() == right.args.len()
        && left
            .args
            .iter()
            .zip(&right.args)
            .all(|(left, right)| same_shape(left, right))
}

fn peel_holder<'a>(types: &Types, mut shape: &'a Shape) -> &'a Shape {
    while let [inner] = shape.args.as_slice()
        && shape
            .path
            .last()
            .is_some_and(|name| name == lang::OPTIONAL || types.holders.contains(&name.as_str()))
    {
        shape = inner;
    }
    shape
}

/// Where code reads only what an accessor that lends to read hands out,
/// directly or through forwarders, it reads only the fields it lends.
pub(super) fn relax(program: &mut Program, code: &Code<'_>, accesses: &[Access]) {
    for (index, access) in accesses.iter().enumerate() {
        let mut item = program.references[index].item;
        for _ in 0..256 {
            match program.wrappers.get(&item) {
                Some(Wrapper::Forwarder { target, .. }) => item = *target,
                _ => break,
            }
        }
        let copies = match program.wrappers.get(&item) {
            Some(Wrapper::Accessor {
                lent,
                to_read: true,
                ..
            }) if !lent.is_empty() => Some(code.fields_copy(program, lent, *access)),
            _ => None,
        };
        if let Some(copies) = copies {
            program.references[index].copies = copies;
        }
    }
}
