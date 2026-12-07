//! Types and paths. A type in a signature or on a `let` is an [`ir::Type`];
//! one written in code, as a cast's or a turbofish's, is a `name` node with
//! the types it is applied to as its children. A path is the name it is
//! written as, with the types written inside it (`Vec::<Task>::new`,
//! `<Queue as Iterator>::next`) as its children.
//!
//! What Rust builds types with is written with a name and no symbol: `&`,
//! `&mut`, `*const`, `*mut`, `[]`, `()`, `fn`, `impl`, `dyn`, `+` for a sum
//! of bounds, `as` for a qualified type, `!`, and `for` for a bound over
//! lifetimes. A lifetime is an argument named as written: `'a`.

use tree_sitter::Node;

use crate::ir::{self, Form};
use crate::treesitter::lowered::ask;

use super::Lowerer;

/// The syntax of a type.
fn is_type(kind: &str) -> bool {
    matches!(
        kind,
        "type_identifier"
            | "primitive_type"
            | "scoped_type_identifier"
            | "generic_type"
            | "reference_type"
            | "pointer_type"
            | "array_type"
            | "tuple_type"
            | "unit_type"
            | "never_type"
            | "function_type"
            | "abstract_type"
            | "dynamic_type"
            | "bounded_type"
            | "qualified_type"
            | "bracketed_type"
            | "higher_ranked_trait_bound"
    )
}

/// The first named child of `node` that is not a comment.
fn first<'t>(node: Node<'t>) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| !child.kind().contains("comment"))
}

/// The token for the last segment of a path.
pub(super) fn path_token(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "identifier" | "type_identifier" | "primitive_type" | "self" | "super" | "crate" => {
            Some(node)
        }
        "scoped_identifier"
        | "scoped_type_identifier"
        | "scoped_type_identifier_in_expression_position" => node.child_by_field_name("name"),
        "generic_function" => node.child_by_field_name("function").and_then(path_token),
        "generic_type" | "generic_type_with_turbofish" => {
            node.child_by_field_name("type").and_then(path_token)
        }
        "qualified_type" => node.child_by_field_name("alias").and_then(path_token),
        "bracketed_type" | "parenthesized_expression" => first(node).and_then(path_token),
        _ => None,
    }
}

