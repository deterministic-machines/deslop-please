//! TypeScript's lowering: one file's syntax to the defs it writes, each with
//! its IR, its imports, and what each function binds its locals to, with no
//! name bound.
//!
//! A declaration is a def when it is written in the program, in an `export`,
//! in a `declare`, or directly in the body of a namespace: a class, an
//! interface, a type alias, an enum, a namespace, a function, and each name
//! a `const`, `let` or `var` binds, a function when its value is one. A
//! class's fields, methods and the parameters its constructor makes fields
//! are defs of the class, and an enum's members are its variants. Register
//! declarations and default-exported classes before looking up their members'
//! owners. Default-exported functions follow the member passes.
//!
//! A `const` initializer belongs to the module or namespace body because
//! that is where it runs. The definition carries the type. A function bound
//! by a declaration leaves its written type at the binding too.

mod expr;
mod imports;
mod scope;
mod types;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use tree_sitter::Node;

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{Binding, Decl, Init, Lowered, Scope};

use self::expr::Role;
use self::scope::Scopes;

thread_local! {
    static TYPESCRIPT: RefCell<tree_sitter::Parser> =
        RefCell::new(parser(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()));
    static TSX: RefCell<tree_sitter::Parser> =
        RefCell::new(parser(tree_sitter_typescript::LANGUAGE_TSX.into()));
}

fn parser(language: tree_sitter::Language) -> tree_sitter::Parser {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&language)
        .expect("tree-sitter-typescript is a linked language");
    parser
}

/// What a declaration that is a def may be.
const DECLARATIONS: [&str; 11] = [
    "class_declaration",
    "abstract_class_declaration",
    "interface_declaration",
    "type_alias_declaration",
    "enum_declaration",
    "internal_module",
    "module",
    "function_declaration",
    "generator_function_declaration",
    "lexical_declaration",
    "variable_declaration",
];

/// What makes a function's value in a `const`.
const FUNCTION_VALUES: [&str; 3] = [
    "arrow_function",
    "function_expression",
    "generator_function",
];

/// What a class's members are written in.
const CLASSES: [&str; 3] = ["class_declaration", "abstract_class_declaration", "class"];

/// `file`, whose text is `source`, lowered; `tsx` when it is read as TSX.
pub(crate) fn lower(file: &DiscoveredFile, source: &str, tsx: bool) -> Lowered {
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::TypeScript,
        file.is_test,
        line_count(source),
    );
    let parse = |parser: &RefCell<tree_sitter::Parser>| parser.borrow_mut().parse(source, None);
    let tree = if tsx {
        TSX.with(parse)
    } else {
        TYPESCRIPT.with(parse)
    };
    let Some(tree) = tree else {
        return lowered;
    };
    let root = tree.root_node();
    let mut lowerer = Lowerer {
        source,
        scopes: Scopes::new(source),
        namespaces: HashSet::new(),
        defs: HashMap::new(),
        nodes: Vec::new(),
        parents: Vec::new(),
        out: lowered,
    };
    lowerer.file(root);
    lowerer.out
}

struct Lowerer<'s, 't> {
    source: &'s str,
    scopes: Scopes<'s>,
    /// The names `import * as ns` binds.
    namespaces: HashSet<String>,
    /// The decl each node that is a def is, by its node.
    defs: HashMap<usize, usize>,
    /// The node each decl is made from.
    nodes: Vec<Node<'t>>,
    /// Classes and enums, by the text they span: what a member is written in.
    parents: Vec<(Range<usize>, usize)>,
    out: Lowered,
}

/// The named children of `node` that are code, comments left out.
fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| !matches!(child.kind(), "comment" | "hash_bang_line"))
        .collect()
}

/// Every node under `node` of one of `kinds`, in the order they are written.
fn all_of<'t>(node: Node<'t>, kinds: &[&str]) -> Vec<Node<'t>> {
    let mut found = Vec::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if kinds.contains(&current.kind()) {
            found.push(current);
        }
        let mut next = children(current);
        next.reverse();
        stack.extend(next);
    }
    found
}

