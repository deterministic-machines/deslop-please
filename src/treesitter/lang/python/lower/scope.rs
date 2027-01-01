//! Which identifiers are locals, as Python scopes them: a name is local to
//! a function, a `lambda` or a comprehension when it binds the name anywhere
//! in its body (as a parameter, the target of an assignment, a `for`, a
//! `with` or an `except`, a `:=`, or the name of a `def` or `class` written
//! in it) and does not declare it `global`. A function written inside sees
//! the locals of those around it. A name an import binds is never a local:
//! it names a module or what one defines.

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use crate::treesitter::syntax::children;

/// The kinds that make a scope of their own.
const SCOPES: [&str; 6] = [
    "function_definition",
    "lambda",
    "list_comprehension",
    "set_comprehension",
    "dictionary_comprehension",
    "generator_expression",
];

#[derive(Default)]
struct Bound {
    names: HashSet<String>,
    global: HashSet<String>,
}

/// What each scope of a file binds, worked out as it is asked for.
pub(super) struct Scopes<'s> {
    source: &'s str,
    /// The names the file's imports bind.
    imported: HashSet<String>,
    bound: HashMap<usize, Bound>,
}

impl<'s> Scopes<'s> {
    pub fn new(source: &'s str, imported: HashSet<String>) -> Scopes<'s> {
        Scopes {
            source,
            imported,
            bound: HashMap::new(),
        }
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    /// Whether the identifier `node` names a local of a scope around it.
    pub fn is_local(&mut self, node: Node<'_>) -> bool {
        let name = self.text(node);
        if self.imported.contains(name) {
            return false;
        }
        let mut current = node;
        while let Some(parent) = current.parent() {
            if SCOPES.contains(&parent.kind()) && self.inside(parent, current) {
                let bound = self.bound(parent);
                if bound.global.contains(name) {
                    return false;
                }
                if bound.names.contains(name) {
                    return true;
                }
            }
            current = parent;
        }
        false
    }

    /// Whether `child` of `scope` is in what the scope runs: a function's
    /// parameters and body, not its decorators, defaults or annotations.
    fn inside(&self, scope: Node<'_>, child: Node<'_>) -> bool {
        match scope.kind() {
            "function_definition" => {
                scope
                    .child_by_field_name("body")
                    .is_some_and(|body| body.id() == child.id())
                    || scope
                        .child_by_field_name("parameters")
                        .is_some_and(|parameters| parameters.id() == child.id())
            }
            "lambda" => {
                scope
                    .child_by_field_name("body")
                    .is_some_and(|body| body.id() == child.id())
                    || scope
                        .child_by_field_name("parameters")
                        .is_some_and(|parameters| parameters.id() == child.id())
            }
            _ => true,
        }
    }

    fn bound(&mut self, scope: Node<'_>) -> &Bound {
        let key = scope.id();
        if !self.bound.contains_key(&key) {
            let mut bound = Bound::default();
            if let Some(parameters) = scope.child_by_field_name("parameters") {
                for parameter in children(parameters) {
                    self.parameter(parameter, &mut bound);
                }
            }
            match scope.kind() {
                "function_definition" | "lambda" => {
                    if let Some(body) = scope.child_by_field_name("body") {
                        self.collect(body, &mut bound);
                    }
                }
                _ => {
                    for child in children(scope) {
                        if child.kind() == "for_in_clause"
                            && let Some(left) = child.child_by_field_name("left")
                        {
                            self.targets(left, &mut bound);
                        }
                    }
                }
            }
            self.bound.insert(key, bound);
        }
        &self.bound[&key]
    }

    fn parameter(&self, parameter: Node<'_>, bound: &mut Bound) {
        match parameter.kind() {
            "identifier" => {
                bound.names.insert(self.text(parameter).to_owned());
            }
            "default_parameter" | "typed_default_parameter" => {
                if let Some(name) = parameter.child_by_field_name("name") {
                    self.targets(name, bound);
                }
            }
            "typed_parameter" | "list_splat_pattern" | "dictionary_splat_pattern" => {
                for child in children(parameter) {
                    if child.kind() != "type" {
                        self.parameter(child, bound);
                    }
                }
            }
            "tuple_pattern" => self.targets(parameter, bound),
            _ => {}
        }
    }

    /// The names `node` binds, without looking into the scopes written in it.
    fn collect(&self, node: Node<'_>, bound: &mut Bound) {
        match node.kind() {
            "function_definition" | "class_definition" => {
                if let Some(name) = node.child_by_field_name("name") {
                    bound.names.insert(self.text(name).to_owned());
                }
                return;
            }
            "lambda"
            | "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression" => return,
            "assignment" | "augmented_assignment" | "for_statement" => {
                if let Some(left) = node.child_by_field_name("left") {
                    self.targets(left, bound);
                }
            }
            "named_expression" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.targets(name, bound);
                }
            }
            "as_pattern" => {
                if let Some(alias) = node.child_by_field_name("alias") {
                    self.targets(alias, bound);
                }
            }
            "except_clause" => {
                if let Some(alias) = node.child_by_field_name("alias") {
                    self.targets(alias, bound);
                }
            }
            "global_statement" | "nonlocal_statement" => {
                if node.kind() == "global_statement" {
                    for name in children(node) {
                        bound.global.insert(self.text(name).to_owned());
                    }
                }
                return;
            }
            _ => {}
        }
        for child in children(node) {
            self.collect(child, bound);
        }
    }

    /// The names a target binds: a name, or each name of a pattern.
    fn targets(&self, node: Node<'_>, bound: &mut Bound) {
        match node.kind() {
            "identifier" => {
                bound.names.insert(self.text(node).to_owned());
            }
            "pattern_list"
            | "tuple_pattern"
            | "list_pattern"
            | "tuple"
            | "list"
            | "expression_list"
            | "parenthesized_expression"
            | "list_splat_pattern"
            | "list_splat"
            | "as_pattern_target" => {
                for child in children(node) {
                    self.targets(child, bound);
                }
            }
            _ => {}
        }
    }
}