impl Lowerer<'_> {
    /// A type as written in a signature, on a field or on a `let`.
    pub(super) fn ty(&self, node: Node<'_>) -> ir::Type {
        let line = self.line(node);
        let named = |name: &str| ir::Type::new(name, line);
        let path = |name: &str, token: Option<Node<'_>>| {
            let mut ty = ir::Type::new(name, token.map_or(line, |token| self.line(token)));
            ty.column = token.and_then(|token| self.column(token));
            ty
        };
        match node.kind() {
            "type_identifier" => {
                let mut ty = path(self.text(node), Some(node));
                if !self.type_name_is_definition(node) {
                    ty.symbol = ask();
                }
                ty
            }
            "primitive_type" | "identifier" => path(self.text(node), Some(node)),
            "metavariable" => named(self.text(node)),
            "lifetime" => named(self.text(node)).formed(Form::Lifetime),
            "scoped_type_identifier" | "scoped_identifier" => {
                let mut ty = path(&self.expr_path(node).join("::"), path_token(node));
                let asks = if node.kind() == "scoped_type_identifier" {
                    !self.in_use_declaration(node)
                } else {
                    !self.path_handled_elsewhere(node)
                };
                if asks {
                    ty.symbol = ask();
                }
                ty.args = node
                    .child_by_field_name("path")
                    .map(|path| self.path_type_args(path))
                    .unwrap_or_default();
                ty
            }
            "generic_type" | "generic_type_with_turbofish" => {
                let mut ty = match node
                    .child_by_field_name("type")
                    .or_else(|| node.child_by_field_name("function"))
                {
                    Some(inner) => self.ty(inner),
                    None => named(""),
                };
                if let Some(arguments) = node.child_by_field_name("type_arguments") {
                    ty.args.extend(
                        self.type_arguments(arguments)
                            .into_iter()
                            .map(|argument| self.ty(argument)),
                    );
                }
                ty
            }
            "reference_type" => {
                let mutable = has_child(node, "mutable_specifier");
                let mut ty = named(if mutable { "&mut" } else { "&" }).formed(if mutable {
                    Form::MutableReference
                } else {
                    Form::Reference
                });
                let mut cursor = node.walk();
                ty.args = node
                    .named_children(&mut cursor)
                    .filter(|child| child.kind() == "lifetime")
                    .map(|child| self.ty(child))
                    .collect();
                ty.args
                    .extend(node.child_by_field_name("type").map(|inner| self.ty(inner)));
                ty
            }
            "pointer_type" => {
                let mutable = has_child(node, "mutable_specifier");
                let mut ty = named(if mutable { "*mut" } else { "*const" }).formed(Form::Pointer);
                ty.args
                    .extend(node.child_by_field_name("type").map(|inner| self.ty(inner)));
                ty
            }
            "array_type" => {
                let form = if node.child_by_field_name("length").is_some() {
                    Form::Array
                } else {
                    Form::Slice
                };
                let mut ty = named("[]").formed(form);
                ty.args.extend(
                    node.child_by_field_name("element")
                        .or_else(|| first(node))
                        .map(|element| self.ty(element)),
                );
                ty
            }
            "tuple_type" | "unit_type" | "parameters" => {
                let mut ty = named("()").formed(Form::Tuple);
                let mut cursor = node.walk();
                let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                for child in children {
                    if !matches!(
                        child.kind(),
                        "line_comment" | "block_comment" | "attribute_item"
                    ) {
                        let inner = match child.kind() {
                            "parameter" => child.child_by_field_name("type").unwrap_or(child),
                            _ => child,
                        };
                        ty.args.push(self.ty(inner));
                    }
                }
                ty
            }
            "never_type" => named("!"),
            "function_type" => {
                let mut ty = named("fn");
                let mut cursor = node.walk();
                let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                for child in children {
                    if child.kind() == "parameters" || is_type(child.kind()) {
                        ty.args.push(self.ty(child));
                    }
                }
                ty
            }
            "abstract_type" | "dynamic_type" => {
                let mut ty = named(if node.kind() == "abstract_type" {
                    "impl"
                } else {
                    "dyn"
                });
                ty.args.extend(
                    node.child_by_field_name("trait")
                        .map(|inner| self.ty(inner)),
                );
                ty
            }
            "bounded_type" => {
                let mut ty = named("+");
                let mut cursor = node.walk();
                let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                ty.args = children
                    .into_iter()
                    .filter(|child| !child.kind().contains("comment"))
                    .map(|child| self.ty(child))
                    .collect();
                ty
            }
            "qualified_type" => {
                let mut ty = named("as");
                ty.args
                    .extend(node.child_by_field_name("type").map(|inner| self.ty(inner)));
                ty.args.extend(
                    node.child_by_field_name("alias")
                        .map(|inner| self.ty(inner)),
                );
                ty
            }
            "higher_ranked_trait_bound" => {
                let mut ty = named("for");
                ty.args
                    .extend(node.child_by_field_name("type").map(|inner| self.ty(inner)));
                ty
            }
            "bracketed_type" | "parenthesized_type" => match first(node) {
                Some(inner) => self.ty(inner),
                None => named(node.kind()),
            },
            _ => {
                let mut ty = named(self.text(node).trim());
                ty.args = self.types_in(node);
                ty
            }
        }
    }

    /// The types written in `node`, outermost first, in the order they are
    /// written: a def's generic parameters, bounds and `where` clause.
    pub(super) fn types_in(&self, node: Node<'_>) -> Vec<ir::Type> {
        let mut types = Vec::new();
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        for child in children {
            match child.kind() {
                "lifetime" | "line_comment" | "block_comment" => {}
                kind if is_type(kind) => types.push(self.ty(child)),
                _ => types.extend(self.types_in(child)),
            }
        }
        types
    }

    /// The types a def's generic parameters, bounds and `where` clause write.
    pub(super) fn bounds(&self, node: Node<'_>) -> Vec<ir::Type> {
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        let mut bounds = Vec::new();
        for child in children {
            match child.kind() {
                "type_parameters" | "where_clause" | "trait_bounds" => {
                    bounds.extend(self.types_in(child));
                }
                _ => {}
            }
        }
        bounds
    }

    /// The types a list of type arguments applies, in order: what a binding
    /// such as `Item = T` binds, and no lifetime or constant.
    pub(super) fn type_arguments<'t>(&self, node: Node<'t>) -> Vec<Node<'t>> {
        let mut cursor = node.walk();
        let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
        children
            .into_iter()
            .filter_map(|child| match child.kind() {
                "lifetime" | "block" | "integer_literal" | "string_literal" | "line_comment"
                | "block_comment" => None,
                "type_binding" => child.child_by_field_name("type"),
                _ => Some(child),
            })
            .collect()
    }

    /// The types written inside the path of a scoped type, as its arguments.
    fn path_type_args(&self, path: Node<'_>) -> Vec<ir::Type> {
        match path.kind() {
            "scoped_identifier" | "scoped_type_identifier" => path
                .child_by_field_name("path")
                .map(|inner| self.path_type_args(inner))
                .unwrap_or_default(),
            "generic_type" | "generic_type_with_turbofish" => vec![self.ty(path)],
            "bracketed_type" => {
                let mut cursor = path.walk();
                let inner = path.named_children(&mut cursor).next();
                match inner {
                    Some(inner) if inner.kind() == "qualified_type" => [
                        inner.child_by_field_name("type"),
                        inner.child_by_field_name("alias"),
                    ]
                    .into_iter()
                    .flatten()
                    .map(|ty| self.ty(ty))
                    .collect(),
                    Some(inner) => vec![self.ty(inner)],
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// `a::b::C` as its segments; what is no path, as its text.
    pub(super) fn expr_path(&self, node: Node<'_>) -> Vec<String> {
        match node.kind() {
            "identifier" | "type_identifier" | "primitive_type" | "self" | "super" | "crate"
            | "metavariable" => vec![self.text(node).to_owned()],
            "scoped_identifier"
            | "scoped_type_identifier"
            | "scoped_type_identifier_in_expression_position" => {
                let mut path = node
                    .child_by_field_name("path")
                    .map(|path| self.expr_path(path))
                    .unwrap_or_default();
                if let Some(name) = node.child_by_field_name("name") {
                    path.push(self.text(name).to_owned());
                }
                path
            }
            "generic_function" => node
                .child_by_field_name("function")
                .map(|function| self.expr_path(function))
                .unwrap_or_default(),
            "generic_type" | "generic_type_with_turbofish" => node
                .child_by_field_name("type")
                .map(|ty| self.expr_path(ty))
                .unwrap_or_default(),
            "qualified_type" => node
                .child_by_field_name("alias")
                .map(|alias| self.expr_path(alias))
                .unwrap_or_default(),
            "bracketed_type" | "parenthesized_expression" => {
                let mut cursor = node.walk();
                let inner = node.named_children(&mut cursor).next();
                inner.map(|inner| self.expr_path(inner)).unwrap_or_default()
            }
            _ => {
                let text = self.text(node).trim();
                if text.is_empty() {
                    Vec::new()
                } else {
                    vec![text.to_owned()]
                }
            }
        }
    }

    /// A type name the syntax around it declares, rather than names.
    pub(super) fn type_name_is_definition(&self, node: Node<'_>) -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        match parent.kind() {
            "struct_item"
            | "union_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "associated_type"
            | "use_declaration"
            | "scoped_type_identifier"
            | "struct_expression" => true,
            "type_binding" => parent.child_by_field_name("name") == Some(node),
            _ => false,
        }
    }

    pub(super) fn in_use_declaration(&self, node: Node<'_>) -> bool {
        let mut current = node.parent();
        while let Some(parent) = current {
            if parent.kind() == "use_declaration" {
                return true;
            }
            current = parent.parent();
        }
        false
    }

    /// A path that is part of a larger one, or whose call or literal names
    /// it on its own.
    pub(super) fn path_handled_elsewhere(&self, node: Node<'_>) -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        match parent.kind() {
            "call_expression" => parent.child_by_field_name("function") == Some(node),
            "macro_invocation"
            | "generic_function"
            | "scoped_identifier"
            | "scoped_type_identifier" => true,
            "struct_expression" => parent.child_by_field_name("name") == Some(node),
            _ => self.in_use_declaration(node),
        }
    }
}

pub(super) fn has_child(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|child| child.kind() == kind)
}
