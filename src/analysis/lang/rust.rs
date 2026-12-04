//! Rust's rules. A Rust producer writes `self` as a `Local`, a path of more
//! than one segment with `::`, a deref as an `Other` named `*`, `?` as one
//! named `?`, `!` and `-` as one-part `Op`s, and the types the language builds
//! as `&`, `&mut`, `*const`, `*mut`, `[]`, `()`, `fn`, `impl`, `dyn`, `+`,
//! `as`, `!` and lifetimes (`'a`).

use super::{Access, Accessor, Body, Forwarding, Op, Receiver, Shape, first_of, is_callee, walk};
use crate::ir::{Def, Kind, Node, Type};

/// Methods that only copy their receiver out.
const COPIES_OUT: [&str; 5] = ["clone", "cloned", "copied", "to_owned", "load"];

/// Methods that borrow their receiver to read.
const BORROWS: [&str; 8] = [
    "as_bytes", "as_deref", "as_path", "as_ref", "as_slice", "as_str", "borrow", "deref",
];

/// Methods that change what they are called on.
const MUTATING: [&str; 24] = [
    "append",
    "clear",
    "dedup",
    "drain",
    "extend",
    "extend_from_slice",
    "fill",
    "insert",
    "pop",
    "push",
    "remove",
    "resize",
    "retain",
    "reverse",
    "rotate_left",
    "rotate_right",
    "set",
    "sort",
    "sort_by",
    "sort_by_key",
    "splice",
    "split_off",
    "swap",
    "swap_remove",
];

/// Calls that overwrite what they are called on through a shared reference.
const OVERWRITES: [&str; 5] = ["replace", "set", "store", "swap", "take"];

/// Calls that only pass a value on.
const PASSES: [&str; 32] = [
    "Ok",
    "Some",
    "as_deref",
    "as_deref_mut",
    "as_mut",
    "as_mut_slice",
    "as_path",
    "as_ref",
    "as_slice",
    "as_str",
    "borrow",
    "borrow_mut",
    "clone",
    "cloned",
    "copied",
    "deref",
    "deref_mut",
    "expect",
    "get",
    "get_mut",
    "into_inner",
    "load",
    "lock",
    "read",
    "replace",
    "set",
    "store",
    "swap",
    "take",
    "to_owned",
    "unwrap",
    "write",
];

pub(super) fn holds_nothing(ty: &Type) -> bool {
    matches!(last(&ty.name), "PhantomData" | "PhantomPinned")
}

fn last(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn is_lifetime(ty: &Type) -> bool {
    ty.name.starts_with('\'')
}

pub(super) fn shape(ty: &Type) -> Option<Shape> {
    let mut args = ty.args.iter().filter(|arg| !is_lifetime(arg));
    match ty.name.as_str() {
        "&" | "&mut" => {
            let mut inner = shape(args.next()?)?;
            inner.shared_ref = ty.name == "&";
            inner.mut_ref = ty.name == "&mut";
            Some(inner)
        }
        "*const" | "*mut" | "impl" | "dyn" | "for" => shape(args.next()?),
        "+" => args.find_map(shape),
        "as" => shape(args.nth(1)?),
        "[]" => Some(Shape::named(Vec::new(), vec![shape(args.next()?)?])),
        "()" => Some(Shape::named(Vec::new(), args.filter_map(shape).collect())),
        "fn" => Some(Shape::named(
            vec!["fn".to_owned()],
            args.filter_map(shape).collect(),
        )),
        "!" => Some(Shape::named(Vec::new(), Vec::new())),
        name if name.starts_with('\'') => None,
        name => Some(Shape::named(
            name.split("::").map(str::to_owned).collect(),
            args.filter_map(shape).collect(),
        )),
    }
}

/// Whether `node` is a unary operator, `!` or `-`, and not a macro.
fn is_unary(node: &Node) -> bool {
    node.kind == Kind::Op && node.children.len() == 1 && !node.name().ends_with('!')
}

/// The parent of `node` when it is part of the place it names: the field it
/// is reached through, what it is indexed by, parentheses, `?`, `*`, `!` or
/// `-`.
fn place_step<'a>(node: &Node, above: &[&'a Node]) -> Option<&'a Node> {
    let parent = *above.last()?;
    let part = match parent.kind {
        Kind::Field | Kind::Index => first_of(parent, node),
        Kind::Other => matches!(parent.name(), "?" | "*" | "()"),
        Kind::Op => is_unary(parent),
        _ => false,
    };
    part.then_some(parent)
}

