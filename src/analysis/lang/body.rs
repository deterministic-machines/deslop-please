//! What a body computes and which values it passes on.
//!
//! Operators, branches, loops and calls that do work compute, including in
//! closures. A single call can forward its parameters even when it computes.
//! An accessor computes nothing and only hands out or overwrites whole fields
//! of its receiver.

use std::collections::BTreeMap;

use super::receiver::receiver_name;
use super::{Language, access, is_callee, last, methods};
use crate::analysis::access::{Access, Methods, assignment, reaches_inside};
use crate::ir::{Def, Kind, Node};

#[derive(Debug, Default)]
pub(in crate::analysis) struct Body<'w> {
    pub computes: bool,
    pub forwarding: Option<Forwarding<'w>>,
    pub accessor: Option<Accessor>,
}

/// A body that is one call, each argument a parameter or the receiver.
#[derive(Debug)]
pub(in crate::analysis) struct Forwarding<'w> {
    pub callee: &'w Node,
    /// The fields of the receiver the method is called on, from its base out.
    pub fields: Vec<&'w Node>,
}

#[derive(Debug, Default)]
pub(in crate::analysis) struct Accessor {
    pub ops: BTreeMap<String, Op>,
    /// It overwrites through a call or calls a parameter.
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
    disqualified: bool,
}

struct Function<'w> {
    language: Option<Language>,
    methods: &'static Methods,
    receiver: Option<&'w str>,
    params: Vec<&'w str>,
}

impl Function<'_> {
    fn is_param(&self, node: &Node) -> bool {
        node.kind == Kind::Local && self.params.contains(&node.name())
    }

    fn is_self(&self, node: &Node) -> bool {
        node.kind == Kind::Local && self.receiver == Some(node.name())
    }

    fn forwarding<'w>(&self, code: &'w Node) -> Option<Forwarding<'w>> {
        let statement = match code.kind {
            Kind::Call => code,
            Kind::Block => {
                let mut statements = code
                    .children
                    .iter()
                    .filter(|node| !matches!(node.kind, Kind::Lit | Kind::Template));
                let statement = statements.next()?;
                if statements.next().is_some() {
                    return None;
                }
                statement
            }
            _ => return None,
        };
        let call = match statement.kind {
            Kind::Call => statement,
            Kind::Return => {
                let [call] = statement.children.as_slice() else {
                    return None;
                };
                if call.kind != Kind::Call {
                    return None;
                }
                call
            }
            _ => return None,
        };
        let (callee, arguments) = call.children.split_first()?;
        if !arguments.iter().all(|argument| {
            let value = unwrapped(argument, true);
            self.is_param(value) || self.is_self(value)
        }) {
            return None;
        }
        let mut fields = Vec::new();
        match callee.kind {
            Kind::Field => {
                let mut base = unwrapped(callee.children.first()?, true);
                while base.kind == Kind::Field {
                    fields.push(base);
                    base = unwrapped(base.children.first()?, true);
                }
                if !(self.is_self(base) || fields.is_empty() && self.is_param(base)) {
                    return None;
                }
                fields.reverse();
            }
            Kind::Name | Kind::Local => {}
            _ => return None,
        }
        Some(Forwarding { callee, fields })
    }

    /// Whether the value being stored comes from parameters.
    fn stores_param(&self, node: &Node) -> bool {
        let node = unwrapped(node, false);
        match node.kind {
            Kind::Group => {
                !node.children.is_empty()
                    && node.children.iter().all(|part| self.stores_param(part))
            }
            Kind::Call => {
                let Some((callee, arguments)) = node.children.split_first() else {
                    return false;
                };
                if !self.methods.passes.contains(&last(callee.name())) {
                    return false;
                }
                match (callee.kind, arguments) {
                    (Kind::Field, _) => callee.children.first(),
                    (Kind::Name | Kind::Local, [argument]) => Some(argument),
                    _ => None,
                }
                .is_some_and(|part| self.stores_param(part))
            }
            _ => self.is_param(node),
        }
    }

    fn call(&self, effects: &mut Effects, call: &Node) {
        let Some((callee, arguments)) = call.children.split_first() else {
            effects.computes = true;
            return;
        };
        let name = last(callee.name());
        let parameter = self.is_param(callee);
        effects.computes |= !parameter && !self.methods.passes.contains(&name);
        effects.accessor.lends_to_write |= parameter;

        if self.methods.overwrites.contains(&name)
            && callee.kind == Kind::Field
            && let Some(field) = callee.children.first().map(|base| unwrapped(base, false))
            && self.receiver_field(field)
        {
            if arguments.is_empty() || arguments.iter().any(|argument| self.stores_param(argument))
            {
                effects.accessor.lends_to_write = true;
                let op = effects.accessor.field(field);
                op.write = true;
                op.lent = true;
            } else {
                effects.disqualified = true;
            }
        }
    }

    fn receiver_field(&self, node: &Node) -> bool {
        node.kind == Kind::Field
            && node
                .children
                .first()
                .is_some_and(|base| self.is_self(unwrapped(base, false)))
    }

    fn field(&self, effects: &mut Effects, node: &Node, above: &[&Node]) {
        if !self.receiver_field(node) || is_callee(node, above) {
            return;
        }
        if reaches_inside(node, above) {
            effects.disqualified = true;
        } else if let Some(write) = assignment(node, above) {
            if write.kind == Kind::Assign
                && write
                    .children
                    .get(1)
                    .is_some_and(|value| self.stores_param(value))
            {
                let op = effects.accessor.field(node);
                op.write = true;
                op.lent = true;
            } else {
                effects.disqualified = true;
            }
        } else {
            let mode = access(self.language, node, above);
            let op = effects.accessor.field(node);
            op.shared_borrow |= mode == Access::SharedBorrow;
            op.lent |= matches!(mode, Access::MethodCall | Access::Work);
        }
    }
}

pub(in crate::analysis) fn body(language: Option<Language>, def: &Def) -> Body<'_> {
    let Some(code) = &def.body else {
        return Body::default();
    };
    let function = Function {
        language,
        methods: methods(language),
        receiver: receiver_name(def),
        params: def
            .params
            .iter()
            .filter(|param| !param.receiver)
            .map(|param| param.name.as_str())
            .collect(),
    };
    let mut effects = Effects::default();
    super::walk(code, &mut |node, above| match node.kind {
        Kind::Op | Kind::Branch | Kind::Loop => effects.computes = true,
        Kind::Call => function.call(&mut effects, node),
        Kind::Field if function.receiver.is_some() => function.field(&mut effects, node, above),
        _ => {}
    });
    let accessor = !effects.computes && !effects.disqualified && !effects.accessor.ops.is_empty();
    Body {
        computes: effects.computes,
        forwarding: function.forwarding(code),
        accessor: accessor.then_some(effects.accessor),
    }
}

/// The value threaded through a borrow, view or argument expansion.
fn unwrapped(mut node: &Node, spread: bool) -> &Node {
    while (matches!(
        node.kind,
        Kind::Ref | Kind::Address | Kind::Deref | Kind::Propagate | Kind::Await | Kind::View
    ) || spread && node.kind == Kind::Spread)
        && let Some(child) = node.children.first()
    {
        node = child;
    }
    node
}
