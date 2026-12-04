//! Forwarders and accessors, from each function's body.
//!
//! A forwarder only calls one other function of the workspace, passing its
//! parameters on (`fn push(&mut self, x: T) { self.inner.push(x) }`). An
//! accessor is a method that takes its receiver, computes nothing, and only
//! hands out or overwrites fields of its own type
//! (`fn items(&self) -> &[u32] { &self.items }`). A function of a trait's
//! `impl` block is neither: the trait asks for it.
//!
//! Chains of forwarders are kept acyclic: a function is a forwarder only when
//! following the forwarders from its target cannot lead back to it.

use std::collections::HashMap;

use super::code::Code;
use super::lang::{self, Access, Body, Shape};
use super::{ItemId, ItemKind, Language, Program, Wrapper};
use crate::ir::Type;

/// Single-argument holders peeled off a field's type when checking that an
/// accessor's signature writes it.
const HOLDERS: [&str; 8] = [
    "Option", "Cell", "RefCell", "Rc", "Arc", "Box", "Mutex", "RwLock",
];

/// Types and what a getter of one may hand out instead: what it dereferences
/// to, or the value an atomic holds.
const HANDED_OUT: [(&str, &str); 15] = [
    ("String", "str"),
    ("PathBuf", "Path"),
    ("OsString", "OsStr"),
    ("CString", "CStr"),
    ("AtomicBool", "bool"),
    ("AtomicI8", "i8"),
    ("AtomicI16", "i16"),
    ("AtomicI32", "i32"),
    ("AtomicI64", "i64"),
    ("AtomicIsize", "isize"),
    ("AtomicU8", "u8"),
    ("AtomicU16", "u16"),
    ("AtomicU32", "u32"),
    ("AtomicU64", "u64"),
    ("AtomicUsize", "usize"),
];

