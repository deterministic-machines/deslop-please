//! The locals of a def: the names its parameters and patterns bind, wherever
//! in it, and what gives each its value, in the order they are written.
//! Binding reads the values to work out the types of the locals, and so what
//! a method called on one names; the names say which identifiers in the def
//! are its own rather than names a reader looks up.
//!
//! A pattern binds a name with a value only where its shape says which part
//! of the value the name takes: a name alone, a name in `Some(..)` or
//! `Ok(..)`, a variant's payload, an element of what a call returns.

use std::collections::HashSet;

use tree_sitter::Node;

use crate::ir;
use crate::treesitter::lowered::{Binding, Init};

use super::{Lowerer, def_kind};

/// Standard collection, `Option`, `Result` and iterator methods whose closure
/// of one parameter receives what their receiver holds.
const CLOSURE_COMBINATORS: &[&str] = &[
    "all",
    "and_then",
    "any",
    "filter",
    "filter_map",
    "find",
    "find_map",
    "flat_map",
    "for_each",
    "inspect",
    "is_ok_and",
    "is_some_and",
    "map",
    "map_or",
    "map_or_else",
    "position",
    "retain",
    "retain_mut",
];

/// A pattern that is a name and no more.
fn is_name(kind: &str) -> bool {
    matches!(
        kind,
        "identifier" | "mut_pattern" | "ref_pattern" | "reference_pattern"
    )
}

#[derive(Default)]
struct Found {
    names: HashSet<String>,
    bindings: Vec<Binding>,
}