/// The outermost node of the place `node` names, and what holds that one:
/// `q.items[0].name` reaches its assignment through the index and the field.
fn place_end<'a, 'n>(node: &'a Node, above: &'n [&'a Node]) -> (&'a Node, &'n [&'a Node]) {
    let (mut node, mut above) = (node, above);
    while let Some(parent) = place_step(node, above) {
        node = parent;
        above = &above[..above.len() - 1];
    }
    (node, above)
}

/// How a place is used, before what a method called on it says: written,
/// borrowed, or indexed.
fn place_use(node: &Node, above: &[&Node]) -> Option<Access> {
    let (end, end_above) = place_end(node, above);
    if let Some(parent) = end_above.last() {
        if parent.kind == Kind::Assign && first_of(parent, end) {
            return Some(Access::Work);
        }
        if parent.kind == Kind::Ref {
            return Some(match parent.name() {
                "&mut" => Access::Work,
                _ => Access::SharedBorrow,
            });
        }
    }
    let (mut node, mut above) = (node, above);
    while let Some(parent) = place_step(node, above) {
        if parent.kind == Kind::Index {
            return Some(Access::Work);
        }
        node = parent;
        above = &above[..above.len() - 1];
    }
    None
}

/// The method `node` is the receiver of, and whether it is called with no
/// arguments: `queue.items.len()`.
fn method_call_of<'a>(node: &Node, above: &[&'a Node]) -> Option<(&'a str, bool)> {
    let [.., call, field] = above else {
        return None;
    };
    (field.kind == Kind::Field
        && call.kind == Kind::Call
        && first_of(call, field)
        && first_of(field, node))
    .then(|| (field.name(), call.children.len() == 1))
}

fn method_mode(method: &str, no_args: bool) -> Access {
    if COPIES_OUT.contains(&method) || (method == "get" && no_args) {
        Access::CopyOrRead
    } else if BORROWS.contains(&method) {
        Access::SharedBorrow
    } else if MUTATING.contains(&method) {
        Access::Work
    } else {
        Access::MethodCall
    }
}

pub(super) fn access(node: &Node, above: &[&Node]) -> Access {
    match node.kind {
        Kind::Field if is_callee(node, above) => {
            let call = above.last().expect("a callee is in its call");
            call_access(call, &above[..above.len() - 1])
        }
        Kind::Field => {
            if let Some(access) = place_use(node, above) {
                return access;
            }
            match method_call_of(node, above) {
                Some((method, no_args)) => method_mode(method, no_args),
                None => Access::CopyOrRead,
            }
        }
        Kind::Name | Kind::Local if is_callee(node, above) => Access::Work,
        _ => Access::CopyOrRead,
    }
}

/// What code does with the value a method call returns, for a getter that
/// lends: `*queue.limit()` and `queue.limit().0` read a copy, while
/// `let items = queue.items()` holds the borrow.
fn call_access(call: &Node, above: &[&Node]) -> Access {
    if let Some(access) = place_use(call, above) {
        return access;
    }
    let (mut tail, mut tail_above) = (call, above);
    let mut stepped = false;
    loop {
        if let Some((method, no_args)) = method_call_of(tail, tail_above) {
            return method_mode(method, no_args);
        }
        match tail_above.last() {
            Some(parent) if parent.kind == Kind::Field => {
                tail = parent;
                tail_above = &tail_above[..tail_above.len() - 1];
                stepped = true;
            }
            _ => break,
        }
    }
    let dereferenced = above
        .iter()
        .rev()
        .find(|parent| !(parent.kind == Kind::Other && parent.name() == "()"))
        .is_some_and(|parent| parent.kind == Kind::Other && parent.name() == "*");
    if stepped || dereferenced {
        Access::CopyOrRead
    } else {
        Access::SharedBorrow
    }
}

