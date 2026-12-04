//! How code uses a place and what a method call does with its receiver.

use super::Language;
use crate::ir::{Kind, Node};

/// What code does with the value a node names, by what holds the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::analysis) enum Access {
    CopyOrRead,
    SharedBorrow,
    MethodCall,
    Work,
}

#[derive(Default)]
pub(super) struct Methods {
    pub copies: &'static [&'static str],
    pub copies_without_arguments: &'static [&'static str],
    pub borrows: &'static [&'static str],
    pub mutates: &'static [&'static str],
    pub writes_first_argument: &'static [&'static str],
    pub passes: &'static [&'static str],
    pub overwrites: &'static [&'static str],
}

impl Methods {
    pub const EMPTY: Self = Self {
        copies: &[],
        copies_without_arguments: &[],
        borrows: &[],
        mutates: &[],
        writes_first_argument: &[],
        passes: &[],
        overwrites: &[],
    };

    fn call(&self, name: &str, arguments: usize) -> Access {
        if self.copies.contains(&name)
            || (arguments == 0 && self.copies_without_arguments.contains(&name))
        {
            Access::CopyOrRead
        } else if self.borrows.contains(&name) {
            Access::SharedBorrow
        } else if self.mutates.contains(&name) {
            Access::Work
        } else {
            Access::MethodCall
        }
    }
}

/// Whether the place is the value a projection acts on.
fn projects(parent: &Node, node: &Node) -> bool {
    match parent.kind {
        Kind::Group => true,
        Kind::Field
        | Kind::Index
        | Kind::Lookup
        | Kind::Slice
        | Kind::Deref
        | Kind::Propagate
        | Kind::View
        | Kind::Spread => first_of(parent, node),
        _ => false,
    }
}

/// The place and each of its enclosing projections, with what holds each.
fn places<'w, 'a>(
    node: &'w Node,
    above: &'a [&'w Node],
    through_wrappers: bool,
) -> impl Iterator<Item = (&'w Node, &'a [&'w Node])> {
    std::iter::successors(Some((node, above)), move |&(node, above)| {
        let (&parent, rest) = above.split_last()?;
        let wraps = through_wrappers
            && matches!(parent.kind, Kind::Ref | Kind::Address | Kind::Await)
            && first_of(parent, node);
        (projects(parent, node) || wraps).then_some((parent, rest))
    })
}

/// The assignment whose target contains this place, if there is one.
pub(super) fn assignment<'w>(node: &'w Node, above: &[&'w Node]) -> Option<&'w Node> {
    let (place, above) = places(node, above, false).last()?;
    above.last().copied().filter(|parent| {
        matches!(parent.kind, Kind::Assign | Kind::Declare | Kind::Remove)
            && first_of(parent, place)
    })
}

/// Whether the code uses a part of the place and not the whole of it: a
/// member of what it holds, or an element.
pub(super) fn reaches_inside(node: &Node, above: &[&Node]) -> bool {
    places(node, above, true)
        .skip(1)
        .any(|(place, above)| match place.kind {
            Kind::Index | Kind::Lookup | Kind::Slice => true,
            Kind::Field => !is_callee(place, above),
            _ => false,
        })
}

fn place_access(node: &Node, above: &[&Node], methods: &Methods) -> Option<Access> {
    if assignment(node, above).is_some() {
        return Some(Access::Work);
    }
    let mut indexed = false;
    for (place, above) in places(node, above, false) {
        indexed |= matches!(place.kind, Kind::Index | Kind::Lookup | Kind::Slice);
        let Some((&parent, outer)) = above.split_last() else {
            break;
        };
        if parent.kind == Kind::Ref {
            return Some(if parent.name() == "&mut" {
                Access::Work
            } else {
                Access::SharedBorrow
            });
        }
        if parent.kind == Kind::Address {
            return Some(Access::Work);
        }
        if parent.kind == Kind::Field && is_callee(parent, outer) && !indexed {
            let call = outer.last()?;
            return Some(methods.call(parent.name(), call.children.len() - 1));
        }
        if parent.kind == Kind::Call
            && parent
                .children
                .get(1)
                .is_some_and(|arg| std::ptr::eq(arg, place))
            && parent.children.first().is_some_and(|callee| {
                matches!(callee.kind, Kind::Name | Kind::Local)
                    && methods.writes_first_argument.contains(&callee.name())
            })
        {
            return Some(Access::Work);
        }
    }
    indexed.then_some(Access::Work)
}

/// A call can hand out a borrow. What its caller does with that result can
/// copy it out, keep the borrow, or write through it.
pub(super) fn result_access(node: &Node, above: &[&Node], methods: &Methods) -> Option<Access> {
    if !is_callee(node, above) {
        return None;
    }
    let (&call, above) = above.split_last()?;
    Some(place_access(call, above, methods).unwrap_or_else(|| {
        if above.last().is_some_and(|parent| {
            matches!(parent.kind, Kind::Field | Kind::Deref) && first_of(parent, call)
        }) {
            Access::CopyOrRead
        } else {
            Access::SharedBorrow
        }
    }))
}

/// What code at `node`, under `above` with its parent last, does with what it names.
pub(super) fn access(
    language: Option<Language>,
    methods: &Methods,
    node: &Node,
    above: &[&Node],
) -> Access {
    match node.kind {
        Kind::Field if is_callee(node, above) => {
            let call = above.last().expect("a callee is in its call");
            methods.call(node.name(), call.children.len() - 1)
        }
        Kind::Field => place_access(node, above, methods).unwrap_or_else(|| {
            // A JavaScript member can invoke a getter on its base.
            if language == Some(Language::TypeScript)
                && above
                    .last()
                    .is_some_and(|parent| parent.kind == Kind::Field)
            {
                Access::MethodCall
            } else {
                Access::CopyOrRead
            }
        }),
        Kind::Name | Kind::Local if is_callee(node, above) => Access::Work,
        _ => Access::CopyOrRead,
    }
}

/// Whether `node` is the first child of `parent`.
pub(super) fn first_of(parent: &Node, node: &Node) -> bool {
    parent
        .children
        .first()
        .is_some_and(|first| std::ptr::eq(first, node))
}

/// Whether `node`, under `above`, is what a call calls.
pub(super) fn is_callee(node: &Node, above: &[&Node]) -> bool {
    above
        .last()
        .is_some_and(|parent| parent.kind == Kind::Call && first_of(parent, node))
}
