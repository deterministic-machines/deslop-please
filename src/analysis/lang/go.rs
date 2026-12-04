//! Go's rules. A Go producer writes a method's receiver as a `local` named
//! as its first parameter, a package before a selector as a `name` with the
//! package's symbol, a deref as an `other` named `*`, `(x)` as one named
//! `()`, `x[i:j]` as one named `[:]`, a list of values as one named `,`,
//! `go` and `defer` as ones named so, and the types the language builds as
//! `*`, `[]`, `[N]`, `map`, `chan`, `fn`, `struct`, `interface` and `...`,
//! with a function's several results as one `()`.

use super::{Access, Accessor, Body, Forwarding, Receiver, Shape, first_of, is_callee};
use crate::ir::{Def, Kind, Node, Type};

/// Builtins that change what their first argument holds.
const MUTATING_BUILTINS: [&str; 4] = ["append", "copy", "delete", "clear"];

pub(super) fn shape(ty: &Type) -> Option<Shape> {
    let mut args = ty.args.iter();
    let named = |name: &str, args: Vec<Shape>| Some(Shape::named(vec![name.to_owned()], args));
    match ty.name.as_str() {
        "*" => {
            let mut inner = shape(args.next()?)?;
            inner.mut_ref = true;
            Some(inner)
        }
        "..." | "~" | "|" => shape(args.next()?),
        "[]" => named("slice", args.next().and_then(shape).into_iter().collect()),
        "map" => named("Map", vec![shape(args.next()?)?, shape(args.next()?)?]),
        "chan" | "<-chan" | "chan<-" => {
            named("chan", args.next().and_then(shape).into_iter().collect())
        }
        "()" => args.find_map(|arg| {
            shape(arg).filter(|found| found.path.last().map(String::as_str) != Some("error"))
        }),
        "fn" | "struct" | "interface" | "" => None,
        name if name.starts_with('[') => {
            named("array", args.next().and_then(shape).into_iter().collect())
        }
        name => Some(Shape::named(
            name.split('.').map(str::to_owned).collect(),
            args.filter_map(shape).collect(),
        )),
    }
}

/// The name `def` gives its receiver.
fn receiver_name(def: &Def) -> Option<&str> {
    def.params
        .first()
        .filter(|param| param.receiver)
        .map(|param| param.name.as_str())
}

/// Whether `node` is an operator of one part: `!x`, `-x`, `<-ch`.
fn is_unary(node: &Node) -> bool {
    node.kind == Kind::Op && node.children.len() == 1
}

fn is_other(node: &Node, names: &[&str]) -> bool {
    node.kind == Kind::Other && names.contains(&node.name())
}

/// The outermost selector of the chain `node` is part of, and what holds it.
fn outermost<'a, 'n>(node: &'a Node, above: &'n [&'a Node]) -> (&'a Node, &'n [&'a Node]) {
    let (mut node, mut above) = (node, above);
    while let Some(parent) = above.last() {
        if parent.kind != Kind::Field || !first_of(parent, node) {
            break;
        }
        node = parent;
        above = &above[..above.len() - 1];
    }
    (node, above)
}

/// Whether `node` indexes or slices: `x[i]`, `x[i:j]`.
fn is_index(node: &Node) -> bool {
    node.kind == Kind::Index || is_other(node, &["[:]"])
}

/// `q.items = ..`, `q.items[i] = ..`, `q.items[i]++`, `*q.items = ..`.
fn in_write_position(node: &Node, above: &[&Node]) -> bool {
    let mut current = node;
    for parent in above.iter().rev() {
        if is_index(parent) {
            if !first_of(parent, current) {
                return false;
            }
        } else if parent.kind == Kind::Assign {
            return first_of(parent, current);
        } else if parent.kind == Kind::Op && matches!(parent.name(), "++" | "--") {
            return true;
        } else if !is_other(parent, &["()", ",", "*"]) {
            return false;
        }
        current = parent;
    }
    false
}

