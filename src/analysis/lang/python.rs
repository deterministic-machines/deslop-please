//! Python's rules. A Python producer writes `self` as a `local` or a `name`
//! named so, a name an attribute is read from as a `name` with a symbol only
//! when an import binds it, `(x)` as an `other` named `()`, a list of
//! targets as one named `,`, `tuple` or `list`, what a `for` assigns as one
//! named `=` under the `loop`, `del` as one named `del`, `(a := b)` as one
//! named `:=`, an annotation with no value as one named `annotated`, and
//! `with`, `try`, `raise` and `yield` as ones named so. A union is a type
//! named `|`.

use super::{Access, Accessor, Body, Forwarding, Receiver, Shape, first_of, is_callee};
use crate::ir::{Def, Kind, Node, Type};

/// Methods of Python's collections that change what they are called on.
const MUTATING: [&str; 22] = [
    "append",
    "appendleft",
    "add",
    "clear",
    "difference_update",
    "discard",
    "extend",
    "extendleft",
    "insert",
    "intersection_update",
    "pop",
    "popleft",
    "popitem",
    "remove",
    "reverse",
    "rotate",
    "setdefault",
    "sort",
    "symmetric_difference_update",
    "update",
    "__delitem__",
    "__setitem__",
];

/// What works something out, besides an operator, a branch and a loop.
const COMPUTES: [&str; 5] = [":=", "with", "try", "raise", "yield"];

fn is_none(shape: &Shape) -> bool {
    matches!(
        shape.path.last().map(String::as_str),
        Some("None" | "NoneType")
    )
}

pub(super) fn shape(ty: &Type) -> Option<Shape> {
    if ty.name == "|" {
        return ty
            .args
            .iter()
            .filter_map(shape)
            .find(|member| !is_none(member));
    }
    let plain = !ty.name.is_empty()
        && ty
            .name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '.' || c == '_');
    plain.then(|| {
        Shape::named(
            ty.name.split('.').map(str::to_owned).collect(),
            ty.args.iter().filter_map(shape).collect(),
        )
    })
}

fn is_other(node: &Node, names: &[&str]) -> bool {
    node.kind == Kind::Other && names.contains(&node.name())
}

fn is_self(node: &Node) -> bool {
    matches!(node.kind, Kind::Local | Kind::Name) && node.name() == "self"
}

/// The outermost attribute of the chain `node` is part of, and what holds it.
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

/// What a chain of attributes is read from, and the attributes, innermost
/// first; `None` when it is read from an element, as `xs[0].name` is.
fn chain(node: &Node) -> Option<(&Node, Vec<&Node>)> {
    let mut fields = Vec::new();
    let mut at = node;
    while at.kind == Kind::Field {
        fields.push(at);
        at = at.children.first()?;
    }
    if at.kind == Kind::Index {
        return None;
    }
    fields.reverse();
    Some((at, fields))
}

/// Whether a chain of attributes is one Python's reading places: one not
/// read from an element.
pub(super) fn is_placed(node: &Node) -> bool {
    chain(node).is_some()
}

/// `x = ..`, `x[i] = ..`, `del x`, `x += ..`, `for x in ..`, through
/// parentheses and lists of targets.
fn in_write_position(node: &Node, above: &[&Node]) -> bool {
    let mut current = node;
    for (at, parent) in above.iter().enumerate().rev() {
        if is_other(parent, &["()", ",", "list", "tuple"]) {
        } else if parent.kind == Kind::Index {
            if !first_of(parent, current) {
                return false;
            }
        } else if parent.kind == Kind::Assign || is_other(parent, &[":=", "annotated"]) {
            return first_of(parent, current);
        } else if is_other(parent, &["="]) {
            return at > 0 && above[at - 1].kind == Kind::Loop;
        } else {
            return is_other(parent, &["del"]);
        }
        current = parent;
    }
    false
}

/// `x[i]`, read.
fn is_indexed(node: &Node, above: &[&Node]) -> bool {
    above
        .last()
        .is_some_and(|parent| parent.kind == Kind::Index && first_of(parent, node))
}

