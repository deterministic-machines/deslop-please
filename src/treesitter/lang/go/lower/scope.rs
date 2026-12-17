//! Which identifiers of a Go file are locals: each name a parameter, a
//! `var`, a `:=`, a `range` or a type switch binds, and the stretch of its
//! block where it is seen.

use std::collections::HashMap;
use std::ops::Range;

use tree_sitter::Node;

struct Binding {
    declaration: usize,
    block: usize,
    visible: Range<usize>,
}

/// The local bindings of a file, by name.
#[derive(Default)]
pub(super) struct Scopes {
    bindings: HashMap<String, Vec<Binding>>,
}

impl Scopes {
    /// Every binding under `root`, in the order they are written.
    pub fn new(root: Node<'_>, source: &str) -> Scopes {
        let mut names = Vec::new();
        collect(root, source, &mut names);
        names.sort_by_key(Node::start_byte);
        let mut scopes = Scopes::default();
        for name in names {
            let Some((block, start)) = binding_scope(name) else {
                continue;
            };
            let text = source.get(name.byte_range()).unwrap_or_default();
            let declarations = scopes.bindings.entry(text.to_owned()).or_default();
            // A mixed `:=` can assign to a name its block already declares.
            if !declarations
                .iter()
                .any(|binding| binding.block == block.id())
            {
                declarations.push(Binding {
                    declaration: name.start_byte(),
                    block: block.id(),
                    visible: start..block.end_byte(),
                });
            }
        }
        scopes
    }

    /// Whether the identifier `name` written at `byte` names a local.
    pub fn is_local(&self, name: &str, byte: usize) -> bool {
        self.bindings.get(name).is_some_and(|bindings| {
            bindings
                .iter()
                .any(|binding| binding.declaration == byte || binding.visible.contains(&byte))
        })
    }
}

/// The identifiers under `node` that declare a local.
fn collect<'t>(node: Node<'t>, source: &str, names: &mut Vec<Node<'t>>) {
    let field = |field: &str| node.child_by_field_name(field);
    let declares = |operator: &str| {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .any(|child| !child.is_named() && source.get(child.byte_range()) == Some(operator))
    };
    match node.kind() {
        "parameter_declaration"
        | "variadic_parameter_declaration"
        | "type_parameter_declaration"
        | "var_spec"
        | "const_spec" => {
            let mut cursor = node.walk();
            names.extend(
                node.children_by_field_name("name", &mut cursor)
                    .filter(|name| name.kind() == "identifier"),
            );
        }
        "type_spec" | "type_alias" => {
            names.extend(field("name").filter(|name| name.kind() == "type_identifier"));
        }
        "short_var_declaration" => names.extend(identifiers(field("left"))),
        "range_clause" | "receive_statement" if declares(":=") => {
            names.extend(identifiers(field("left")));
        }
        "type_switch_statement" => names.extend(identifiers(field("alias"))),
        _ => {}
    }
    let mut cursor = node.walk();
    let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
    for child in children {
        collect(child, source, names);
    }
}

/// The identifiers of an expression list.
fn identifiers(list: Option<Node<'_>>) -> Vec<Node<'_>> {
    let Some(list) = list.filter(|list| list.kind() == "expression_list") else {
        return Vec::new();
    };
    let mut cursor = list.walk();
    list.named_children(&mut cursor)
        .filter(|child| child.kind() == "identifier")
        .collect()
}

/// The block a declared name is seen in, and where in it it starts to be.
fn binding_scope(name: Node<'_>) -> Option<(Node<'_>, usize)> {
    let parent = name.parent()?;
    let declaration = match parent.kind() {
        "parameter_declaration" | "variadic_parameter_declaration" => {
            let function = parent.parent()?.parent()?;
            return function
                .child_by_field_name("body")
                .map(|body| (body, body.start_byte()));
        }
        "type_parameter_declaration" => {
            let owner = parent.parent()?.parent()?;
            return Some((owner, owner.start_byte()));
        }
        "expression_list" => {
            let statement = parent.parent()?;
            if statement.kind() == "type_switch_statement" {
                return Some((
                    statement,
                    statement.child_by_field_name("value")?.end_byte(),
                ));
            }
            statement
        }
        _ => parent,
    };
    let start = match declaration.kind() {
        "type_spec" | "type_alias" => name.start_byte(),
        _ => declaration.end_byte(),
    };
    let scope = std::iter::successors(declaration.parent(), |node| node.parent()).find(|node| {
        matches!(
            node.kind(),
            "block"
                | "if_statement"
                | "for_statement"
                | "expression_switch_statement"
                | "type_switch_statement"
                | "expression_case"
                | "type_case"
                | "communication_case"
                | "default_case"
        )
    })?;
    Some((scope, start))
}