pub(super) fn receiver<'w>(_def: Option<&Def>, node: &'w Node) -> Receiver<'w> {
    match node.kind {
        Kind::Local if node.name() == "self" => Receiver::SelfValue,
        Kind::Local => Receiver::Local(node.name()),
        Kind::Name if node.name().contains("::") => Receiver::Path,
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
            Receiver::FieldChain {
                base: Box::new(receiver(_def, at)),
                fields,
            }
        }
        Kind::Call => Receiver::CallResult,
        Kind::Ref | Kind::Index => peeled(_def, node),
        Kind::Other if matches!(node.name(), "*" | "?" | ".await" | "()") => peeled(_def, node),
        Kind::Op if is_unary(node) => peeled(_def, node),
        _ => Receiver::Unknown,
    }
}

fn peeled<'w>(def: Option<&Def>, node: &'w Node) -> Receiver<'w> {
    node.children
        .first()
        .map_or(Receiver::Unknown, |inner| receiver(def, inner))
}

/// `node` with `&`, `&mut`, `*`, `!`, `-`, `?` and parentheses taken off.
fn unwrapped(mut node: &Node) -> &Node {
    loop {
        let wraps = match node.kind {
            Kind::Ref => true,
            Kind::Other => matches!(node.name(), "*" | "?" | "()"),
            Kind::Op => is_unary(node),
            _ => false,
        };
        match node.children.first() {
            Some(inner) if wraps => node = inner,
            _ => return node,
        }
    }
}

pub(super) fn body(def: &Def) -> Body<'_> {
    let Some(code) = &def.body else {
        return Body::default();
    };
    let self_param = def.params.first().filter(|param| param.receiver);
    let params: Vec<&str> = def
        .params
        .iter()
        .filter(|param| !param.receiver)
        .map(|param| param.name.as_str())
        .collect();
    let is_param = |name: &str| params.contains(&name);
    let mut computes = false;
    let mut lends_to_write = false;
    let mut accessor = Accessor::default();
    walk(code, &mut |node, above| match node.kind {
        Kind::Op | Kind::Branch | Kind::Loop => computes = true,
        Kind::Call => match node.children.first() {
            Some(callee) if callee.kind == Kind::Field => {
                let method = callee.name();
                if !(PASSES.contains(&method) || is_param(method)) {
                    computes = true;
                }
                if OVERWRITES.contains(&method) {
                    lends_to_write = true;
                    if let Some(Receiver::FieldChain { base, fields }) = callee
                        .children
                        .first()
                        .map(|value| receiver(Some(def), value))
                        && *base == Receiver::SelfValue
                        && let Some(first) = fields.first()
                    {
                        let op = op(&mut accessor, first);
                        op.write = true;
                        op.lent = true;
                    }
                }
            }
            Some(callee) if matches!(callee.kind, Kind::Name | Kind::Local) => {
                let name = last(callee.name());
                if is_param(name) {
                    lends_to_write = true;
                } else if !PASSES.contains(&name) {
                    computes = true;
                }
            }
            _ => computes = true,
        },
        Kind::Field if self_param.is_some() && !is_callee(node, above) => {
            let on_self = node
                .children
                .first()
                .is_some_and(|value| receiver_of_self(def, value));
            if on_self {
                let assigned = assigned(node, above);
                let mode = access(node, above);
                let op = op(&mut accessor, node);
                op.write |= assigned;
                match mode {
                    Access::CopyOrRead => {}
                    Access::SharedBorrow => op.shared_borrow = true,
                    Access::MethodCall | Access::Work => op.lent = true,
                }
            }
        }
        _ => {}
    });
    let by_value = self_param.is_some_and(|param| {
        param
            .ty
            .as_ref()
            .is_none_or(|ty| !matches!(ty.name.as_str(), "&" | "&mut"))
    });
    let shared = self_param.is_some_and(|param| param.ty.as_ref().is_some_and(|ty| ty.name == "&"));
    lends_to_write |= def.ty.as_ref().is_some_and(lends_to_write_type);
    let points = def.ty.as_ref().is_none_or(points_type);
    let any_write = accessor.ops.values().any(|op| op.write);
    accessor.by_value = by_value;
    accessor.lends_to_write = lends_to_write;
    accessor.returns_copies = shared && !points && !any_write && !lends_to_write;
    let accessor =
        (self_param.is_some() && !computes && !accessor.ops.is_empty()).then_some(accessor);
    Body {
        computes,
        forwarding: forwarding(def, code, &params, self_param.is_some()),
        accessor,
    }
}