/// Whether reading `node` reaches into it: a write, an index or a slice of
/// it, its address, or a builtin that changes it.
fn reaches_into(node: &Node, above: &[&Node]) -> bool {
    if in_write_position(node, above) {
        return true;
    }
    let mut current = node;
    for parent in above.iter().rev() {
        if is_index(parent) {
            return first_of(parent, current);
        }
        match parent.kind {
            Kind::Other if is_other(parent, &["()", ",", "*"]) => {}
            Kind::Ref => return true,
            Kind::Call => {
                let first_argument = parent
                    .children
                    .get(1)
                    .is_some_and(|argument| std::ptr::eq(argument, current));
                return first_argument
                    && parent.children.first().is_some_and(|callee| {
                        matches!(callee.kind, Kind::Name | Kind::Local)
                            && MUTATING_BUILTINS.contains(&callee.name())
                    });
            }
            _ => return false,
        }
        current = parent;
    }
    false
}

/// Whether `node` is what a `return` gives back.
fn in_return_position(above: &[&Node]) -> bool {
    for parent in above.iter().rev() {
        match parent.kind {
            Kind::Return => return true,
            Kind::Ref => {}
            Kind::Op if is_unary(parent) => {}
            Kind::Other if is_other(parent, &["()", ",", "*"]) => {}
            _ => return false,
        }
    }
    false
}

/// `&q.field`.
fn address_taken(above: &[&Node]) -> bool {
    for parent in above.iter().rev() {
        match parent.kind {
            Kind::Other if parent.name() == "()" => {}
            Kind::Ref => return true,
            _ => return false,
        }
    }
    false
}

/// `q.items = p`, with `p` one of `params`.
fn assigned_param(node: &Node, above: &[&Node], params: &[&str]) -> bool {
    let mut current = node;
    for parent in above.iter().rev() {
        if is_index(parent) {
            if !first_of(parent, current) {
                return false;
            }
        } else if parent.kind == Kind::Assign {
            return parent
                .children
                .get(1)
                .is_some_and(|value| value.kind == Kind::Local && params.contains(&value.name()));
        } else if !is_other(parent, &["()", ","]) {
            return false;
        }
        current = parent;
    }
    false
}

pub(super) fn access(node: &Node, above: &[&Node]) -> Access {
    if node.kind != Kind::Field {
        return Access::CopyOrRead;
    }
    let (outer, outer_above) = outermost(node, above);
    if reaches_into(outer, outer_above) {
        Access::Work
    } else if is_callee(outer, outer_above) {
        Access::MethodCall
    } else {
        Access::CopyOrRead
    }
}

pub(super) fn receiver<'w>(def: Option<&Def>, node: &'w Node) -> Receiver<'w> {
    match node.kind {
        Kind::Local if def.and_then(receiver_name) == Some(node.name()) => Receiver::SelfValue,
        Kind::Local => Receiver::Local(node.name()),
        Kind::Name
            if node.symbol.is_some()
                || node.name().chars().next().is_some_and(char::is_uppercase) =>
        {
            Receiver::Path
        }
        Kind::Name => Receiver::Local(node.name()),
        Kind::Field => {
            let mut fields = Vec::new();
            let mut at = node;
            while at.kind == Kind::Field {
                fields.push(at);
                let Some(value) = at.children.first() else {
                    return Receiver::Unknown;
                };
                at = value;
            }
            fields.reverse();
            match receiver(def, at) {
                Receiver::Unknown => Receiver::Unknown,
                base => Receiver::FieldChain {
                    base: Box::new(base),
                    fields,
                },
            }
        }
        Kind::Call => Receiver::CallResult,
        Kind::Ref => peeled(def, node),
        Kind::Other if matches!(node.name(), "*" | "()") => peeled(def, node),
        Kind::Op if is_unary(node) => peeled(def, node),
        _ => Receiver::Unknown,
    }
}

fn peeled<'w>(def: Option<&Def>, node: &'w Node) -> Receiver<'w> {
    node.children
        .first()
        .map_or(Receiver::Unknown, |inner| receiver(def, inner))
}

