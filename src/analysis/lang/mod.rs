//! Shared questions about IR. The language supplies names with known
//! behavior, and the IR supplies the facts about the code that uses them.

mod body;
mod cpp;
mod gdscript;
mod go;
mod jvm;
mod python;
mod receiver;
mod rust;
mod swift;
mod types;
mod typescript;

#[cfg(test)]
mod tests;

use super::Language;
use crate::ir::{Kind, Node, Type};

pub(super) use super::access::{Access, is_callee};

pub(super) fn access(language: Option<Language>, node: &Node, above: &[&Node]) -> Access {
    super::access::access(language, methods(language), node, above)
}

pub(super) fn result_access(
    language: Option<Language>,
    node: &Node,
    above: &[&Node],
) -> Option<Access> {
    super::access::result_access(node, above, methods(language))
}

pub(super) fn methods(language: Option<Language>) -> &'static super::access::Methods {
    match language {
        Some(Language::Rust) => &rust::METHODS,
        Some(Language::Go) => &go::METHODS,
        Some(Language::Python) => &python::METHODS,
        Some(Language::TypeScript) => &typescript::METHODS,
        Some(Language::Swift) => &swift::METHODS,
        Some(Language::Java | Language::Kotlin) => &jvm::METHODS,
        Some(Language::GDScript) => &gdscript::METHODS,
        Some(Language::Cpp) | None => &super::access::Methods::EMPTY,
    }
}

/// The names of the language's types that change how a signature reads.
pub(super) fn types(language: Option<Language>) -> &'static Types {
    match language {
        Some(Language::Rust) => &rust::TYPES,
        Some(Language::Go) => &go::TYPES,
        Some(Language::Python) => &python::TYPES,
        Some(Language::TypeScript) => &typescript::TYPES,
        Some(Language::Swift) => &swift::TYPES,
        Some(Language::Java | Language::Kotlin) => &jvm::TYPES,
        Some(Language::Cpp) => &cpp::TYPES,
        Some(Language::GDScript) => &gdscript::TYPES,
        None => &Types::EMPTY,
    }
}

pub(super) use body::{Body, body};
pub(super) use receiver::{Receiver, receiver};
pub(super) use types::{
    OPTIONAL, Shape, Types, is_plain_data, is_reference_field, is_scalar, shape,
};

/// Whether a name is used on its own.
pub(super) fn is_use(node: &Node) -> bool {
    node.qualifier.is_none()
}

/// Whether a member that names nothing of the workspace may still be one
/// of its fields. A call through an imported namespace can only name an
/// export.
pub(super) fn counts_unplaced(node: &Node, above: &[&Node]) -> bool {
    let namespace_call = is_callee(node, above)
        && node
            .children
            .first()
            .is_some_and(|base| base.qualifier == Some(crate::ir::Qualifier::Namespace));
    !namespace_call && receiver::chain(node).is_some()
}

/// The members a type query reads through a value.
pub(super) fn queried_members(ty: &Type) -> impl Iterator<Item = &str> {
    ty.query
        .as_deref()
        .and_then(receiver::chain)
        .into_iter()
        .flat_map(|(base, fields)| {
            let skip = usize::from(base.kind == Kind::Local || receiver::is_path(base));
            fields.into_iter().skip(skip).map(Node::name)
        })
}

/// Whether a field of type `ty` holds nothing: a marker plays no part.
pub(super) fn holds_nothing(language: Option<Language>, ty: &Type) -> bool {
    types(language).markers.contains(&last(&ty.name))
}

/// The last name of a path.
pub(super) fn last(path: &str) -> &str {
    let after_dot = path.rsplit('.').next().unwrap_or(path);
    after_dot.rsplit("::").next().unwrap_or(after_dot)
}

/// Every node in `node`, each with what holds it, its parent last, in the
/// order they are written.
pub(super) fn walk<'w>(node: &'w Node, visit: &mut impl FnMut(&'w Node, &[&'w Node])) {
    fn go<'w>(
        node: &'w Node,
        above: &mut Vec<&'w Node>,
        visit: &mut impl FnMut(&'w Node, &[&'w Node]),
    ) {
        visit(node, above);
        above.push(node);
        for child in &node.children {
            go(child, above, visit);
        }
        above.pop();
    }
    go(node, &mut Vec::new(), visit);
}