fn receiver_of_self(def: &Def, value: &Node) -> bool {
    receiver(Some(def), value) == Receiver::SelfValue
}

/// Whether the place `node` names is what an assignment writes.
fn assigned(node: &Node, above: &[&Node]) -> bool {
    let (end, end_above) = place_end(node, above);
    end_above
        .last()
        .is_some_and(|parent| parent.kind == Kind::Assign && first_of(parent, end))
}

fn op<'a>(accessor: &'a mut Accessor, field: &Node) -> &'a mut Op {
    let op = accessor.ops.entry(field.name().to_owned()).or_default();
    if op.field.is_none() {
        op.field.clone_from(&field.symbol);
    }
    op
}

/// Whether a return type points into what it was taken from: a borrow, a
/// lifetime, a raw pointer, an `impl`, a `Ref`, a `RefMut` or a guard.
fn points_type(ty: &Type) -> bool {
    ty.walk().into_iter().any(|ty| {
        matches!(ty.name.as_str(), "&" | "&mut" | "*const" | "*mut" | "impl")
            || is_lifetime(ty)
            || matches!(last(&ty.name), "Ref" | "RefMut")
            || last(&ty.name).ends_with("Guard")
    })
}

/// Whether a return type lends what its caller can write: `&mut`, a raw
/// pointer, an `impl`, a `*Mut`, or a guard other than a read guard.
fn lends_to_write_type(ty: &Type) -> bool {
    ty.walk().into_iter().any(|ty| {
        let name = last(&ty.name);
        matches!(ty.name.as_str(), "&mut" | "*const" | "*mut" | "impl")
            || name.ends_with("Mut")
            || (name.ends_with("Guard") && !name.ends_with("ReadGuard"))
    })
}

/// A body that is one call, passing only its own parameters on.
fn forwarding<'w>(
    def: &Def,
    code: &'w Node,
    params: &[&str],
    takes_self: bool,
) -> Option<Forwarding<'w>> {
    let [call] = code.children.as_slice() else {
        return None;
    };
    if code.kind != Kind::Block || call.kind != Kind::Call {
        return None;
    }
    let (callee, arguments) = call.children.split_first()?;
    for argument in arguments {
        let argument = unwrapped(argument);
        let passed = argument.kind == Kind::Local
            && (params.contains(&argument.name()) || (takes_self && argument.name() == "self"));
        if !passed {
            return None;
        }
    }
    match callee.kind {
        Kind::Field => {
            let value = unwrapped(callee.children.first()?);
            let fields = match value.kind {
                Kind::Local if value.name() == "self" => Vec::new(),
                Kind::Local if params.contains(&value.name()) => Vec::new(),
                Kind::Field => {
                    let Receiver::FieldChain { base, fields } = receiver(Some(def), value) else {
                        return None;
                    };
                    let direct = fields.iter().all(|field| {
                        field.children.first().is_some_and(|inner| {
                            inner.kind == Kind::Field
                                || (inner.kind == Kind::Local && inner.name() == "self")
                        })
                    });
                    if *base != Receiver::SelfValue || !direct {
                        return None;
                    }
                    fields
                }
                _ => return None,
            };
            Some(Forwarding { callee, fields })
        }
        // A path through `Self` names no item to a reader of the module.
        Kind::Name if callee.name() == "Self" || callee.name().starts_with("Self::") => None,
        Kind::Name => Some(Forwarding {
            callee,
            fields: Vec::new(),
        }),
        _ => None,
    }
}