/// Whether `node` has a token of `kind` among its children.
fn has_token(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|child| child.kind() == kind)
}

/// Whether a declaration is a def: written in the program, an `export`, a
/// `declare`, or directly in a namespace's body.
fn is_declaration(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    match parent.kind() {
        "program" | "ambient_declaration" => true,
        "export_statement" => parent
            .child_by_field_name("declaration")
            .is_some_and(|declaration| declaration.id() == node.id()),
        "statement_block" => parent
            .parent()
            .is_some_and(|owner| matches!(owner.kind(), "internal_module" | "module")),
        _ => false,
    }
}

/// Whether `node` is written in an `export`, through a `declare`, and
/// whether as its default.
fn export_flags(node: Node<'_>) -> (bool, bool) {
    let mut current = node;
    loop {
        let Some(parent) = current.parent() else {
            return (false, false);
        };
        match parent.kind() {
            "ambient_declaration" => current = parent,
            "export_statement" => return (true, has_token(parent, "default")),
            _ => return (false, false),
        }
    }
}

/// What a decl holds, gathered before it is written in.
#[derive(Default)]
struct Contents {
    ty: Option<ir::Type>,
    params: Vec<ir::Param>,
    bounds: Vec<ir::Type>,
    annotations: Vec<ir::Node>,
    body: Option<ir::Node>,
    bindings: Vec<Binding>,
}

impl<'s, 't> Lowerer<'s, 't> {
    fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn line(&self, node: Node<'_>) -> u32 {
        (node.start_position().row as u32).saturating_add(1)
    }

    fn file(&mut self, root: Node<'t>) {
        for node in all_of(root, &["namespace_import"]) {
            if let Some(alias) = children(node).first() {
                self.namespaces.insert(self.text(*alias).to_owned());
            }
        }
        self.declarations(root);
        self.imports(root);
        for index in 0..self.out.decls.len() {
            let contents = self.contents(index);
            let decl = &mut self.out.decls[index];
            decl.def.ty = contents.ty;
            decl.def.params = contents.params;
            decl.def.bounds = contents.bounds;
            decl.def.annotations = contents.annotations;
            decl.def.body = contents.body;
            decl.bindings = contents.bindings;
        }
        let mut parts = Vec::new();
        for statement in children(root) {
            self.statement(statement, &mut parts);
        }
        self.out
            .bodies
            .push((Scope::File, ir::Node::new(Kind::Block, 1).with(parts)));
    }

    /// A property's name: a string's value, a computed name's text inside
    /// its brackets, or the text written.
    fn property_name(&self, node: Node<'_>) -> String {
        match node.kind() {
            "string" => self.string_value(node),
            "computed_property_name" => self.text(node).trim_matches(['[', ']']).to_owned(),
            _ => self.text(node).to_owned(),
        }
    }

    fn string_value(&self, node: Node<'_>) -> String {
        let value: String = children(node)
            .into_iter()
            .filter(|child| child.kind() == "string_fragment")
            .map(|child| self.text(child))
            .collect();
        if value.is_empty() {
            self.text(node)
                .trim_matches('"')
                .trim_matches('\'')
                .to_owned()
        } else {
            value
        }
    }

    fn push(&mut self, name: &str, kind: DefKind, node: Node<'t>, parent: Option<usize>) -> usize {
        let mut def = ir::Def::new(String::new(), kind, name);
        def.file = Some(self.out.path.clone());
        def.line = self.line(node);
        def.test = self.out.test;
        if kind == DefKind::Type && CLASSES.contains(&node.kind()) {
            def.instances = Some(ir::Sharing::Object);
        }
        self.out.decls.push(Decl {
            scope: Scope::File,
            parent,
            name: name.to_owned(),
            signature: None,
            default_export: false,
            package_visible: false,
            trait_impl: false,
            def,
            bindings: Vec::new(),
            supertypes: Vec::new(),
            variadic: false,
        });
        self.nodes.push(node);
        let index = self.out.decls.len() - 1;
        self.defs.insert(node.id(), index);
        index
    }

    fn set_export(&mut self, index: usize, (exported, default): (bool, bool)) {
        let decl = &mut self.out.decls[index];
        decl.def.exported = exported;
        decl.default_export = default;
    }

