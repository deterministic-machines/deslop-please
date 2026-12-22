//! C# types, as written, asking what they name. Whether a named type's values
//! are objects is its declaration's to say: it is taken for a class until
//! binding finds a struct.

use tree_sitter::Node;

use super::{Lowerer, asking, children, line};
use crate::ir::{self, Form, Kind, Sharing};
use crate::treesitter::lowered::ask;

impl Lowerer<'_> {
    /// The type a declaration writes, or none for `var`.
    pub(super) fn declared(&mut self, node: Node<'_>) -> Option<ir::Type> {
        (node.kind() != "implicit_type").then(|| self.ty(node))
    }

    /// A name as code writes it, `Outer.Inner`, and the types it is applied
    /// to. `global::` only says where the name starts.
    pub(super) fn path(&mut self, node: Node<'_>) -> (String, Vec<ir::Type>) {
        match node.kind() {
            "generic_name" => {
                let mut name = String::new();
                let mut args = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "type_argument_list" => {
                            args.extend(children(part).into_iter().map(|arg| self.ty(arg)));
                        }
                        _ => name.push_str(self.name(part)),
                    }
                }
                (name, args)
            }
            "qualified_name" => {
                let (mut name, _) = node
                    .child_by_field_name("qualifier")
                    .map(|qualifier| self.path(qualifier))
                    .unwrap_or_default();
                let (last, args) = node
                    .child_by_field_name("name")
                    .map(|last| self.path(last))
                    .unwrap_or_default();
                name.push('.');
                name.push_str(&last);
                (name, args)
            }
            "alias_qualified_name" => node
                .child_by_field_name("name")
                .map(|name| self.path(name))
                .unwrap_or_default(),
            _ => (self.name(node).to_owned(), Vec::new()),
        }
    }

    /// A type.
    pub(super) fn ty(&mut self, node: Node<'_>) -> ir::Type {
        let at = line(node);
        let inner = |lowerer: &mut Self| {
            node.child_by_field_name("type")
                .map_or_else(|| ir::Type::new("", at), |inner| lowerer.ty(inner))
        };
        match node.kind() {
            "predefined_type" => {
                let name = self.text(node);
                let ty = ir::Type::new(name, at);
                if matches!(name, "string" | "object") {
                    ty.shared(Sharing::Object)
                } else {
                    ty
                }
            }
            "identifier" if self.generics.contains(&self.name(node)) => {
                ir::Type::new(self.name(node), at)
            }
            "identifier" | "generic_name" | "qualified_name" | "alias_qualified_name" => {
                let (name, args) = self.path(node);
                let mut ty = ir::Type::new(name, at);
                ty.args = args;
                ty.symbol = ask();
                ty.shared(Sharing::Object)
            }
            "nullable_type" => {
                let held = inner(self);
                let mut ty = ir::Type::new("?", at).formed(Form::Optional);
                ty.sharing = held.sharing;
                ty.args = vec![held];
                ty
            }
            "array_type" => {
                let mut ty = ir::Type::new("[]", at)
                    .formed(Form::Array)
                    .shared(Sharing::Object);
                ty.args = vec![inner(self)];
                ty
            }
            "pointer_type" => {
                let mut ty = ir::Type::new("*", at)
                    .formed(Form::Pointer)
                    .shared(Sharing::Handle);
                ty.args = vec![inner(self)];
                ty
            }
            "ref_type" | "scoped_type" => inner(self),
            "tuple_type" => {
                let mut ty = ir::Type::new("()", at).formed(Form::Tuple);
                ty.args = children(node)
                    .into_iter()
                    .filter_map(|element| element.child_by_field_name("type"))
                    .map(|element| self.ty(element))
                    .collect();
                ty
            }
            "function_pointer_type" => {
                let mut ty = ir::Type::new("fn", at);
                ty.args = children(node)
                    .into_iter()
                    .filter_map(|part| match part.kind() {
                        "function_pointer_parameter" => part.child_by_field_name("type"),
                        "calling_convention" => None,
                        _ => Some(part),
                    })
                    .map(|part| self.ty(part))
                    .collect();
                ty
            }
            _ => ir::Type::new(self.text(node), at),
        }
    }

    /// A type written where a value is, as what `new` makes: a name asking for
    /// it, with the types it is applied to.
    pub(super) fn type_name(&mut self, node: Node<'_>) -> ir::Node {
        let ty = self.ty(node);
        made(&ty, line(node))
    }
}

/// The type `ty` as the name of what `new` makes.
pub(super) fn made(ty: &ir::Type, at: u32) -> ir::Node {
    if ty.symbol.is_none() {
        // A type parameter, an array or a tuple: nothing to look up.
        let mut name = ir::Node::named(Kind::Name, at, ty.name.as_str());
        name.ty = arguments(ty.args.clone(), at);
        return name;
    }
    let mut name = asking(Kind::Name, at, &ty.name, Vec::new());
    name.ty = arguments(ty.args.clone(), at);
    name
}

/// The types written between `<` and `>` after a name.
pub(super) fn arguments(args: Vec<ir::Type>, at: u32) -> Option<ir::Type> {
    (!args.is_empty()).then(|| {
        let mut ty = ir::Type::new("<>", at);
        ty.args = args;
        ty
    })
}