impl Lowerer<'_> {
    /// The names `holder`'s parameters and patterns bind, and its bindings.
    pub(super) fn scan_locals(&mut self, holder: Node<'_>) -> (HashSet<String>, Vec<Binding>) {
        let mut found = Found::default();
        if let Some(parameters) = holder.child_by_field_name("parameters") {
            let mut cursor = parameters.walk();
            for parameter in parameters.named_children(&mut cursor) {
                if parameter.kind() != "parameter" {
                    continue;
                }
                if let Some(pattern) = parameter.child_by_field_name("pattern") {
                    found.names.extend(self.pattern_names(pattern));
                }
            }
        }
        let dry = std::mem::replace(&mut self.dry, true);
        self.scan(holder, true, &mut found);
        self.dry = dry;
        (found.names, found.bindings)
    }

    fn scan(&mut self, node: Node<'_>, root: bool, found: &mut Found) {
        if !root && def_kind(node.kind()).is_some_and(|_| node.kind() != "impl_item") {
            return;
        }
        match node.kind() {
            "let_declaration" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
                    let value = node.child_by_field_name("value");
                    self.bind(pattern, ty, value, found);
                }
            }
            "let_condition" | "for_expression" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let value = node.child_by_field_name("value");
                    self.bind(pattern, None, value, found);
                }
            }
            "match_arm" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let value = node
                        .parent()
                        .and_then(|block| block.parent())
                        .filter(|expression| expression.kind() == "match_expression")
                        .and_then(|expression| expression.child_by_field_name("value"));
                    let mut cursor = pattern.walk();
                    let children: Vec<Node<'_>> = pattern.named_children(&mut cursor).collect();
                    for child in children {
                        if matches!(
                            child.kind(),
                            "tuple_struct_pattern" | "or_pattern" | "mut_pattern" | "ref_pattern"
                        ) {
                            self.bind(child, None, value, found);
                        }
                    }
                }
            }
            "closure_parameters" => self.closure_parameters(node, found),
            _ => {}
        }
        for child in self.children(node) {
            self.scan(child, false, found);
        }
    }

    fn closure_parameters(&mut self, node: Node<'_>, found: &mut Found) {
        let receiver = self.combinator_receiver(node);
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
        let single = children.len() == 1;
        for child in children {
            if child.kind() == "parameter" {
                let Some(pattern) = child.child_by_field_name("pattern") else {
                    continue;
                };
                let ty = child.child_by_field_name("type").map(|ty| self.ty(ty));
                let value = receiver.filter(|_| ty.is_none() && single);
                self.bind(pattern, ty, value, found);
            } else if single {
                self.bind(child, None, receiver, found);
            }
        }
    }

    /// When `parameters` are a closure's passed straight to a combinator
    /// (`v.retain_mut(|x| ..)`), what the combinator is called on (`v`).
    fn combinator_receiver<'t>(&self, parameters: Node<'t>) -> Option<Node<'t>> {
        let closure = parameters
            .parent()
            .filter(|node| node.kind() == "closure_expression")?;
        let arguments = closure.parent().filter(|node| node.kind() == "arguments")?;
        let call = arguments
            .parent()
            .filter(|node| node.kind() == "call_expression")?;
        let function = call
            .child_by_field_name("function")
            .filter(|node| node.kind() == "field_expression")?;
        let method = self.text(function.child_by_field_name("field")?);
        CLOSURE_COMBINATORS
            .contains(&method)
            .then(|| function.child_by_field_name("value"))
            .flatten()
    }

    fn value(&mut self, node: Option<Node<'_>>) -> Option<ir::Node> {
        node.map(|node| self.expr(node))
    }

    fn bind(
        &mut self,
        pattern: Node<'_>,
        ty: Option<ir::Type>,
        value: Option<Node<'_>>,
        found: &mut Found,
    ) {
        match pattern.kind() {
            kind if is_name(kind) => {
                let names = self.pattern_names(pattern);
                found.names.extend(names.iter().cloned());
                if let [name] = names.as_slice() {
                    let init = self.value(value).map(Init::Value);
                    if ty.is_some() || init.is_some() {
                        found.bindings.push(Binding {
                            name: name.clone(),
                            declared: ty,
                            init,
                        });
                    }
                }
            }
            "tuple_struct_pattern" => {
                let Some(type_node) = pattern
                    .child_by_field_name("type")
                    .or_else(|| pattern.named_child(0))
                else {
                    return;
                };
                let path = self.expr_path(type_node);
                let mut cursor = pattern.walk();
                let parts: Vec<Node<'_>> = pattern
                    .named_children(&mut cursor)
                    .filter(|child| *child != type_node)
                    .collect();
                let wraps = matches!(path.last().map(String::as_str), Some("Some" | "Ok"));
                for (index, part) in parts.into_iter().enumerate() {
                    let names = self.pattern_names(part);
                    found.names.extend(names.iter().cloned());
                    let [name] = names.as_slice() else { continue };
                    if !is_name(part.kind()) {
                        continue;
                    }
                    let init = if wraps && index == 0 {
                        self.value(value).map(Init::Value)
                    } else if !path.is_empty() {
                        Some(Init::VariantPayload {
                            path: path.clone(),
                            index,
                        })
                    } else {
                        None
                    };
                    if init.is_some() {
                        found.bindings.push(Binding {
                            name: name.clone(),
                            declared: None,
                            init,
                        });
                    }
                }
            }
            "tuple_pattern" => {
                let mut cursor = pattern.walk();
                let elements: Vec<Node<'_>> = pattern.named_children(&mut cursor).collect();
                let call = self.value(value);
                for (index, element) in elements.into_iter().enumerate() {
                    let names = self.pattern_names(element);
                    found.names.extend(names.iter().cloned());
                    if let ([name], Some(call)) = (names.as_slice(), &call)
                        && is_name(element.kind())
                    {
                        found.bindings.push(Binding {
                            name: name.clone(),
                            declared: None,
                            init: Some(Init::TupleElement {
                                call: call.clone(),
                                index,
                            }),
                        });
                    }
                }
            }
            "or_pattern" => {
                let mut cursor = pattern.walk();
                let branches: Vec<Node<'_>> = pattern.named_children(&mut cursor).collect();
                for branch in branches {
                    self.bind(branch, None, value, found);
                }
            }
            _ => {
                let names = self.pattern_names(pattern);
                found.names.extend(names);
            }
        }
    }

    /// The names a pattern binds.
    fn pattern_names(&self, pattern: Node<'_>) -> Vec<String> {
        let mut names = Vec::new();
        let mut stack = vec![pattern];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "identifier" | "metavariable" | "shorthand_field_identifier" => {
                    names.push(self.text(node).to_owned());
                }
                "mut_pattern"
                | "ref_pattern"
                | "captured_pattern"
                | "reference_pattern"
                | "tuple_pattern"
                | "slice_pattern"
                | "or_pattern"
                | "field_pattern"
                | "struct_pattern"
                | "tuple_struct_pattern" => {
                    let ty = node.child_by_field_name("type");
                    let mut cursor = node.walk();
                    stack.extend(
                        node.named_children(&mut cursor)
                            .filter(|child| Some(*child) != ty),
                    );
                }
                _ => {}
            }
        }
        names
    }
}
