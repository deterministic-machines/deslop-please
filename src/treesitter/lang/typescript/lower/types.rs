//! Types, as written. A name or a dotted path is a type of that name, and
//! asks what it names; `X<A, B>` is `X` applied to `A` and `B`. What
//! TypeScript builds types with is a type named by its syntax, applied to
//! its parts: `|` and `&` to their members, `[]` to an array's element (or,
//! for `T[K]`, to `T` and `K`), `()` to a tuple's elements, `readonly`, `?`,
//! `...` and `keyof` to what they apply to, `typeof` to what it queries,
//! named by its text and applied to the type arguments it is given, `fn`
//! and `new` to the
//! parameters as one `()` and what is returned, `{}` to the types of an
//! object type's members, `?:` to a conditional type's four parts, `infer` to
//! what it binds, `is` to a predicate's type. A predefined type, a literal
//! and `this` are named by their text and ask nothing. Anything else is
//! named by its text and applied to the types written in it.

use tree_sitter::Node;

use crate::ir::{self, Form, Sharing};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

/// Kinds that hold a type and say nothing else of it.
const ANNOTATIONS: [&str; 6] = [
    "type_annotation",
    "type_predicate_annotation",
    "asserts_annotation",
    "opting_type_annotation",
    "omitting_type_annotation",
    "adding_type_annotation",
];

/// What a type written as `kind` is named, when it is named by its syntax
/// and applied to its parts in order.
fn built(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "union_type" => "|",
        "intersection_type" => "&",
        "readonly_type" => "readonly",
        "rest_type" => "...",
        "index_type_query" => "keyof",
        "conditional_type" => "?:",
        "infer_type" => "infer",
        "type_predicate" => "is",
        "asserts" => "asserts",
        _ => return None,
    })
}

impl Lowerer<'_, '_> {
    /// The type `node` writes, an annotation's or a type's own.
    pub(super) fn ty(&self, node: Node<'_>) -> ir::Type {
        let line = self.line(node);
        let kind = node.kind();
        if ANNOTATIONS.contains(&kind) {
            return match children(node).first() {
                Some(&inner) => self.ty(inner),
                None => ir::Type::new(self.text(node), line),
            };
        }
        match kind {
            "type_identifier" | "nested_type_identifier" => {
                let mut ty = ir::Type::new(dotted(self.text(node)), line);
                ty.symbol = ask();
                ty
            }
            "generic_type" => {
                let mut ty = match node.child_by_field_name("name") {
                    Some(name) => self.ty(name),
                    None => ir::Type::new(self.text(node), line),
                };
                if let Some(arguments) = node.child_by_field_name("type_arguments") {
                    ty.args = self.types(arguments);
                }
                ty
            }
            "parenthesized_type" => match children(node).first() {
                Some(&inner) => self.ty(inner),
                None => ir::Type::new("()", line),
            },
            "array_type" => applied("[]", line, self.types(node))
                .formed(Form::Array)
                .shared(Sharing::Object),
            "union_type" | "intersection_type" => {
                let name = built(kind).unwrap_or_default();
                let mut members = Vec::new();
                for member in self.types(node) {
                    if member.name == name && member.symbol.is_none() {
                        members.extend(member.args);
                    } else {
                        members.push(member);
                    }
                }
                let form = if kind == "union_type" {
                    Form::Union
                } else {
                    Form::Intersection
                };
                applied(name, line, members).formed(form)
            }
            "type_query" => {
                let args = children(node)
                    .into_iter()
                    .map(|query| {
                        let named = match query.kind() {
                            "instantiation_expression" => {
                                query.child_by_field_name("function").unwrap_or(query)
                            }
                            _ => query,
                        };
                        applied(self.text(named), self.line(query), self.inner_types(query))
                    })
                    .collect();
                let mut ty = applied("typeof", line, args);
                ty.query = children(node)
                    .first()
                    .and_then(|query| self.type_query(*query))
                    .map(Box::new);
                ty
            }
            "function_type" | "constructor_type" => {
                let name = if kind == "function_type" { "fn" } else { "new" };
                let mut args = vec![self.parameter_types(node)];
                if let Some(returned) = node.child_by_field_name("return_type") {
                    args.push(self.ty(returned));
                }
                if let Some(generics) = node.child_by_field_name("type_parameters") {
                    args.extend(self.generic_bounds(generics));
                }
                applied(name, line, args)
            }
            "method_signature" | "call_signature" | "construct_signature" => {
                let mut args = vec![self.parameter_types(node)];
                if let Some(returned) = node.child_by_field_name("return_type") {
                    args.push(self.ty(returned));
                }
                if let Some(generics) = node.child_by_field_name("type_parameters") {
                    args.extend(self.generic_bounds(generics));
                }
                applied("fn", line, args)
            }
            "property_signature" => match node.child_by_field_name("type") {
                Some(ty) => self.ty(ty),
                None => ir::Type::new(self.text(node), line),
            },
            "predefined_type" | "literal_type" | "this_type" | "this" | "identifier" => {
                ir::Type::new(self.text(node), line)
            }
            "tuple_type" => applied("()", line, self.types(node))
                .formed(Form::Tuple)
                .shared(Sharing::Object),
            "optional_type" => applied("?", line, self.types(node)).formed(Form::Optional),
            "lookup_type" => applied("[]", line, self.types(node)).formed(Form::Projection),
            "object_type" => applied("{}", line, self.types(node)).shared(Sharing::Object),
            _ => match built(kind) {
                Some(name) => applied(name, line, self.types(node)),
                None => applied(self.text(node), line, self.inner_types(node)),
            },
        }
    }