    /// The class or enum a member spanning `range` is written in.
    fn parent_of(&self, range: &Range<usize>) -> Option<usize> {
        self.parents
            .iter()
            .filter(|(span, _)| span.start <= range.start && range.end <= span.end)
            .min_by_key(|(span, _)| span.end - span.start)
            .map(|&(_, index)| index)
    }

    // ---------------------------------------------------------- declarations

    fn declarations(&mut self, root: Node<'t>) {
        for node in all_of(root, &DECLARATIONS) {
            if !is_declaration(node) {
                continue;
            }
            match node.kind() {
                "class_declaration" | "abstract_class_declaration" | "enum_declaration" => {
                    self.container(node, true);
                }
                "interface_declaration"
                | "type_alias_declaration"
                | "internal_module"
                | "module" => self.container(node, false),
                "function_declaration" | "generator_function_declaration" => {
                    self.function(node, false);
                }
                _ => self.variables(node),
            }
        }
        for node in all_of(root, &["export_statement"]) {
            if let Some(class) = node
                .child_by_field_name("value")
                .filter(|value| value.kind() == "class")
            {
                self.default_class(class);
            }
        }
        for node in all_of(root, &["enum_body"]) {
            for member in children(node) {
                self.enum_member(member);
            }
        }
        let bodies: Vec<Node<'t>> = all_of(root, &["class_body"])
            .into_iter()
            .filter(|body| body.parent().is_some_and(|c| CLASSES.contains(&c.kind())))
            .collect();
        for &body in &bodies {
            for member in children(body) {
                if member.kind() == "public_field_definition" {
                    self.field(member);
                }
            }
        }
        for node in all_of(root, &["required_parameter", "optional_parameter"]) {
            if is_parameter_field(node) {
                self.parameter_field(node);
            }
        }
        for &body in &bodies {
            for member in children(body) {
                if matches!(
                    member.kind(),
                    "method_definition" | "method_signature" | "abstract_method_signature"
                ) {
                    self.method(member);
                }
            }
        }
        for node in all_of(root, &["export_statement"]) {
            if let Some(function) = node
                .child_by_field_name("value")
                .filter(|value| FUNCTION_VALUES.contains(&value.kind()))
            {
                self.function(function, true);
            }
        }
    }

    /// A class, an enum, an interface, a type alias or a namespace.
    fn container(&mut self, node: Node<'t>, holds_members: bool) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.property_name(name);
        let index = self.push(&name, DefKind::Type, node, None);
        self.set_export(index, export_flags(node));
        if holds_members {
            self.parents.push((node.byte_range(), index));
        }
    }

