//! What a function's body does with its receiver and its parameters.

use std::collections::BTreeMap;

use super::receiver::{Receiver, chain, receiver, receiver_name};
use super::{Language, access, first_of, is_callee};
use crate::analysis::access::{Access, assignment};
use crate::ir::{Def, Form, Kind, Node, Passing, Type};

#[derive(Debug, Default)]
pub(in crate::analysis) struct Body<'w> {
    pub computes: bool,
    pub forwarding: Option<Forwarding<'w>>,
    pub accessor: Option<Accessor>,
}

/// A body that is one call, each argument a parameter.
#[derive(Debug)]
pub(in crate::analysis) struct Forwarding<'w> {
    pub callee: &'w Node,
    /// The fields of the receiver the method is called on, from its base out.
    pub fields: Vec<&'w Node>,
}

#[derive(Debug, Default)]
pub(in crate::analysis) struct Accessor {
    pub ops: BTreeMap<String, Op>,
    /// It takes its receiver by value, giving or taking fields whole.
    pub by_value: bool,
    /// It borrows its receiver to read, returns a type that points nowhere,
    /// and writes nothing.
    pub returns_copies: bool,
    /// It overwrites through a shared borrow, calls a parameter, or returns a
    /// borrow to write.
    pub lends_to_write: bool,
}

/// How a body reaches one field of its receiver.
#[derive(Debug, Default)]
pub(in crate::analysis) struct Op {
    pub field: Option<String>,
    pub lent: bool,
    pub shared_borrow: bool,
    pub write: bool,
}

impl Accessor {
    fn field(&mut self, field: &Node) -> &mut Op {
        let op = self.ops.entry(field.name().to_owned()).or_default();
        if op.field.is_none() {
            op.field.clone_from(&field.symbol);
        }
        op
    }
}

#[derive(Default)]
struct Effects {
    accessor: Accessor,
    computes: bool,
    calls: bool,
    reaches: bool,
    hands_out: bool,
    writes: bool,
}

struct Function<'w> {
    language: Option<Language>,
    def: &'w Def,
    params: Vec<&'w str>,
    passing: Option<Passing>,
}

impl<'w> Function<'w> {
    fn is_param(&self, node: &Node) -> bool {
        node.kind == Kind::Local && self.params.contains(&node.name())
    }

    fn is_self(&self, node: &Node) -> bool {
        receiver(Some(self.def), node) == Receiver::SelfValue
    }

    /// Python functions can also take an explicit `self` outside a class.
    fn forwards_self(&self, node: &Node) -> bool {
        self.is_self(node)
            || (self.language == Some(Language::Python)
                && node.name() == "self"
                && self.is_param(node))
    }

