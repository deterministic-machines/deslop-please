//! Which locals only stand for a part of another value, as `start` does
//! after `let start = page.start`: what reads one says what that part does,
//! while nothing changes the part.

use std::collections::HashSet;

use crate::analysis::items::Index;
use crate::analysis::lang::{last, walk};
use crate::analysis::names;
use crate::ir::{Def, Form, Kind, Node, Param, Passing};

/// A local, and the members from it on: `self.queue.head`.
struct Path<'w> {
    root: &'w str,
    members: Vec<&'w str>,
}

impl<'w> Path<'w> {
    /// What `node` is, or is read from.
    fn of(node: &'w Node) -> Option<Self> {
        match (node.kind, &node.children[..]) {
            (Kind::Local, _) => Some(Path {
                root: node.name(),
                members: Vec::new(),
            }),
            (Kind::Field, [of]) => {
                let mut path = Path::of(of)?;
                path.members.push(node.name());
                Some(path)
            }
            (Kind::Call, [callee]) if callee.kind == Kind::Field => {
                Path::of(callee.children.first()?)
            }
            (
                Kind::Deref | Kind::Group | Kind::Index | Kind::Propagate | Kind::Ref | Kind::View,
                [of, ..],
            ) => Path::of(of),
            _ => None,
        }
    }

    fn holds(&self, other: &Self) -> bool {
        self.root == other.root && other.members.starts_with(&self.members)
    }
}

/// The methods that may change what they are called on.
pub(super) struct Writers<'a, 'w> {
    index: &'a Index<'w>,
    /// What the workspace calls its own.
    ours: HashSet<&'w str>,
}

impl<'a, 'w> Writers<'a, 'w> {
    pub fn new(index: &'a Index<'w>) -> Self {
        let takes_to_write = |def: &&&'w Def| {
            let first = def.params.first();
            first.is_some_and(|param| param.receiver && is_lent_to_write(param))
        };
        Writers {
            index,
            ours: index
                .defs
                .iter()
                .filter(takes_to_write)
                .map(|def| last(&def.name))
                .collect(),
        }
    }

    /// Whether `method` may change what it is called on.
    pub fn writes(&self, method: &Node) -> bool {
        match self.index.item(method.symbol.as_deref()) {
            Some(item) => {
                let receiver = self.index.def(item).params.first();
                receiver.is_some_and(is_lent_to_write)
            }
            None => self.ours.contains(method.name()) || names::writes(method.name()),
        }
    }

    /// The places that `node` itself may change.
    fn changed(&self, node: &'w Node) -> Vec<&'w Node> {
        match (node.kind, &node.children[..]) {
            (Kind::Assign, [place, ..]) => vec![place],
            (Kind::Ref, [of]) if node.name() == "&mut" => vec![of],
            (Kind::Call, [callee, arguments @ ..]) => {
                let is_method = callee.kind == Kind::Field;
                let on = callee.children.first();
                let on = on.filter(|_| is_method && self.writes(callee));
                let item = self.index.item(callee.symbol.as_deref());
                let params = item.map_or(&[][..], |item| &self.index.def(item).params);
                let given = arguments
                    .iter()
                    .zip(params.iter().skip(usize::from(is_method)));
                let lent = given.filter(|(_, param)| is_lent_to_write(param));
                on.into_iter().chain(lent.map(|(place, _)| place)).collect()
            }
            _ => Vec::new(),
        }
    }
}

fn is_lent_to_write(param: &Param) -> bool {
    let form = param.ty.as_ref().and_then(|ty| ty.form);
    param.passing == Some(Passing::MutableBorrow) || form == Some(Form::MutableReference)
}

/// What each part of a block may change.
pub(super) struct Changes<'w>(Vec<(usize, Path<'w>)>);

impl<'w> Changes<'w> {
    pub fn of(writers: &Writers<'_, 'w>, block: &'w Node) -> Self {
        let mut changes = Vec::new();
        if block
            .children
            .iter()
            .any(|part| bound_to_a_part(part).is_some())
        {
            for (at, part) in block.children.iter().enumerate() {
                walk(part, &mut |node, _| {
                    let places = writers.changed(node).into_iter();
                    changes.extend(places.filter_map(|place| Some((at, Path::of(place)?))));
                });
            }
        }
        Changes(changes)
    }

    /// The value that the local of `part`, where `at` is in the block, stands
    /// for in the parts after it, if reading that changes nothing either.
    pub fn stood_for(&self, at: usize, part: &'w Node) -> Option<&'w Node> {
        let value = bound_to_a_part(part)?;
        let changes = |of: &Path<'w>| {
            let mut later = self.0.iter().filter(|(by, _)| *by >= at);
            later.any(|(_, place)| place.holds(of) || of.holds(place))
        };
        let stays = Path::of(value).is_none_or(|of| !changes(&of));
        stays.then_some(value)
    }
}

/// The value that `node` binds a local to, when that is a part of another.
fn bound_to_a_part(node: &Node) -> Option<&Node> {
    fn is_part(node: &Node) -> bool {
        match (node.kind, &node.children[..]) {
            (Kind::Local | Kind::Name, _) => true,
            (
                Kind::Deref | Kind::Field | Kind::Group | Kind::Propagate | Kind::Ref | Kind::View,
                [of],
            ) => is_part(of),
            (Kind::Call, [callee]) => callee.kind == Kind::Field && is_part(callee),
            _ => false,
        }
    }
    match &node.children[..] {
        [value] if node.kind == Kind::Let && !node.mutable && is_part(value) => Some(value),
        _ => None,
    }
}
