//! Rust's lowering: one file's syntax to the defs it writes, each with its
//! IR, and its inline modules, its imports, and what each def binds its
//! locals to, with no name bound.
//!
//! The file is walked once, from its items down. Each item is a def; what is
//! written in it and in no item inside it is its body. Which nodes ask to be
//! bound follows how Rust names a def: every path, type, field and struct
//! literal written where code, a type or a pattern goes, and an identifier
//! read as a value that no parameter or pattern of the def it is in binds.
//!
//! A macro's arguments are read as code when they parse as such, at the
//! lines they are written on. What `#[cfg(..)]` leaves out of the build is
//! left out here.

mod expr;
mod locals;
mod types;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashSet;

use tree_sitter::Node;

use crate::configuration::Configuration;
use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{Decl, Import, ImportKind, InlineModule, Lowered, Scope, ask};

use super::cfg::{self, CfgContext};
use super::discovery::is_test_module;
use types::path_token;

thread_local! {
    static PARSER: RefCell<tree_sitter::Parser> = RefCell::new({
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .expect("tree-sitter-rust is a linked language");
        parser
    });
}

fn parse(source: &str) -> Option<tree_sitter::Tree> {
    PARSER.with(|parser| parser.borrow_mut().parse(source, None))
}

/// `file`, whose text is `source`, lowered.
pub(crate) fn lower(file: &DiscoveredFile, source: &str, configuration: &Configuration) -> Lowered {
    let features = cfg::features_for_file(&file.abs_path, configuration);
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::Rust,
        file.is_test,
        line_count(source),
    );
    let Some(tree) = parse(source) else {
        return lowered;
    };
    let mut lowerer = Lowerer {
        source,
        context: CfgContext::new(configuration, features),
        out: lowered,
        at: At::default(),
        locals: HashSet::new(),
        offset: 0,
        line_offset: 0,
        column_offset: 0,
        in_macro: false,
        dry: false,
    };
    lowerer.file(tree.root_node());
    lowerer.out
}

/// Where the code being lowered is written.
#[derive(Debug, Clone, Copy, Default)]
struct At {
    scope: Scope,
    /// It is test code.
    test: bool,
}

struct Lowerer<'s> {
    source: &'s str,
    context: CfgContext,
    out: Lowered,
    at: At,
    /// What the def being lowered calls its locals: its parameters, and
    /// every name a pattern in it binds, wherever in it.
    locals: HashSet<String>,
    /// Where the text being parsed starts in the file.
    offset: usize,
    line_offset: u32,
    column_offset: usize,
    /// Reading a macro's arguments: nothing there is an item or an import.
    in_macro: bool,
    /// Lowering a value for a binding, not for the body: nothing found is
    /// kept but the node.
    dry: bool,
}

/// The kind of def an item of this syntax is.
fn def_kind(kind: &str) -> Option<DefKind> {
    Some(match kind {
        "struct_item" | "union_item" | "enum_item" | "trait_item" | "type_item"
        | "associated_type" => DefKind::Type,
        "impl_item" => DefKind::Impl,
        "function_item" | "function_signature_item" => DefKind::Function,
        "const_item" | "static_item" => DefKind::Constant,
        "enum_variant" => DefKind::Variant,
        "field_declaration" => DefKind::Field,
        _ => return None,
    })
}