    fn forwarding(&self, code: &'w Node) -> Option<Forwarding<'w>> {
        let statement = match code.kind {
            Kind::Call => code,
            Kind::Block => {
                let mut statements = code.children.as_slice();
                if self.language == Some(Language::Python)
                    && let Some((first, rest)) = statements.split_first()
                    && matches!(first.kind, Kind::Lit | Kind::Template)
                {
                    statements = rest;
                }
                let [statement] = statements else { return None };
                statement
            }
            _ => return None,
        };
        let call = match statement.kind {
            Kind::Call => statement,
            Kind::Return if self.language != Some(Language::Rust) => {
                let [value] = statement.children.as_slice() else {
                    return None;
                };
                if value.kind != Kind::Call {
                    return None;
                }
                value
            }
            _ => return None,
        };
        let (callee, arguments) = call.children.split_first()?;
        if !arguments.iter().all(|argument| {
            let value = unwrapped(argument);
            self.is_param(value)
                || (self.language != Some(Language::Go) && self.forwards_self(value))
        }) {
            return None;
        }
        let fields = match callee.kind {
            Kind::Field => {
                let value = unwrapped(callee.children.first()?);
                let (base, fields) = chain(value)?;
                if self.forwards_self(base) || (fields.is_empty() && self.is_param(base)) {
                    fields
                } else {
                    return None;
                }
            }
            // A path through the current type does not name an item a
            // reader of this module could use in its place.
            Kind::Name if matches_current_type(callee.name()) => return None,
            Kind::Name | Kind::Local => Vec::new(),
            _ => return None,
        };
        Some(Forwarding { callee, fields })
    }

    fn call(&self, effects: &mut Effects, call: &Node) {
        let methods = super::methods(self.language);
        effects.calls = true;
        let Some(callee) = call.children.first() else {
            return;
        };
        let name = last(callee.name());
        if methods.overwrites.contains(&name) && callee.kind == Kind::Field {
            effects.accessor.lends_to_write = true;
            if let Some((base, fields)) = callee.children.first().and_then(chain)
                && self.is_self(base)
                && let Some(first) = fields.first()
            {
                let op = effects.accessor.field(first);
                op.write = true;
                op.lent = true;
            }
        }
        // Rust counts a call as work unless its name establishes that it
        // passes a value on. A single forwarding call is tested separately.
        if self.language == Some(Language::Rust) {
            let parameter = self.params.contains(&name);
            if parameter && callee.kind != Kind::Field {
                effects.accessor.lends_to_write = true;
            }
            effects.computes |= !parameter && !methods.passes.contains(&name);
        }
    }

    fn field(&self, effects: &mut Effects, node: &Node, above: &[&Node]) {
        // Owned receivers and explicit borrows can lend fields through
        // places such as an index or a dereference.
        if owned_or_borrowed(self.passing) {
            if !is_callee(node, above)
                && node.children.first().is_some_and(|base| self.is_self(base))
            {
                let written = assignment(node, above).is_some();
                let access = access(self.language, node, above);
                let op = effects.accessor.field(node);
                op.write |= written;
                op.shared_borrow |= access == Access::SharedBorrow;
                op.lent |= matches!(access, Access::MethodCall | Access::Work);
            }
            return;
        }
        if above
            .last()
            .is_some_and(|parent| parent.kind == Kind::Field && first_of(parent, node))
        {
            return;
        }
        let Some((base, fields)) = chain(node) else {
            return;
        };
        if !self.is_self(base) {
            return;
        }
        let [field] = fields.as_slice() else {
            effects.reaches = true;
            return;
        };
        if is_callee(node, above) {
            effects.reaches = true;
        } else if let Some(write) = assignment(node, above) {
            effects.writes = true;
            let value = write.children.get(1);
            if value.is_some_and(|value| self.is_param(value)) {
                let op = effects.accessor.field(field);
                op.write = true;
                op.lent = true;
                effects.hands_out = true;
            } else if self.language != Some(Language::TypeScript) {
                effects.reaches = true;
            }
        } else {
            let parent = above.last().map(|parent| parent.kind);
            if matches!(parent, Some(Kind::Index | Kind::Lookup | Kind::Slice))
                && self.language != Some(Language::Go)
            {
                effects.reaches = true;
                return;
            }
            let op = effects.accessor.field(field);
            op.lent |= parent == Some(Kind::Address);
            effects.hands_out |= above
                .iter()
                .rev()
                .find(|parent| !matches!(parent.kind, Kind::Address | Kind::Group | Kind::Deref))
                .is_some_and(|parent| parent.kind == Kind::Return);
        }
    }
}

pub(in crate::analysis) fn body(language: Option<Language>, def: &Def) -> Body<'_> {
    let Some(code) = &def.body else {
        return Body::default();
    };
    let this = Function {
        language,
        def,
        passing: def
            .params
            .first()
            .filter(|param| param.receiver)
            .and_then(|param| param.passing),
        params: def
            .params
            .iter()
            .filter(|param| !param.receiver)
            .map(|param| param.name.as_str())
            .collect(),
    };
    let mut effects = Effects::default();
    super::walk_code(
        code,
        language == Some(Language::Rust),
        &mut |node, above| match node.kind {
            Kind::Op | Kind::Branch | Kind::Loop => effects.computes = true,
            Kind::Call => this.call(&mut effects, node),
            Kind::Field if receiver_name(def).is_some() => this.field(&mut effects, node, above),
            _ => {}
        },
    );
    let forwarding = this.forwarding(code);
    let accessor = if owned_or_borrowed(this.passing) {
        let shared = this.passing == Some(Passing::SharedBorrow);
        effects.accessor.by_value = this.passing == Some(Passing::Owned);
        effects.accessor.lends_to_write |= def.ty.as_ref().is_some_and(lends_to_write_type);
        effects.accessor.returns_copies = shared
            && def.ty.as_ref().is_some_and(|ty| !points_type(ty))
            && !effects.accessor.ops.values().any(|op| op.write)
            && !effects.accessor.lends_to_write;
        !effects.accessor.ops.is_empty()
    } else {
        if language != Some(Language::Rust) {
            effects.computes |= forwarding.is_none() && (effects.calls || effects.reaches);
        }
        effects.accessor.lends_to_write =
            super::is_setter(def) || (!super::is_getter(def) && effects.writes);
        effects.hands_out
    };
    let accessor = (accessor && !effects.computes).then_some(effects.accessor);
    Body {
        computes: effects.computes,
        forwarding,
        accessor,
    }
}

fn owned_or_borrowed(passing: Option<Passing>) -> bool {
    matches!(
        passing,
        Some(Passing::Owned | Passing::SharedBorrow | Passing::MutableBorrow)
    )
}

fn unary(node: &Node) -> bool {
    node.kind == Kind::Op && node.children.len() == 1 && !node.name().ends_with('!')
}

/// The value threaded through a borrow, dereference or argument expansion.
fn unwrapped(mut node: &Node) -> &Node {
    while matches!(
        node.kind,
        Kind::Ref | Kind::Deref | Kind::Propagate | Kind::Spread
    ) || unary(node)
    {
        let Some(child) = node.children.first() else {
            break;
        };
        node = child;
    }
    node
}

fn matches_current_type(path: &str) -> bool {
    path == "Self" || path.starts_with("Self::")
}

fn last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn points_type(ty: &Type) -> bool {
    ty.walk().into_iter().any(|ty| {
        let name = last(&ty.name);
        matches!(
            ty.form,
            Some(Form::Reference | Form::MutableReference | Form::Pointer | Form::Lifetime)
        ) || matches!(ty.name.as_str(), "&" | "&mut" | "*const" | "*mut" | "impl")
            || ty.name.starts_with('\'')
            || super::rust::BORROW_TYPES.contains(&name)
            || name.ends_with(super::rust::GUARD_SUFFIX)
    })
}

fn lends_to_write_type(ty: &Type) -> bool {
    ty.walk().into_iter().any(|ty| {
        let name = last(&ty.name);
        matches!(ty.form, Some(Form::MutableReference | Form::Pointer))
            || ty.name == "impl"
            || name.ends_with(super::rust::MUTABLE_SUFFIX)
            || (name.ends_with(super::rust::GUARD_SUFFIX)
                && !name.ends_with(super::rust::READ_GUARD_SUFFIX))
    })
}
