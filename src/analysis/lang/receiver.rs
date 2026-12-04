//! What a member is reached through.

use crate::ir::{Def, Kind, Node};

/// The value a member is reached through.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::analysis) enum Receiver<'w> {
    SelfValue,
    Local(&'w str),
    Path,
    /// Fields in order from the base out.
    FieldChain {
        base: Box<Receiver<'w>>,
        fields: Vec<&'w Node>,
    },
    CallResult,
    Unknown,
}

pub(super) fn receiver_name(def: &Def) -> Option<&str> {
    def.params
        .first()
        .filter(|param| param.receiver)
        .map(|param| param.name.as_str())
}

/// The fields of a chain from its base out, and the base itself.
pub(super) fn chain(mut node: &Node) -> Option<(&Node, Vec<&Node>)> {
    let mut fields = Vec::new();
    while node.kind == Kind::Field {
        fields.push(node);
        node = node.children.first()?;
    }
    fields.reverse();
    Some((node, fields))
}

/// What a node is, taking off operations that give access through it.
pub(in crate::analysis) fn receiver<'w>(def: Option<&Def>, node: &'w Node) -> Receiver<'w> {
    match node.kind {
        Kind::Local if def.and_then(receiver_name) == Some(node.name()) => Receiver::SelfValue,
        Kind::Local => Receiver::Local(node.name()),
        Kind::Name if is_path(node) => Receiver::Path,
        Kind::Name => Receiver::Local(node.name()),
        Kind::Call => Receiver::CallResult,
        Kind::Field => {
            let Some((base, fields)) = chain(node) else {
                return Receiver::Unknown;
            };
            let base = receiver(def, base);
            match base {
                Receiver::Unknown => Receiver::Unknown,
                base => Receiver::FieldChain {
                    base: Box::new(base),
                    fields,
                },
            }
        }
        Kind::Address | Kind::Ref | Kind::Deref | Kind::Propagate | Kind::Await | Kind::View => {
            node.children
                .first()
                .map_or(Receiver::Unknown, |value| receiver(def, value))
        }
        _ => Receiver::Unknown,
    }
}

/// A qualified or resolved name can name a type or namespace. A bare
/// capitalized name is also treated as a possible type.
pub(super) fn is_path(node: &Node) -> bool {
    node.symbol.is_some()
        || node.name().contains("::")
        || node.name().chars().next().is_some_and(char::is_uppercase)
}
