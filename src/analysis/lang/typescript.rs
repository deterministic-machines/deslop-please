//! TypeScript's rules. A TypeScript producer writes `this` as a `local`
//! named so; a name a member is read from with a symbol only when an
//! `import * as` binds it; `(x)` as an `other` named `()`, `await x` one
//! named `await`, `x!` one named `!` and `x as T` one named `as`; `a, b` one
//! named `,`; `x++` and `x--` as `op`s named so, `delete x` as one named
//! `delete`; and `try` and `throw` as `other`s named so. Getters and
//! setters carry an annotation named `get` or `set`.

use super::{Access, Accessor, Body, Forwarding, Receiver, Shape, first_of, is_callee};
use crate::ir::{Def, Kind, Node, Type};

/// Methods of JavaScript's collections that change what they are called on.
const MUTATING: [&str; 12] = [
    "push", "pop", "shift", "unshift", "splice", "sort", "reverse", "fill", "set", "delete",
    "clear", "add",
];

/// What works something out, besides an operator, a branch and a loop.
const COMPUTES: [&str; 2] = ["try", "throw"];

/// A type as the old extraction weighed it: a union, an intersection,
/// `readonly`, `?`, `...`, `keyof` and `T[K]` by their first part, `T[]` as
/// an `Array` of `T`, and what has no name of its own as nothing.
pub(super) fn shape(ty: &Type) -> Option<Shape> {
    let first = || ty.args.first().and_then(shape);
    match ty.name.as_str() {
        "|" | "&" | "readonly" | "?" | "..." | "keyof" => first(),
        "typeof" => ty
            .args
            .first()
            .filter(|arg| !arg.name.contains('.') && arg.args.is_empty())
            .and_then(shape),
        "[]" if ty.args.len() == 1 => Some(Shape::named(vec!["Array".to_owned()], vec![first()?])),
        "[]" => first(),
        "()" | "fn" | "new" | "{}" | "?:" | "infer" | "is" | "asserts" | "<>" | "=>" | "" => None,
        name if name.contains(['`', '{', '(', '<', '[', ' ']) => None,
        name => Some(Shape::named(
            name.split('.').map(str::to_owned).collect(),
            ty.args.iter().filter_map(shape).collect(),
        )),
    }
}

fn is_other(node: &Node, names: &[&str]) -> bool {
    node.kind == Kind::Other && names.contains(&node.name())
}

fn is_this(node: &Node) -> bool {
    node.kind == Kind::Local && node.name() == "this"
}

/// `x = ..`, `x += ..`, `x++`, `delete x`, or anything indexed by or into
/// `x`, through parentheses, `!` and `as`.
fn in_write_position(node: &Node, above: &[&Node]) -> bool {
    let mut current = node;
    for parent in above.iter().rev() {
        if is_other(parent, &["()", "!", "as"]) {
            current = parent;
            continue;
        }
        return match parent.kind {
            Kind::Index => true,
            Kind::Assign => first_of(parent, current),
            Kind::Op => matches!(parent.name(), "++" | "--" | "delete"),
            _ => false,
        };
    }
    false
}

/// `return x`, through parentheses and lists.
fn in_return_position(above: &[&Node]) -> bool {
    for parent in above.iter().rev() {
        match parent.kind {
            Kind::Return => return true,
            Kind::Other if matches!(parent.name(), "()" | ",") => {}
            _ => return false,
        }
    }
    false
}

/// `this.x = p`, with `p` one of `params`, through parentheses, `as` and the
/// value it indexes.
fn assigned_param(node: &Node, above: &[&Node], params: &[&str]) -> bool {
    let mut current = node;
    for parent in above.iter().rev() {
        if is_other(parent, &["()", "as"]) {
        } else if parent.kind == Kind::Index {
            if !first_of(parent, current) {
                return false;
            }
        } else if parent.kind == Kind::Assign {
            return parent.children.get(1).is_some_and(|value| {
                matches!(value.kind, Kind::Local | Kind::Name) && params.contains(&value.name())
            });
        } else {
            return false;
        }
        current = parent;
    }
    false
}

/// What a member's use does with it. The member a chain reaches through is
/// worked on when what is reached is written or changed, and otherwise has
/// a method called on it; the last is written, called, or read.
pub(super) fn access(node: &Node, above: &[&Node]) -> Access {
    if node.kind != Kind::Field {
        return Access::CopyOrRead;
    }
    if let Some((&outer, outer_above)) = above.split_last()
        && outer.kind == Kind::Field
        && first_of(outer, node)
    {
        return if is_callee(outer, outer_above) {
            if MUTATING.contains(&outer.name()) {
                Access::Work
            } else {
                Access::MethodCall
            }
        } else if in_write_position(outer, outer_above) {
            Access::Work
        } else {
            Access::MethodCall
        };
    }
    let called = is_callee(node, above);
    if in_write_position(node, above) || (called && MUTATING.contains(&node.name())) {
        Access::Work
    } else if called {
        Access::MethodCall
    } else {
        Access::CopyOrRead
    }
}

/// What a chain of members is read from, and the members, innermost first.
fn chain(node: &Node) -> (&Node, Vec<&Node>) {
    let mut fields = Vec::new();
    let mut at = node;
    while at.kind == Kind::Field {
        fields.push(at);
        match at.children.first() {
            Some(value) => at = value,
            None => break,
        }
    }
    fields.reverse();
    (at, fields)
}