/// `return x`, through parentheses.
fn in_return_position(above: &[&Node]) -> bool {
    for parent in above.iter().rev() {
        match parent.kind {
            Kind::Return => return true,
            Kind::Other if parent.name() == "()" => {}
            _ => return false,
        }
    }
    false
}

/// `self.x = p`, with `p` one of `params`, through parentheses and an index.
fn assigned_param(node: &Node, above: &[&Node], params: &[&str]) -> bool {
    let mut current = node;
    for parent in above.iter().rev() {
        if is_other(parent, &["()"]) {
        } else if parent.kind == Kind::Index {
            if !first_of(parent, current) {
                return false;
            }
        } else if parent.kind == Kind::Assign {
            return first_of(parent, current)
                && parent.children.get(1).is_some_and(|value| {
                    matches!(value.kind, Kind::Local | Kind::Name) && params.contains(&value.name())
                });
        } else {
            return false;
        }
        current = parent;
    }
    false
}

/// Every link of a chain is used as its outermost is: written, indexed or
/// changed by a method, it is worked on; called, a method is called on it.
pub(super) fn access(node: &Node, above: &[&Node]) -> Access {
    if node.kind != Kind::Field {
        return Access::CopyOrRead;
    }
    let (outer, outer_above) = outermost(node, above);
    let call = is_callee(outer, outer_above);
    if in_write_position(outer, outer_above)
        || is_indexed(outer, outer_above)
        || (call && MUTATING.contains(&outer.name()))
    {
        Access::Work
    } else if call {
        Access::MethodCall
    } else {
        Access::CopyOrRead
    }
}

pub(super) fn receiver(node: &Node) -> Receiver<'_> {
    match node.kind {
        _ if is_self(node) => Receiver::SelfValue,
        Kind::Local => Receiver::Local(node.name()),
        Kind::Name
            if node.symbol.is_some()
                || node.name().chars().next().is_some_and(char::is_uppercase) =>
        {
            Receiver::Path
        }
        Kind::Name => Receiver::Local(node.name()),
        Kind::Field => match chain(node) {
            Some((base, fields)) => match receiver(base) {
                Receiver::Unknown => Receiver::Unknown,
                base => Receiver::FieldChain {
                    base: Box::new(base),
                    fields,
                },
            },
            None => Receiver::Unknown,
        },
        Kind::Call => Receiver::CallResult,
        Kind::Other if node.name() == "()" => node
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
    let takes_self = def.params.first().is_some_and(|param| param.receiver);
    let params: Vec<&str> = def.params.iter().map(|param| param.name.as_str()).collect();
    let mut ops = false;
    let mut calls = 0usize;
    let mut reaches = false;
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
            let Some((base, fields)) = chain(node) else {
                return;
            };
            if !is_self(base) {
                return;
            }
            let single = fields.len() == 1;
            if is_callee(node, above) {
                reaches = true;
            } else if in_write_position(node, above) {
                if single && assigned_param(node, above, &params) {
                    let op = accessor.ops.entry(node.name().to_owned()).or_default();
                    if op.field.is_none() {
                        op.field.clone_from(&node.symbol);
                    }
                    op.write = true;
                    op.lent = true;
                    handed_out = true;
                } else {
                    reaches = true;
                }
            } else if is_indexed(node, above) {
                reaches = true;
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
    let accessor = (takes_self && !computes && handed_out).then_some(accessor);
    Body {
        computes,
        forwarding,
        accessor,
    }
}

/// A body that is one call, or returns one, after its docstring, passing
/// only its parameters on.
fn forwarding<'w>(code: &'w Node, params: &[&str]) -> Option<Forwarding<'w>> {
    if code.kind != Kind::Block {
        return None;
    }
    let statements = match code.children.split_first() {
        Some((first, rest)) if first.kind == Kind::Lit || is_other(first, &["str"]) => rest,
        _ => code.children.as_slice(),
    };
    let [statement] = statements else {
        return None;
    };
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

/// Whether a method is a property's setter, which lends its receiver to
/// write.
pub(super) fn is_setter(def: &Def) -> bool {
    def.annotations.iter().any(|annotation| {
        matches!(annotation.kind, Kind::Field | Kind::Name) && annotation.name() == "setter"
    })
}