/// Every wrapper of the workspace.
pub(super) fn find(program: &Program, code: &Code<'_>) -> HashMap<ItemId, Wrapper> {
    let bodies: Vec<(ItemId, Body<'_>)> = (0..program.items.len())
        .map(ItemId::new)
        .filter(|&item| program.items[item.index()].kind == ItemKind::Function)
        .filter(|&item| !program.items[item.index()].trait_impl)
        .map(|item| {
            let language = language(program, item);
            (item, lang::body(language, code.index.def(item)))
        })
        .collect();
    let mut wrappers = HashMap::new();
    for (item, body) in &bodies {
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
    let language = language(program, item);
    let def = code.index.def(item);
    let mut lent: Vec<ItemId> = Vec::new();
    let mut copied: Vec<ItemId> = Vec::new();
    let mut any_write = false;
    for op in candidate.ops.values() {
        let field = code.index.item(op.field.as_deref())?;
        let entry = &program.items[field.index()];
        if entry.kind != ItemKind::Field || entry.parent != Some(parent) {
            return None;
        }
        let field_language = language_of_field(program, field);
        let shape = code
            .index
            .def(field)
            .ty
            .as_ref()
            .and_then(|ty| lang::shape(field_language, ty));
        if !type_mentioned(language, def, shape.as_ref()) {
            return None;
        }
        any_write |= op.write;
        let implicit_object_ref = shape
            .as_ref()
            .is_some_and(|ty| lang::is_reference_field(language, ty));
        let lent_op = op.lent
            || (op.shared_borrow && !code.field_copies(program, field, Access::SharedBorrow));
        if candidate.by_value || candidate.returns_copies {
            if !lent.contains(&field) && !copied.contains(&field) {
                copied.push(field);
            }
        } else if lent_op || implicit_object_ref {
            if !lent.contains(&field) {
                lent.push(field);
            }
            copied.retain(|&other| other != field);
        } else if !lent.contains(&field) && !copied.contains(&field) {
            copied.push(field);
        }
    }
    if lent.is_empty() && copied.is_empty() {
        return None;
    }
    let receiver = def.params.first().filter(|param| param.receiver);
    // A Go method that takes its receiver by value can change nothing of it;
    // a Python method that writes no field lends it to read, but a setter.
    let shared = match language {
        Some(Language::Go) => {
            receiver.is_some_and(|param| param.ty.as_ref().is_none_or(|ty| ty.name != "*"))
        }
        Some(Language::Python) => receiver.is_some() && !lang::is_setter(language, def),
        // Whether a TypeScript method lends its receiver to write is its
        // body's to say.
        Some(Language::TypeScript) => receiver.is_some(),
        _ => receiver
            .and_then(|param| param.ty.as_ref())
            .is_some_and(|ty| ty.name == "&"),
    };
    let to_read = shared
        && !any_write
        && !candidate.lends_to_write
        && (language == Some(Language::Rust) || lent.is_empty());
    Some(Wrapper::Accessor {
        lent,
        copied,
        to_read,
    })
}

fn language_of_field(program: &Program, field: ItemId) -> Option<Language> {
    language(program, field)
}

/// Whether the method's signature writes the field's type, after peeling
/// holders and allowing what a getter may hand out instead: the type itself,
/// `[T]` for `Vec<T>`, or what a `String`-like type hands out. A field with
/// no type always passes, as in an untyped file.
fn type_mentioned(language: Option<Language>, def: &crate::ir::Def, field: Option<&Shape>) -> bool {
    let Some(ty) = field else {
        return true;
    };
    // A Go receiver's type is written as the method's own.
    let params: Vec<&crate::ir::Param> = def
        .params
        .iter()
        .filter(|param| !param.receiver || language == Some(Language::Go))
        .collect();
    if language.is_some_and(Language::objects_passed_by_ref)
        && def.ty.is_none()
        && params.is_empty()
    {
        return true;
    }
    let written: Vec<Shape> = params
        .iter()
        .filter_map(|param| param.ty.as_ref())
        .chain(def.ty.as_ref())
        .filter_map(|ty: &Type| lang::shape(language, ty))
        .collect();
    let written: Vec<&Shape> = written.iter().collect();
    let peeled = peel_holder(ty);
    written.iter().any(|candidate| mentions(candidate, peeled)) || hands_out(&written, peeled)
}

/// Whether a written type is `target`, or holds it.
fn mentions(written: &Shape, target: &Shape) -> bool {
    if written.path == target.path
        && written.args.len() == target.args.len()
        && written
            .args
            .iter()
            .zip(&target.args)
            .all(|(written, target)| mentions(written, target))
    {
        return true;
    }
    written
        .args
        .iter()
        .any(|argument| mentions(argument, target))
}

/// Whether a getter may hand out the peeled field type in another form:
/// `[T]` for `Vec<T>`, and what a `String`-like type or an atomic hands out.
fn hands_out(written: &[&Shape], peeled: &Shape) -> bool {
    let handled = match peeled.path.last().map(String::as_str) {
        Some("Vec") if peeled.args.len() == 1 => Some(Handed::Array(&peeled.args[0])),
        Some(name) => HANDED_OUT
            .iter()
            .find(|(from, _)| *from == name)
            .map(|(_, to)| Handed::Name(to)),
        None => None,
    };
    let Some(handled) = handled else {
        return false;
    };
    written.iter().any(|candidate| match handled {
        Handed::Array(element) => mentions_array(candidate, element),
        Handed::Name(name) => mentions_name(candidate, name),
    })
}

enum Handed<'a> {
    Array(&'a Shape),
    Name(&'a str),
}

/// Whether a written type is the array `element` writes, or holds it.
fn mentions_array(written: &Shape, element: &Shape) -> bool {
    (written.path.is_empty() && written.args.len() == 1 && mentions(&written.args[0], element))
        || written
            .args
            .iter()
            .any(|argument| mentions_array(argument, element))
}

/// Whether a written type names `name` somewhere.
fn mentions_name(written: &Shape, name: &str) -> bool {
    written.path.last().is_some_and(|segment| segment == name)
        || written
            .args
            .iter()
            .any(|argument| mentions_name(argument, name))
}

fn peel_holder(ty: &Shape) -> &Shape {
    let mut current = ty;
    loop {
        let Some(name) = current.path.last().map(String::as_str) else {
            return current;
        };
        if HOLDERS.contains(&name) && current.args.len() == 1 {
            current = &current.args[0];
        } else {
            return current;
        }
    }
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
