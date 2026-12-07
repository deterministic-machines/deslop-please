//! Which identifiers of a Swift file are locals: parameters, local `let`/`var`
//! declarations, `if let`/`guard let`/`while let` bindings, `for`-in items,
//! `switch` case bindings, `catch` bindings, closure parameters, and property
//! observer / setter implicit names (`newValue`, `oldValue`).

use std::collections::HashMap;
use std::ops::Range;

use tree_sitter::Node;

struct Binding {
    declaration: usize,
    visible: Range<usize>,
}

/// The local bindings of a file, by name.
#[derive(Default)]
pub(super) struct Scopes {
    bindings: HashMap<String, Vec<Binding>>,
}

impl Scopes {
    /// Every local binding under `root`, in source order.
    pub fn new(root: Node<'_>, source: &str) -> Scopes {
        let mut scopes = Scopes::default();
        collect(root, source, &mut scopes);
        scopes
    }

    /// Whether the identifier `name` written at `byte` names a local.
    pub fn is_local(&self, name: &str, byte: usize) -> bool {
        if is_shorthand_closure_arg(name) {
            return true;
        }
        self.bindings.get(name).is_some_and(|bindings| {
            bindings
                .iter()
                .any(|binding| binding.declaration == byte || binding.visible.contains(&byte))
        })
    }

    fn add(&mut self, name: &str, declaration: usize, visible: Range<usize>) {
        if name.is_empty() || name == "_" {
            return;
        }
        self.bindings
            .entry(name.to_owned())
            .or_default()
            .push(Binding {
                declaration,
                visible,
            });
    }
}

/// `$0`, `$1`, ... shorthand closure arguments.
fn is_shorthand_closure_arg(name: &str) -> bool {
    name.strip_prefix('$')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    source.get(node.byte_range()).unwrap_or("")
}

fn collect(node: Node<'_>, source: &str, scopes: &mut Scopes) {
    match node.kind() {
        "parameter" => {
            if let Some(name) = node.child_by_field_name("name")
                && let Some(owner) = node.parent()
                && let Some(body) = owner.child_by_field_name("body").or_else(|| {
                    let mut cursor = owner.walk();
                    owner
                        .named_children(&mut cursor)
                        .find(|c| c.kind() == "computed_property")
                })
            {
                scopes.add(text(name, source), name.start_byte(), body.byte_range());
            }
        }
        "lambda_parameter" | "capture_list_item" => {
            if let Some(name) = node.child_by_field_name("name")
                && let Some(lambda) = enclosing_of_kind(node, &["lambda_literal"])
            {
                scopes.add(text(name, source), name.start_byte(), lambda.byte_range());
            }
        }
        "property_declaration" => {
            // Only local `let`/`var` inside executable bodies, not top-level or type fields.
            if is_local_property(node)
                && let Some(scope) = enclosing_block(node)
            {
                let mut cursor = node.walk();
                for pat in node.children_by_field_name("name", &mut cursor) {
                    add_pattern_bindings(pat, source, node.end_byte()..scope.end_byte(), scopes);
                }
            }
        }
        "for_statement" => {
            if let Some(item) = node.child_by_field_name("item") {
                add_pattern_bindings(item, source, node.byte_range(), scopes);
            }
        }
        "if_statement" | "while_statement" => {
            // `if let x = expr { ... }` binds `x` inside the statement.
            let mut cursor = node.walk();
            for bound in node.children_by_field_name("bound_identifier", &mut cursor) {
                scopes.add(
                    text(bound, source),
                    bound.start_byte(),
                    bound.end_byte()..node.end_byte(),
                );
            }
            let mut c2 = node.walk();
            for cond in node.children_by_field_name("condition", &mut c2) {
                if cond.kind() == "pattern" {
                    add_pattern_bindings(cond, source, cond.end_byte()..node.end_byte(), scopes);
                }
            }
        }
        "guard_statement" => {
            // `guard let x = expr else { ... }` binds `x` in the enclosing block after the guard.
            if let Some(scope) = enclosing_block(node) {
                let range = node.end_byte()..scope.end_byte();
                let mut cursor = node.walk();
                for bound in node.children_by_field_name("bound_identifier", &mut cursor) {
                    scopes.add(text(bound, source), bound.start_byte(), range.clone());
                }
                let mut c2 = node.walk();
                for cond in node.children_by_field_name("condition", &mut c2) {
                    if cond.kind() == "pattern" {
                        add_pattern_bindings(cond, source, range.clone(), scopes);
                    }
                }
            }
        }
        "switch_entry" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "switch_pattern" {
                    add_pattern_bindings(child, source, node.byte_range(), scopes);
                }
            }
        }
        "catch_block" => {
            if let Some(err) = node.child_by_field_name("error") {
                add_pattern_bindings(err, source, node.byte_range(), scopes);
            } else {
                scopes.add("error", node.start_byte(), node.byte_range());
            }
        }
        "computed_setter" | "willset_clause" => {
            let mut cursor = node.walk();
            let custom = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "simple_identifier");
            match custom {
                Some(id) => scopes.add(text(id, source), id.start_byte(), node.byte_range()),
                None => scopes.add("newValue", node.start_byte(), node.byte_range()),
            }
        }
        "didset_clause" => {
            let mut cursor = node.walk();
            let custom = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "simple_identifier");
            match custom {
                Some(id) => scopes.add(text(id, source), id.start_byte(), node.byte_range()),
                None => scopes.add("oldValue", node.start_byte(), node.byte_range()),
            }
        }
        "type_parameter" => {
            let mut cursor = node.walk();
            if let Some(id) = node
                .named_children(&mut cursor)
                .find(|c| c.kind() == "type_identifier")
                && let Some(owner) = node.parent().and_then(|p| p.parent())
            {
                scopes.add(text(id, source), id.start_byte(), owner.byte_range());
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
    for child in children {
        collect(child, source, scopes);
    }
}

/// Whether `property_declaration` is a local variable inside executable code
/// rather than a top-level constant or a member of a type/extension/protocol.
pub(super) fn is_local_property(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    !matches!(
        parent.kind(),
        "source_file" | "class_body" | "enum_class_body" | "protocol_body"
    )
}

fn add_pattern_bindings(node: Node<'_>, source: &str, visible: Range<usize>, scopes: &mut Scopes) {
    if let Some(bound) = node.child_by_field_name("bound_identifier") {
        scopes.add(text(bound, source), bound.start_byte(), visible.clone());
    }
    if node.kind() == "simple_identifier" {
        scopes.add(text(node, source), node.start_byte(), visible);
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if matches!(
            child.kind(),
            "pattern" | "switch_pattern" | "simple_identifier" | "tuple_expression"
        ) {
            add_pattern_bindings(child, source, visible.clone(), scopes);
        }
    }
}

fn enclosing_of_kind<'t>(node: Node<'t>, kinds: &[&str]) -> Option<Node<'t>> {
    std::iter::successors(node.parent(), |n| n.parent()).find(|n| kinds.contains(&n.kind()))
}

fn enclosing_block(node: Node<'_>) -> Option<Node<'_>> {
    enclosing_of_kind(
        node,
        &[
            "statements",
            "function_body",
            "lambda_literal",
            "computed_property",
            "computed_getter",
            "computed_setter",
            "willset_clause",
            "didset_clause",
            "catch_block",
            "switch_entry",
        ],
    )
}
