//! Which identifiers are locals, as TypeScript scopes them: a name is local
//! to a function (a `function`, an arrow function, a method) when its
//! parameters or its body bind it anywhere: a parameter, a `const`, `let` or
//! `var`, what a `for` declares, a `catch`'s binding, or the name of a
//! function or class declared in it. A function written inside sees the
//! locals of those around it. What a module binds outside every function is
//! no local: it is a def of the module or an import.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use crate::treesitter::syntax::children;

/// What makes a scope of locals.
const FUNCTIONS: [&str; 6] = [
    "function_declaration",
    "generator_function_declaration",
    "function_expression",
    "generator_function",
    "arrow_function",
    "method_definition",
];

/// Whether a node of `kind` is a function, whose locals are its own.
pub(super) fn is_function(kind: &str) -> bool {
    FUNCTIONS.contains(&kind)
}

pub(super) struct Scopes<'s> {
    source: &'s str,
    /// The names each function binds, by its node.
    bound: RefCell<HashMap<usize, HashSet<String>>>,
}

impl<'s> Scopes<'s> {
    pub fn new(source: &'s str) -> Scopes<'s> {
        Scopes {
            source,
            bound: RefCell::new(HashMap::new()),
        }
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    /// Whether the identifier `node` names a local of a function it is
    /// written in.
    pub fn is_local(&self, node: Node<'_>) -> bool {
        let name = self.text(node);
        let mut current = node.parent();
        while let Some(scope) = current {
            if FUNCTIONS.contains(&scope.kind()) && self.binds(scope, name) {
                return true;
            }
            current = scope.parent();
        }
        false
    }

    fn binds(&self, function: Node<'_>, name: &str) -> bool {
        if let Some(bound) = self.bound.borrow().get(&function.id()) {
            return bound.contains(name);
        }
        let mut bound = HashSet::new();
        // A function expression's own name is seen only inside it.
        if matches!(
            function.kind(),
            "function_expression" | "generator_function"
        ) && let Some(own) = function.child_by_field_name("name")
        {
            bound.insert(self.text(own).to_owned());
        }
        if let Some(parameters) = function.child_by_field_name("parameters") {
            for parameter in children(parameters) {
                if let Some(pattern) = bound_by(parameter) {
                    self.pattern(pattern, &mut bound);
                }
            }
        }
        if let Some(parameter) = function.child_by_field_name("parameter") {
            self.pattern(parameter, &mut bound);
        }
        if let Some(body) = function.child_by_field_name("body") {
            self.collect(body, &mut bound);
        }
        let found = bound.contains(name);
        self.bound.borrow_mut().insert(function.id(), bound);
        found
    }

    /// The names `node` binds in the function it is part of, without going
    /// into a function written in it but for that function's own name.
    fn collect(&self, node: Node<'_>, bound: &mut HashSet<String>) {
        match node.kind() {
            "function_declaration"
            | "generator_function_declaration"
            | "class_declaration"
            | "abstract_class_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    bound.insert(self.text(name).to_owned());
                }
                if node.kind().contains("class") {
                    for child in children(node) {
                        self.collect(child, bound);
                    }
                }
                return;
            }
            kind if FUNCTIONS.contains(&kind) => return,
            "variable_declarator" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.pattern(name, bound);
                }
            }
            "catch_clause" => {
                if let Some(parameter) = node.child_by_field_name("parameter") {
                    self.pattern(parameter, bound);
                }
            }
            "for_in_statement" if node.child_by_field_name("kind").is_some() => {
                if let Some(left) = node.child_by_field_name("left") {
                    self.pattern(left, bound);
                }
            }
            _ => {}
        }
        for child in children(node) {
            self.collect(child, bound);
        }
    }

    /// The names a pattern binds.
    fn pattern(&self, node: Node<'_>, bound: &mut HashSet<String>) {
        match node.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                bound.insert(self.text(node).to_owned());
            }
            "pair_pattern" => {
                if let Some(value) = node.child_by_field_name("value") {
                    self.pattern(value, bound);
                }
            }
            "object_assignment_pattern" | "assignment_pattern" => {
                if let Some(left) = node.child_by_field_name("left") {
                    self.pattern(left, bound);
                }
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                for child in children(node) {
                    self.pattern(child, bound);
                }
            }
            _ => {}
        }
    }
}

/// The pattern, or the name alone, that a parameter binds.
pub(super) fn bound_by(parameter: Node<'_>) -> Option<Node<'_>> {
    parameter
        .child_by_field_name("pattern")
        .or_else(|| parameter.child_by_field_name("name"))
}