/// Every node of `node` outside the functions written in it, each with what
/// holds it.
fn walk_outside_closures<'w>(node: &'w Node, visit: &mut impl FnMut(&'w Node, &[&'w Node])) {
    fn go<'w>(
        node: &'w Node,
        above: &mut Vec<&'w Node>,
        visit: &mut impl FnMut(&'w Node, &[&'w Node]),
    ) {
        visit(node, above);
        if node.kind == Kind::Closure {
            return;
        }
        above.push(node);
        for child in &node.children {
            go(child, above, visit);
        }
        above.pop();
    }
    go(node, &mut Vec::new(), visit);
}

pub(super) fn body(def: &Def) -> Body<'_> {
    let Some(code) = &def.body else {
        return Body::default();
    };
    let takes_self = receiver_name(def).is_some();
    let params: Vec<&str> = def
        .params
        .iter()
        .filter(|param| !param.receiver)
        .map(|param| param.name.as_str())
        .collect();
    let mut ops = false;
    let mut calls = 0usize;
    let mut reaches = false;
    let mut handed_out = false;
    let mut accessor = Accessor::default();
    walk_outside_closures(code, &mut |node, above| match node.kind {
        Kind::Op | Kind::Branch | Kind::Loop => ops = true,
        Kind::Other if matches!(node.name(), "go" | "defer") => ops = true,
        Kind::Call => calls += 1,
        Kind::Field
            if !above
                .last()
                .is_some_and(|parent| parent.kind == Kind::Field && first_of(parent, node)) =>
        {
            let Some(chain) = self_chain(def, node) else {
                return;
            };
            let [field] = chain.as_slice() else {
                reaches = true;
                return;
            };
            if is_callee(node, above) {
                reaches = true;
            } else if in_write_position(node, above) {
                if assigned_param(node, above, &params) {
                    let op = accessor.ops.entry(field.name().to_owned()).or_default();
                    if op.field.is_none() {
                        op.field.clone_from(&field.symbol);
                    }
                    op.write = true;
                    op.lent = true;
                    handed_out = true;
                } else {
                    reaches = true;
                }
            } else {
                let op = accessor.ops.entry(field.name().to_owned()).or_default();
                if op.field.is_none() {
                    op.field.clone_from(&field.symbol);
                }
                op.lent |= address_taken(above);
                handed_out |= in_return_position(above);
            }
        }
        _ => {}
    });
    let forwarding = forwarding(def, code, &params);
    let computes = if forwarding.is_some() {
        ops
    } else {
        ops || reaches || calls > 0
    };
    let accessor = (takes_self && !computes && handed_out).then_some(accessor);
    Body {
        computes,
        forwarding,
        accessor,
    }
}

/// The fields of the receiver a selector reaches, innermost first, when it
/// is written on the receiver.
fn self_chain<'w>(def: &Def, node: &'w Node) -> Option<Vec<&'w Node>> {
    match receiver(Some(def), node) {
        Receiver::FieldChain { base, fields } if *base == Receiver::SelfValue => Some(fields),
        _ => None,
    }
}

/// A body that is one call, or returns one, passing only its parameters on.
fn forwarding<'w>(def: &Def, code: &'w Node, params: &[&str]) -> Option<Forwarding<'w>> {
    let [statement] = code.children.as_slice() else {
        return None;
    };
    if code.kind != Kind::Block {
        return None;
    }
    let call = match statement.kind {
        Kind::Call => statement,
        Kind::Return => match statement.children.as_slice() {
            [value] if value.kind == Kind::Call => value,
            _ => return None,
        },
        _ => return None,
    };
    let (callee, arguments) = call.children.split_first()?;
    for argument in arguments {
        let value = match argument {
            argument if is_other(argument, &["..."]) => argument.children.first()?,
            argument => argument,
        };
        if value.kind != Kind::Local || !params.contains(&value.name()) {
            return None;
        }
    }
    match callee.kind {
        Kind::Name | Kind::Local => Some(Forwarding {
            callee,
            fields: Vec::new(),
        }),
        Kind::Field => {
            let fields = match receiver(Some(def), callee.children.first()?) {
                Receiver::SelfValue => Vec::new(),
                Receiver::FieldChain { base, fields } if *base == Receiver::SelfValue => fields,
                Receiver::Local(name) if params.contains(&name) => Vec::new(),
                _ => return None,
            };
            Some(Forwarding { callee, fields })
        }
        _ => None,
    }
}