    /// The entity a type query reads, including each member in its path.
    fn type_query(&self, node: Node<'_>) -> Option<ir::Node> {
        let line = self.line(node);
        match node.kind() {
            "identifier" => Some(ir::Node::named(ir::Kind::Name, line, self.text(node))),
            "this" => Some(ir::Node::named(ir::Kind::Local, line, self.text(node))),
            "member_expression" => {
                let parts = children(node);
                let [object, property] = parts.as_slice() else {
                    return None;
                };
                let object = self.type_query(*object)?;
                Some(
                    ir::Node::named(ir::Kind::Field, line, self.text(*property)).with(vec![object]),
                )
            }
            "instantiation_expression" => self.type_query(node.child_by_field_name("function")?),
            _ => None,
        }
    }

    /// The types written as the named children of `node`.
    pub(super) fn types(&self, node: Node<'_>) -> Vec<ir::Type> {
        children(node)
            .into_iter()
            .filter(|child| is_type(child.kind()))
            .map(|child| self.ty(child))
            .collect()
    }

    /// Every type written in `node`, the outermost of each.
    pub(super) fn inner_types(&self, node: Node<'_>) -> Vec<ir::Type> {
        let mut found = Vec::new();
        for child in children(node) {
            if is_type(child.kind()) {
                found.push(self.ty(child));
            } else {
                found.extend(self.inner_types(child));
            }
        }
        found
    }

    /// A signature's parameters, as one `()` of their types.
    fn parameter_types(&self, node: Node<'_>) -> ir::Type {
        let line = self.line(node);
        let args = node
            .child_by_field_name("parameters")
            .map(|parameters| {
                children(parameters)
                    .into_iter()
                    .filter_map(|parameter| parameter.child_by_field_name("type"))
                    .map(|ty| self.ty(ty))
                    .collect()
            })
            .unwrap_or_default();
        applied("()", line, args)
    }

    /// The types a list of generic parameters names: each one's constraint
    /// and default.
    pub(super) fn generic_bounds(&self, node: Node<'_>) -> Vec<ir::Type> {
        let mut bounds = Vec::new();
        for parameter in children(node) {
            for field in ["constraint", "value"] {
                if let Some(part) = parameter.child_by_field_name(field) {
                    bounds.extend(self.inner_types(part));
                }
            }
        }
        bounds
    }

    /// The type arguments of a call, as one type named `<>`.
    pub(super) fn type_arguments(&self, node: Node<'_>) -> Option<ir::Type> {
        let arguments = node.child_by_field_name("type_arguments")?;
        Some(applied("<>", self.line(arguments), self.types(arguments)))
    }
}

/// Whether a node of `kind` is a type.
pub(super) fn is_type(kind: &str) -> bool {
    ANNOTATIONS.contains(&kind)
        || built(kind).is_some()
        || matches!(
            kind,
            "type_identifier"
                | "nested_type_identifier"
                | "generic_type"
                | "parenthesized_type"
                | "array_type"
                | "type_query"
                | "function_type"
                | "constructor_type"
                | "predefined_type"
                | "literal_type"
                | "this_type"
                | "template_literal_type"
                | "existential_type"
                | "flow_maybe_type"
                | "property_signature"
                | "method_signature"
                | "call_signature"
                | "construct_signature"
                | "index_signature"
                | "mapped_type_clause"
        )
}

/// A path written with whatever spacing, as `a.B`.
fn dotted(text: &str) -> String {
    text.split('.')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

pub(super) fn applied(name: &str, line: u32, args: Vec<ir::Type>) -> ir::Type {
    ir::Type {
        args,
        ..ir::Type::new(name, line)
    }
}

/// `ty` with nothing in it asking what it names: a type whose names the
/// code already asks about where it is written.
pub(super) fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}