pub(super) fn receiver(node: &Node) -> Receiver<'_> {
    match node.kind {
        _ if is_this(node) => Receiver::SelfValue,
        Kind::Local | Kind::Name
            if node.symbol.is_some()
                || node.name().chars().next().is_some_and(char::is_uppercase) =>
        {
            Receiver::Path
        }
        Kind::Local | Kind::Name => Receiver::Local(node.name()),
        Kind::Field => {
            let (base, fields) = chain(node);
            match receiver(base) {
                Receiver::Unknown => Receiver::Unknown,
                base => Receiver::FieldChain {
                    base: Box::new(base),
                    fields,
                },
            }
        }
        Kind::Call => Receiver::CallResult,
        Kind::Other if matches!(node.name(), "()" | "await") => node
            .children
            .first()
            .map_or(Receiver::Unknown, |inner| receiver(inner)),
        _ => Receiver::Unknown,
    }
}

/// Every node of `node` outside the functions written in it, each with what
/// holds it.
fn walk_outside_closures<'w>(node: &'w Node, visit: &mut impl FnMut(&'w Node, &[&'w Node])) {
    fn go<'w>(
        node: &'w Node,
        above: &mut Vec<&'w Node>,
        visit: &mut impl FnMut(&'w Node, &[&'w Node]),
    ) {
        if node.kind == Kind::Closure {
            return;
        }
        visit(node, above);
        above.push(node);
        for child in &node.children {
            go(child, above, visit);
        }
        above.pop();
    }
    go(node, &mut Vec::new(), visit);
}

fn has_annotation(def: &Def, name: &str) -> bool {
    def.annotations
        .iter()
        .any(|annotation| is_other(annotation, &[name]))
}

pub(super) fn body(def: &Def) -> Body<'_> {
    let Some(code) = &def.body else {
        return Body::default();
    };
    let takes_self = def.params.first().is_some_and(|param| param.receiver);
    let params: Vec<&str> = def
        .params
        .iter()
        .filter(|param| !param.receiver)
        .map(|param| param.name.as_str())
        .collect();
    let mut ops = false;
    let mut calls = 0usize;
    let mut reaches = false;
    let mut mutated = false;
    let mut handed_out = false;
    let mut accessor = Accessor::default();
    walk_outside_closures(code, &mut |node, above| match node.kind {
        Kind::Op | Kind::Branch | Kind::Loop => ops = true,
        Kind::Other if COMPUTES.contains(&node.name()) => ops = true,
        Kind::Call => calls += 1,
        Kind::Field
            if !above
                .last()
                .is_some_and(|parent| parent.kind == Kind::Field && first_of(parent, node)) =>
        {
            let (base, fields) = chain(node);
            if !is_this(base) {
                return;
            }
            let single = fields.len() == 1;
            let called = is_callee(node, above);
            let write = in_write_position(node, above);
            if called {
                mutated |= MUTATING.contains(&node.name());
                reaches = true;
            } else if write {
                mutated = true;
                if single && assigned_param(node, above, &params) {
                    let op = accessor.ops.entry(node.name().to_owned()).or_default();
                    if op.field.is_none() {
                        op.field.clone_from(&node.symbol);
                    }
                    op.write = true;
                    op.lent = true;
                    handed_out = true;
                } else if !single {
                    reaches = true;
                }
            } else if single {
                let op = accessor.ops.entry(node.name().to_owned()).or_default();
                if op.field.is_none() {
                    op.field.clone_from(&node.symbol);
                }
                handed_out |= in_return_position(above);
            } else {
                reaches = true;
            }
        }
        _ => {}
    });
    let forwarding = forwarding(code, &params);
    let computes = if forwarding.is_some() {
        ops
    } else {
        ops || reaches || calls > 0
    };
    // A getter lends its receiver to read, a setter to write, and another
    // method to write when it changes it.
    let getter = has_annotation(def, "get");
    accessor.lends_to_write = has_annotation(def, "set") || (!getter && mutated);
    let accessor = (takes_self && !computes && handed_out).then_some(accessor);
    Body {
        computes,
        forwarding,
        accessor,
    }
}

/// A body that is one call, or returns one, passing only its parameters on.
fn forwarding<'w>(code: &'w Node, params: &[&str]) -> Option<Forwarding<'w>> {
    let call = match code.kind {
        Kind::Call => code,
        Kind::Block => match code.children.as_slice() {
            [statement] if statement.kind == Kind::Call => statement,
            [statement] if statement.kind == Kind::Return => match statement.children.as_slice() {
                [value] if value.kind == Kind::Call => value,
                _ => return None,
            },
            _ => return None,
        },
        _ => return None,
    };
    let (callee, arguments) = call.children.split_first()?;
    for argument in arguments {
        if argument.kind != Kind::Local || !params.contains(&argument.name()) {
            return None;
        }
    }
    match callee.kind {
        Kind::Name | Kind::Local => Some(Forwarding {
            callee,
            fields: Vec::new(),
        }),
        Kind::Field => {
            let fields = match receiver(callee.children.first()?) {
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

/// Whether a member access that names nothing is one the old extraction
/// counted: not a call of a module's member through `import * as`.
pub(super) fn is_placed(node: &Node, above: &[&Node]) -> bool {
    let namespace = node
        .children
        .first()
        .is_some_and(|base| base.kind == Kind::Name && base.symbol.is_some());
    !(namespace && is_callee(node, above))
}

/// The members `typeof a.b.c` reads that the old extraction counted as
/// accesses: `b` from `a` and `c` from `a.b`, but nothing read from `this`
/// or a path itself.
pub(super) fn queried_members(ty: &Type) -> Vec<&str> {
    if ty.name != "typeof" {
        return Vec::new();
    }
    let Some(query) = ty.args.first() else {
        return Vec::new();
    };
    let mut segments = query.name.split('.');
    let base = segments.next().unwrap_or_default();
    let direct = base != "this" && !base.chars().next().is_some_and(char::is_uppercase);
    segments
        .enumerate()
        .filter(|&(at, _)| at > 0 || direct)
        .map(|(_, member)| member)
        .collect()
}