impl Lowerer<'_> {
    fn text(&self, node: Node<'_>) -> &str {
        let range = node.byte_range();
        self.source
            .get(self.offset + range.start..self.offset + range.end)
            .unwrap_or("")
    }

    fn line(&self, node: Node<'_>) -> u32 {
        (node.start_position().row as u32)
            .saturating_add(1)
            .saturating_add(self.line_offset)
    }

    fn column(&self, node: Node<'_>) -> Option<u32> {
        if node.is_missing() {
            return None;
        }
        let start = node.start_position();
        let offset = if start.row == 0 {
            self.column_offset
        } else {
            0
        };
        u32::try_from(start.column + offset + 1).ok()
    }

    fn named_node(
        &self,
        kind: Kind,
        syntax: Node<'_>,
        token: Option<Node<'_>>,
        name: &str,
    ) -> ir::Node {
        let mut node = ir::Node::named(kind, self.line(token.unwrap_or(syntax)), name);
        node.column = token.and_then(|token| self.column(token));
        node
    }

    fn bytes(&self) -> &[u8] {
        self.source.as_bytes()
    }

    /// Whether `#[cfg(..)]` on `node` leaves it in the build.
    fn built(&self, node: Node<'_>) -> bool {
        let attributes = cfg::attributes_of(node, self.bytes());
        cfg::of_attrs(&attributes, &self.context).built()
    }

    /// Whether `node` is test code by its own attributes or, for a module,
    /// its name.
    fn marked_test(&self, node: Node<'_>, name: Option<&str>) -> bool {
        let attributes = cfg::attributes_of(node, self.bytes());
        name.is_some_and(is_test_module) || cfg::marks_test(&attributes, &self.context)
    }

    /// The named children of `node` that are code: comments and attributes
    /// left out, and so is what `#[cfg(..)]` leaves out of the build.
    fn children<'t>(&self, node: Node<'t>) -> Vec<Node<'t>> {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .filter(|child| {
                !matches!(
                    child.kind(),
                    "line_comment" | "block_comment" | "attribute_item"
                )
            })
            .filter(|child| self.in_macro || self.built(*child))
            .collect()
    }

    fn file(&mut self, root: Node<'_>) {
        let inner = cfg::inner_attributes_of(root, self.bytes());
        if !cfg::of_attrs(&inner, &self.context).built() {
            return;
        }
        if cfg::marks_test(&inner, &self.context) {
            self.out.test = true;
            self.at.test = true;
        }
        let mut body = Vec::new();
        self.items(root, None, &mut body);
        if !body.is_empty() {
            let block = ir::Node::new(Kind::Block, 1).with(body);
            self.out.bodies.push((Scope::File, block));
        }
    }

    /// The items of a file, a module, a block of declarations or a trait,
    /// each a def under `parent`, and what is written among them outside any
    /// into `body`.
    fn items(&mut self, list: Node<'_>, parent: Option<usize>, body: &mut Vec<ir::Node>) {
        for child in self.children(list) {
            match child.kind() {
                "mod_item" => self.module(child),
                "use_declaration" => self.import(child),
                "foreign_mod_item" => {
                    if let Some(list) = child.child_by_field_name("body") {
                        self.items(list, None, body);
                    }
                }
                "extern_crate_declaration"
                | "macro_definition"
                | "inner_attribute_item"
                | "empty_statement" => {}
                kind if def_kind(kind).is_some() => {
                    self.decl(child, parent);
                }
                _ => body.push(self.expr(child)),
            }
        }
    }

    /// An inline module and what is written in it. `mod foo;` is discovered
    /// from the files instead.
    fn module(&mut self, node: Node<'_>) {
        let (Some(list), Some(name)) = (
            node.child_by_field_name("body"),
            node.child_by_field_name("name"),
        ) else {
            return;
        };
        let inner = cfg::inner_attributes_of(list, self.bytes());
        if !cfg::of_attrs(&inner, &self.context).built() {
            return;
        }
        let name = self.text(name).to_owned();
        let test = self.at.test
            || self.marked_test(node, Some(&name))
            || cfg::marks_test(&inner, &self.context);
        let index = self.out.inline_modules.len();
        self.out.inline_modules.push(InlineModule {
            parent: self.at.scope,
            name,
            test,
            line: self.line(node),
        });
        let saved = self.at;
        self.at = At {
            scope: Scope::Inline(index),
            test,
        };
        let mut body = Vec::new();
        self.items(list, None, &mut body);
        self.at = saved;
        if !body.is_empty() {
            let block = ir::Node::new(Kind::Block, self.line(list)).with(body);
            self.out.bodies.push((Scope::Inline(index), block));
        }
    }

    /// The def `node` writes, under `parent`: its index among the file's.
    fn decl(&mut self, node: Node<'_>, parent: Option<usize>) -> Option<usize> {
        let kind = def_kind(node.kind())?;
        let token = node.child_by_field_name("name");
        let name = match token {
            Some(name) => self.text(name).to_owned(),
            None if kind == DefKind::Impl => String::new(),
            None => return None,
        };
        let test = self.at.test || self.marked_test(node, None);
        let mut def = ir::Def::new(String::new(), kind, name.clone());
        def.file = Some(self.out.path.clone());
        def.line = self.line(token.unwrap_or(node));
        def.column = token.and_then(|token| self.column(token));
        def.test = test;
        def.exported = kind == DefKind::Variant || has_visibility(node);
        def.annotations = self.annotations(node);
        let index = self.out.decls.len();
        self.out.decls.push(Decl {
            scope: self.at.scope,
            parent,
            name,
            default_export: false,
            trait_impl: false,
            def,
            bindings: Vec::new(),
        });
        let saved = self.at;
        self.at.test = test;
        // An `impl` block holds no code of its own: what its header names is
        // named by the code around it.
        let saved_locals = (kind != DefKind::Impl).then(|| {
            let (locals, bindings) = self.scan_locals(node);
            self.out.decls[index].bindings = bindings;
            std::mem::replace(&mut self.locals, locals)
        });
        self.fill(node, index, parent);
        if let Some(locals) = saved_locals {
            self.locals = locals;
        }
        self.at = saved;
        Some(index)
    }

    /// What each kind of def says beyond its name.
    fn fill(&mut self, node: Node<'_>, index: usize, parent: Option<usize>) {
        let bounds = self.bounds(node);
        self.out.decls[index].def.bounds = bounds;
        match node.kind() {
            "function_item" | "function_signature_item" => {
                let params = self.params(node);
                let ty = node
                    .child_by_field_name("return_type")
                    .map(|ty| self.ty(ty));
                let body = node.child_by_field_name("body").map(|body| self.expr(body));
                let decl = &mut self.out.decls[index];
                decl.def.params = params;
                decl.def.ty = ty;
                decl.def.body = body;
                self.implements_of(index, parent);
            }
            "struct_item" | "union_item" => {
                if let Some(body) = node.child_by_field_name("body") {
                    self.fields(body, index);
                }
            }
            "enum_item" => {
                if let Some(list) = node.child_by_field_name("body") {
                    for variant in self.children(list) {
                        if variant.kind() == "enum_variant" {
                            self.decl(variant, Some(index));
                        }
                    }
                }
            }
            "enum_variant" => {
                if let Some(body) = node.child_by_field_name("body") {
                    self.fields(body, index);
                }
                let value = node
                    .child_by_field_name("value")
                    .map(|value| self.expr(value));
                self.out.decls[index].def.body = value;
            }
            "trait_item" => self.declarations(node, index),
            "impl_item" => {
                let ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
                let implements = node.child_by_field_name("trait").map(|ty| self.ty(ty));
                let decl = &mut self.out.decls[index];
                decl.trait_impl = implements.is_some();
                decl.def.ty = ty;
                decl.def.implements = implements;
                self.declarations(node, index);
            }
            "type_item" | "associated_type" | "const_item" | "static_item"
            | "field_declaration" => {
                let ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
                let value = node
                    .child_by_field_name("value")
                    .map(|value| self.expr(value));
                let decl = &mut self.out.decls[index];
                decl.def.ty = ty;
                decl.def.body = value;
                self.implements_of(index, parent);
            }
            _ => {}
        }
    }

    /// A def of an `impl` block of a trait is written to satisfy the trait.
    /// Its own copy names nothing: the block's names it once.
    fn implements_of(&mut self, index: usize, parent: Option<usize>) {
        let Some(parent) = parent else { return };
        let block = &self.out.decls[parent];
        if !block.trait_impl {
            return;
        }
        let implements = block.def.implements.clone().map(unasked);
        let decl = &mut self.out.decls[index];
        decl.trait_impl = true;
        decl.def.implements = implements;
    }

    /// The items of a trait or an `impl` block, and what is written among
    /// them outside any, as the def's body.
    fn declarations(&mut self, node: Node<'_>, index: usize) {
        let Some(list) = node.child_by_field_name("body") else {
            return;
        };
        let mut body = Vec::new();
        self.items(list, Some(index), &mut body);
        if !body.is_empty() {
            let block = ir::Node::new(Kind::Block, self.line(list)).with(body);
            self.out.decls[index].def.body = Some(block);
        }
    }

    /// The fields of a struct, a union or a variant.
    fn fields(&mut self, body: Node<'_>, owner: usize) {
        match body.kind() {
            "field_declaration_list" => {
                for field in self.children(body) {
                    if field.kind() == "field_declaration" {
                        self.decl(field, Some(owner));
                    }
                }
            }
            "ordered_field_declaration_list" => self.tuple_fields(body, owner),
            _ => {}
        }
    }

    /// The fields of a tuple struct or variant: the types of an ordered
    /// list, each named by its place, with visibility between them.
    fn tuple_fields(&mut self, list: Node<'_>, owner: usize) {
        let mut cursor = list.walk();
        let children: Vec<Node<'_>> = list.named_children(&mut cursor).collect();
        let mut index = 0usize;
        let mut exported = false;
        for child in children {
            match child.kind() {
                "attribute_item" | "line_comment" | "block_comment" => continue,
                "visibility_modifier" => {
                    exported = true;
                    continue;
                }
                _ => {}
            }
            let mut def = ir::Def::new(String::new(), DefKind::Field, index.to_string());
            def.file = Some(self.out.path.clone());
            def.line = self.line(child);
            def.test = self.at.test;
            def.exported = exported;
            def.ty = Some(self.ty(child));
            self.out.decls.push(Decl {
                scope: self.at.scope,
                parent: Some(owner),
                name: index.to_string(),
                default_export: false,
                trait_impl: false,
                def,
                bindings: Vec::new(),
            });
            index += 1;
            exported = false;
        }
    }

    /// A function's parameters, its receiver first.
    fn params(&self, node: Node<'_>) -> Vec<ir::Param> {
        let Some(parameters) = node.child_by_field_name("parameters") else {
            return Vec::new();
        };
        let mut params = Vec::new();
        let mut cursor = parameters.walk();
        for child in parameters.named_children(&mut cursor) {
            match child.kind() {
                "self_parameter" => {
                    let ty = self.self_type(child);
                    params.push(ir::Param {
                        name: "self".to_owned(),
                        passing: Some(self_passing(Some(&ty))),
                        ty: Some(ty),
                        receiver: true,
                        default: None,
                    });
                }
                "parameter" => {
                    let name = child
                        .child_by_field_name("pattern")
                        .map(|pattern| self.pattern_name(pattern))
                        .unwrap_or_default();
                    let ty = child.child_by_field_name("type").map(|ty| self.ty(ty));
                    params.push(ir::Param {
                        receiver: name == "self",
                        passing: (name == "self").then(|| self_passing(ty.as_ref())),
                        default: None,
                        name,
                        ty,
                    });
                }
                _ => {}
            }
        }
        params
    }

    /// `&self` as `&Self`, `&'a mut self` as `&mut 'a Self`, `self` as `Self`.
    fn self_type(&self, node: Node<'_>) -> ir::Type {
        let line = self.line(node);
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        let reference = children.iter().any(|child| child.kind() == "&");
        let mutable = children
            .iter()
            .any(|child| child.kind() == "mutable_specifier");
        let this = ir::Type::new("Self", line);
        if !reference {
            return this;
        }
        let mut ty = ir::Type::new(if mutable { "&mut" } else { "&" }, line).formed(if mutable {
            ir::Form::MutableReference
        } else {
            ir::Form::Reference
        });
        ty.args.extend(
            children
                .iter()
                .filter(|child| child.kind() == "lifetime")
                .map(|lifetime| {
                    ir::Type::new(self.text(*lifetime), line).formed(ir::Form::Lifetime)
                }),
        );
        ty.args.push(this);
        ty
    }

    /// The name a parameter's pattern binds; the pattern's text when it binds
    /// more than a name.
    fn pattern_name(&self, node: Node<'_>) -> String {
        match node.kind() {
            "identifier" | "self" | "metavariable" => self.text(node).to_owned(),
            "mut_pattern" | "ref_pattern" | "captured_pattern" | "reference_pattern" => {
                let mut cursor = node.walk();
                let inner = node.named_children(&mut cursor).next();
                inner.map_or_else(
                    || self.text(node).trim().to_owned(),
                    |inner| self.pattern_name(inner),
                )
            }
            _ => self.text(node).trim().to_owned(),
        }
    }

    /// The attributes written on `node`, each a node: `#[tokio::test]` is a
    /// `name`, `#[serde(rename = "id")]` a `call` of its path with each of
    /// its arguments as written. A visibility with a path is one too.
    fn annotations(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let mut annotations = Vec::new();
        let mut sibling = node.prev_named_sibling();
        while let Some(current) = sibling {
            match current.kind() {
                "attribute_item" => {
                    if let Some(attribute) = current.named_child(0) {
                        annotations.push(self.attribute(attribute));
                    }
                }
                "line_comment" | "block_comment" => {}
                _ => break,
            }
            sibling = current.prev_named_sibling();
        }
        annotations.reverse();
        let mut cursor = node.walk();
        let visibility = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "visibility_modifier");
        if let Some(visibility) = visibility {
            let mut cursor = visibility.walk();
            let found: Vec<Node<'_>> = visibility
                .named_children(&mut cursor)
                .filter(|child| child.kind() == "scoped_identifier")
                .collect();
            let paths: Vec<ir::Node> = found
                .into_iter()
                .map(|path| self.path_name(path, true))
                .collect();
            if !paths.is_empty() {
                annotations
                    .push(ir::Node::named(Kind::Other, self.line(visibility), "pub").with(paths));
            }
        }
        annotations
    }

    fn attribute(&self, attribute: Node<'_>) -> ir::Node {
        let line = self.line(attribute);
        let path = attribute.named_child(0);
        let name = path.map(|path| self.text(path)).unwrap_or_default();
        let mut callee = self.named_node(Kind::Name, attribute, path.and_then(path_token), name);
        if path.is_some_and(|path| path.kind() == "scoped_identifier") {
            callee.symbol = ask();
        }
        let Some(parsed) = cfg::Attr::parse(self.text(attribute)) else {
            return callee;
        };
        if let Some(arguments) = parsed.args {
            let arguments = arguments
                .split(',')
                .map(str::trim)
                .filter(|argument| !argument.is_empty())
                .map(|argument| ir::Node::named(Kind::Other, line, argument));
            return ir::Node::new(Kind::Call, line)
                .with(std::iter::once(callee).chain(arguments).collect());
        }
        if let Some(value) = parsed.value {
            let value = ir::Node::named(Kind::Lit, line, value);
            return ir::Node::named(Kind::Other, line, "=").with(vec![callee, value]);
        }
        callee
    }

    // -------------------------------------------------------------- imports

    fn import(&mut self, node: Node<'_>) {
        if self.dry || self.in_macro {
            return;
        }
        let Some(argument) = node.child_by_field_name("argument") else {
            return;
        };
        let reexport = has_visibility(node);
        self.flatten_use(argument, Vec::new(), reexport);
    }

    fn flatten_use(&mut self, clause: Node<'_>, prefix: Vec<String>, reexport: bool) {
        match clause.kind() {
            "use_list" => {
                let mut cursor = clause.walk();
                let children: Vec<Node<'_>> = clause.named_children(&mut cursor).collect();
                for child in children {
                    self.flatten_use(child, prefix.clone(), reexport);
                }
            }
            "scoped_use_list" => {
                let mut path = prefix;
                if let Some(node) = clause.child_by_field_name("path") {
                    path.extend(self.expr_path(node));
                }
                if let Some(list) = clause.child_by_field_name("list") {
                    self.flatten_use(list, path, reexport);
                }
            }
            "use_as_clause" => {
                let (Some(node), Some(alias)) = (
                    clause.child_by_field_name("path"),
                    clause.child_by_field_name("alias"),
                ) else {
                    return;
                };
                let mut path = prefix;
                path.extend(self.expr_path(node));
                let alias = self.text(alias).to_owned();
                let leaf = path.last().cloned().unwrap_or_default();
                let kind = if leaf == "self" {
                    path.pop();
                    ImportKind::Namespace { alias }
                } else {
                    ImportKind::Named {
                        name: leaf,
                        alias: Some(alias),
                    }
                };
                self.push_import(path, kind, reexport);
            }
            "use_wildcard" => {
                let mut path = prefix;
                if let Some(node) = clause.named_child(0) {
                    path.extend(self.expr_path(node));
                }
                self.push_import(path, ImportKind::Glob, reexport);
            }
            "identifier"
            | "self"
            | "super"
            | "crate"
            | "scoped_identifier"
            | "scoped_type_identifier" => {
                let mut path = prefix;
                path.extend(self.expr_path(clause));
                let leaf = path.last().cloned().unwrap_or_default();
                let alias = if leaf == "self" {
                    path.pop();
                    path.last().cloned().unwrap_or_default()
                } else {
                    leaf
                };
                self.push_import(path, ImportKind::Namespace { alias }, reexport);
            }
            _ => {}
        }
    }

    fn push_import(&mut self, path: Vec<String>, kind: ImportKind, reexport: bool) {
        if path.is_empty() {
            return;
        }
        self.out.imports.push(Import {
            scope: self.at.scope,
            path,
            specifier: None,
            kind,
            reexport,
        });
    }
}

/// Whether `node` is written with a visibility: `pub`, `pub(crate)`.
fn has_visibility(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .any(|child| child.kind() == "visibility_modifier")
}

/// `ty` asking for no symbol anywhere in it.
fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}

fn self_passing(ty: Option<&ir::Type>) -> ir::Passing {
    match ty.and_then(|ty| ty.form) {
        Some(ir::Form::Reference) => ir::Passing::SharedBorrow,
        Some(ir::Form::MutableReference) => ir::Passing::MutableBorrow,
        _ => ir::Passing::Owned,
    }
}