    /// `export default class { .. }`.
    fn default_class(&mut self, node: Node<'t>) {
        let name = node
            .child_by_field_name("name")
            .map(|name| self.property_name(name))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "default".to_owned());
        let index = self.push(&name, DefKind::Type, node, None);
        self.set_export(index, (true, true));
        self.parents.push((node.byte_range(), index));
    }

    fn enum_member(&mut self, node: Node<'t>) {
        let Some(parent) = self.parent_of(&node.byte_range()) else {
            return;
        };
        let name = match node.kind() {
            "enum_assignment" => node.child_by_field_name("name"),
            "property_identifier" => Some(node),
            _ => None,
        };
        if let Some(name) = name {
            let name = self.property_name(name);
            self.push(&name, DefKind::Variant, node, Some(parent));
        }
    }

    fn field(&mut self, node: Node<'t>) {
        let Some(parent) = self.parent_of(&node.byte_range()) else {
            return;
        };
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.property_name(name);
        self.push(&name, DefKind::Field, node, Some(parent));
    }

    /// `constructor(private items: Item[])`: a field of the class.
    fn parameter_field(&mut self, node: Node<'t>) {
        let Some(parent) = self.parent_of(&node.byte_range()) else {
            return;
        };
        let Some(pattern) = node
            .child_by_field_name("pattern")
            .filter(|pattern| pattern.kind() == "identifier")
        else {
            return;
        };
        let name = self.text(pattern).to_owned();
        self.push(&name, DefKind::Field, node, Some(parent));
    }

    fn method(&mut self, node: Node<'t>) {
        let Some(parent) = self.parent_of(&node.byte_range()) else {
            return;
        };
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        // A class's `constructor`, written as a name or a string, makes the
        // instance it gets as `this`; a computed or a static one is a method.
        let constructor = node.kind() == "method_definition"
            && name.kind() != "computed_property_name"
            && !has_token(node, "static");
        let name = self.property_name(name);
        let index = self.push(&name, DefKind::Function, node, Some(parent));
        self.out.decls[index].def.constructor = constructor && name == "constructor";
    }

    /// A function declared, or default-exported when `default`.
    fn function(&mut self, node: Node<'t>, default: bool) {
        let name = if default {
            "default".to_owned()
        } else {
            node.child_by_field_name("name")
                .map(|name| self.property_name(name))
                .unwrap_or_default()
        };
        if name.is_empty() {
            return;
        }
        let (exported, exported_default) = export_flags(node);
        let index = self.push(&name, DefKind::Function, node, None);
        self.set_export(index, (exported || default, exported_default || default));
    }

    /// The names a `const`, `let` or `var` binds: a function for each whose
    /// value is one, a constant for each other.
    fn variables(&mut self, node: Node<'t>) {
        let flags = export_flags(node);
        for declarator in children(node) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            let Some(name) = declarator.child_by_field_name("name") else {
                continue;
            };
            if let Some(value) = declarator.child_by_field_name("value") {
                if self.is_require(value) {
                    continue;
                }
                if FUNCTION_VALUES.contains(&value.kind()) {
                    if name.kind() == "identifier" {
                        let index = self.push(self.text(name), DefKind::Function, value, None);
                        self.set_export(index, flags);
                    }
                    continue;
                }
            }
            for bound in self.binding_names(name) {
                let index = self.push(&bound, DefKind::Constant, declarator, None);
                self.set_export(index, flags);
            }
            // A constant's value is code where it is written.
            self.defs.remove(&declarator.id());
        }
    }

    /// Names for top-level declarations. Use an object property's key for
    /// the definition so the declaration can be found by its written key.
    /// Scope collection records the local name the pattern binds.
    fn binding_names(&self, node: Node<'_>) -> Vec<String> {
        match node.kind() {
            "identifier" => vec![self.text(node).to_owned()],
            "object_pattern" => children(node)
                .into_iter()
                .filter_map(|child| match child.kind() {
                    "shorthand_property_identifier_pattern" => Some(self.text(child).to_owned()),
                    "pair_pattern" => child
                        .child_by_field_name("key")
                        .map(|key| self.property_name(key)),
                    "object_assignment_pattern" => child
                        .child_by_field_name("left")
                        .map(|left| self.text(left).to_owned()),
                    _ => None,
                })
                .collect(),
            "array_pattern" => children(node)
                .into_iter()
                .filter(|child| child.kind() == "identifier")
                .map(|child| self.text(child).to_owned())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// `require('./m')`.
    fn is_require(&self, value: Node<'_>) -> bool {
        value.kind() == "call_expression"
            && value
                .child_by_field_name("function")
                .is_some_and(|f| f.kind() == "identifier" && self.text(f) == "require")
            && value
                .child_by_field_name("arguments")
                .and_then(|arguments| children(arguments).first().copied())
                .is_some_and(|argument| argument.kind() == "string")
    }

    // -------------------------------------------------------------- contents

    /// What decl `index` holds: its types, parameters, annotations and body.
    fn contents(&mut self, index: usize) -> Contents {
        let node = self.nodes[index];
        match self.out.decls[index].def.kind {
            DefKind::Function => self.function_contents(index, node),
            DefKind::Field => Contents {
                ty: node.child_by_field_name("type").map(|ty| self.ty(ty)),
                annotations: self.decorators(node),
                body: node
                    .child_by_field_name("value")
                    .map(|value| self.expr(value, Role::Plain)),
                ..Contents::default()
            },
            DefKind::Constant => Contents {
                ty: node
                    .child_by_field_name("type")
                    .map(|ty| types::unasked(self.ty(ty))),
                ..Contents::default()
            },
            DefKind::Type => self.type_contents(node),
            _ => Contents::default(),
        }
    }

    /// The decorators written on `node` itself.
    fn decorators(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let mut found = Vec::new();
        for child in children(node) {
            if child.kind() == "decorator" {
                found.extend(
                    children(child)
                        .into_iter()
                        .map(|d| self.expr(d, Role::Plain)),
                );
            }
        }
        found
    }

    /// A class's, an interface's, an enum's, a type alias's or a
    /// namespace's contents.
    fn type_contents(&mut self, node: Node<'_>) -> Contents {
        let mut contents = Contents::default();
        if let Some(generics) = node.child_by_field_name("type_parameters") {
            contents.bounds = self.generic_bounds(generics);
        }
        let line = self.line(node);
        let mut parts = Vec::new();
        match node.kind() {
            "class_declaration" | "abstract_class_declaration" | "class" => {
                contents.annotations = self.decorators(node);
                for child in children(node) {
                    if child.kind() == "class_heritage" {
                        self.heritage(child, &mut contents.bounds, &mut parts);
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.class_body(body, &mut parts);
                }
            }
            "interface_declaration" => {
                for child in children(node) {
                    if child.kind() == "extends_type_clause" {
                        contents.bounds.extend(self.types(child));
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    contents.ty = Some(types::applied("{}", self.line(body), self.types(body)));
                }
            }
            "type_alias_declaration" => {
                contents.ty = node.child_by_field_name("value").map(|ty| self.ty(ty));
            }
            "enum_declaration" => {
                if let Some(body) = node.child_by_field_name("body") {
                    parts.extend(self.enum_values(body));
                }
            }
            _ => {
                if let Some(body) = node.child_by_field_name("body") {
                    for statement in children(body) {
                        self.statement(statement, &mut parts);
                    }
                }
            }
        }
        contents.body = Some(ir::Node::new(Kind::Block, line).with(parts));
        contents
    }

    /// What a class extends, as code, and the interfaces it implements, as
    /// bounds.
    fn heritage(&mut self, node: Node<'_>, bounds: &mut Vec<ir::Type>, parts: &mut Vec<ir::Node>) {
        for clause in children(node) {
            match clause.kind() {
                "implements_clause" => bounds.extend(self.types(clause)),
                "extends_clause" => {
                    let mut cursor = clause.walk();
                    let values: Vec<Node<'_>> = clause
                        .children_by_field_name("value", &mut cursor)
                        .collect();
                    let values = values
                        .into_iter()
                        .map(|value| self.expr(value, Role::Plain))
                        .collect();
                    let mut extends =
                        ir::Node::named(Kind::Other, self.line(clause), "extends").with(values);
                    extends.ty = self.type_arguments(clause);
                    parts.push(extends);
                }
                _ => {}
            }
        }
    }

    /// The code of a class's body that is no def: decorators of its members,
    /// static blocks, index signatures.
    fn class_body(&mut self, body: Node<'_>, parts: &mut Vec<ir::Node>) {
        for member in children(body) {
            if self.defs.contains_key(&member.id()) {
                continue;
            }
            parts.push(self.member(member));
        }
    }

    /// An enum's values, each an `assign` of its member.
    fn enum_values(&mut self, body: Node<'_>) -> Vec<ir::Node> {
        let mut values = Vec::new();
        for member in children(body) {
            if member.kind() != "enum_assignment" {
                continue;
            }
            let (Some(name), Some(value)) = (
                member.child_by_field_name("name"),
                member.child_by_field_name("value"),
            ) else {
                continue;
            };
            let line = self.line(member);
            let target = ir::Node::named(Kind::Name, line, self.property_name(name));
            let value = self.expr(value, Role::Plain);
            values.push(ir::Node::new(Kind::Assign, line).with(vec![target, value]));
        }
        values
    }

    /// A function's, a method's or a default export's contents.
    fn function_contents(&mut self, index: usize, node: Node<'_>) -> Contents {
        let mut contents = Contents::default();
        let method = self.out.decls[index].parent.is_some();
        if method && !has_token(node, "static") {
            contents.params.push(ir::Param {
                name: "this".to_owned(),
                ty: None,
                receiver: true,
                passing: Some(ir::Passing::Object),
                default: None,
            });
        }
        let (params, decorators) = self.parameters(node);
        contents.params.extend(params);
        contents.annotations.extend(decorators);
        contents.ty = node
            .child_by_field_name("return_type")
            .map(|ty| self.ty(ty));
        if let Some(generics) = node.child_by_field_name("type_parameters") {
            contents.bounds = self.generic_bounds(generics);
        }
        if let Some(body) = node.child_by_field_name("body") {
            contents.body = Some(match body.kind() {
                "statement_block" => self.block(body),
                _ => self.expr(body, Role::Plain),
            });
            contents.bindings = self.bindings(body);
        }
        contents
    }

    /// A function's parameters, each with its type and default, and the
    /// decorators written on them. A parameter its constructor makes a field
    /// leaves its type and default to the field.
    fn parameters(&mut self, node: Node<'_>) -> (Vec<ir::Param>, Vec<ir::Node>) {
        let mut params = Vec::new();
        let mut decorators = Vec::new();
        if let Some(parameter) = node.child_by_field_name("parameter") {
            params.push(ir::Param {
                name: self.text(parameter).to_owned(),
                ty: None,
                receiver: false,
                passing: None,
                default: None,
            });
        }
        let Some(parameters) = node.child_by_field_name("parameters") else {
            return (params, decorators);
        };
        for parameter in children(parameters) {
            if !matches!(
                parameter.kind(),
                "required_parameter" | "optional_parameter"
            ) {
                continue;
            }
            let Some(pattern) = parameter
                .child_by_field_name("pattern")
                .or_else(|| parameter.child_by_field_name("name"))
            else {
                continue;
            };
            let name = match pattern.kind() {
                "rest_pattern" => children(pattern)
                    .first()
                    .map(|inner| self.text(*inner).to_owned())
                    .unwrap_or_default(),
                _ => self.text(pattern).to_owned(),
            };
            let field = self.defs.contains_key(&parameter.id());
            let mut ty = parameter.child_by_field_name("type").map(|ty| self.ty(ty));
            let mut default = None;
            if field {
                ty = ty.map(types::unasked);
            } else {
                decorators.extend(self.decorators(parameter));
                default = parameter
                    .child_by_field_name("value")
                    .map(|value| self.expr(value, Role::Plain));
            }
            params.push(ir::Param {
                name,
                ty,
                receiver: false,
                passing: None,
                default,
            });
        }
        (params, decorators)
    }

    /// What a function binds its locals to: every declarator of a name in
    /// its body outside the functions written in it, in the order written,
    /// with its type and its value.
    fn bindings(&mut self, body: Node<'_>) -> Vec<Binding> {
        let mut declarators = Vec::new();
        let mut stack = vec![body];
        while let Some(current) = stack.pop() {
            if current.kind() == "variable_declarator" {
                declarators.push(current);
            }
            if current.id() != body.id() && scope::is_function(current.kind()) {
                continue;
            }
            let mut next = children(current);
            next.reverse();
            stack.extend(next);
        }
        let mut bindings = Vec::new();
        for declarator in declarators {
            let Some(name) = declarator
                .child_by_field_name("name")
                .filter(|name| name.kind() == "identifier")
            else {
                continue;
            };
            let declared = declarator
                .child_by_field_name("type")
                .map(|ty| types::unasked(self.ty(ty)));
            let init = declarator
                .child_by_field_name("value")
                .map(|value| Init::Value(self.expr(value, Role::Plain)));
            bindings.push(Binding {
                name: self.text(name).to_owned(),
                declared,
                init,
            });
        }
        bindings
    }
}

/// `constructor(private items: Item[])`: a parameter that is a field.
fn is_parameter_field(node: Node<'_>) -> bool {
    has_token(node, "accessibility_modifier") || has_token(node, "readonly")
}
