//! Reading the syntax tree of a file, whatever its grammar.

use std::cell::RefCell;

use tree_sitter::{Node, Parser, Tree};

thread_local! {
    /// Kept for its buffers, which every file would grow again.
    static PARSER: RefCell<Parser> = RefCell::new(Parser::new());
}

/// The tree that `source` has in `grammar`. One with mistakes has a tree too.
pub fn parse(grammar: impl Into<tree_sitter::Language>, source: &str) -> Tree {
    PARSER.with_borrow_mut(|parser| {
        parser
            .set_language(&grammar.into())
            .expect("a linked grammar");
        parser
            .parse(source, None)
            .expect("a parser that nothing stops")
    })
}

/// The line `node` starts on, counted from 1.
pub fn line_of(node: Node<'_>) -> u32 {
    (node.start_position().row as u32).saturating_add(1)
}

/// The named children of `node`, each found when it is asked for.
pub fn named_children(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let mut cursor = node.walk();
    let mut more = cursor.goto_first_child();
    std::iter::from_fn(move || {
        let child = more.then(|| cursor.node())?;
        more = cursor.goto_next_sibling();
        Some(child)
    })
    .filter(Node::is_named)
}

/// The named children of `node` that are code, comments left out.
pub fn children(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    named_children(node)
        .filter(|child| !child.kind().contains("comment") && child.kind() != "hash_bang_line")
}

/// [`children`], for code that reads one by where it is among the others.
pub fn listed(node: Node<'_>) -> Vec<Node<'_>> {
    children(node).collect()
}

/// The first of `node`'s named children that is of one of `kinds`.
pub fn child_of<'t>(node: Node<'t>, kinds: &[&str]) -> Option<Node<'t>> {
    children_of(node, kinds).next()
}

/// Each of `node`'s named children that is of one of `kinds`.
pub fn children_of<'t>(node: Node<'t>, kinds: &[&str]) -> impl Iterator<Item = Node<'t>> {
    children(node).filter(|child| kinds.contains(&child.kind()))
}

/// `node` and every node under it that is of one of `kinds`, in the order
/// they are written.
pub fn all_of<'t>(node: Node<'t>, kinds: &[&str]) -> Vec<Node<'t>> {
    let mut found = Vec::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if kinds.contains(&current.kind()) {
            found.push(current);
        }
        let mut next = listed(current);
        next.reverse();
        stack.extend(next);
    }
    found
}

/// Whether `node` has a child of `kind`; a token's kind is its text.
pub fn has_child(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|child| child.kind() == kind)
}

/// The text of `node` with a `{}` for each of `holes`, parts of it that hold
/// expressions: what a literal says around the values it is filled with.
pub fn text_around(source: &str, node: Node<'_>, holes: &[Node<'_>]) -> String {
    let mut text = String::new();
    let mut from = node.start_byte();
    for hole in holes {
        text.push_str(source.get(from..hole.start_byte()).unwrap_or(""));
        text.push_str("{}");
        from = hole.end_byte();
    }
    text.push_str(source.get(from..node.end_byte()).unwrap_or(""));
    text
}
