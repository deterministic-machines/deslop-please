//! Swift's lowering: one file's syntax to the defs it writes, each with its
//! IR, its imports, and what each function binds its locals to, with no name
//! bound.
//!
//! `struct`, `class`, `actor`, `enum`, and `protocol` become `DefKind::Type`
//! (with `instances = Sharing::Object` for reference types `class` and `actor`).
//! `extension` blocks become `DefKind::Impl` so methods and computed properties
//! declared in another file attach to their type. Stored properties become
//! `DefKind::Field`; computed properties become `DefKind::Function` with a
//! `self` receiver so accessors are recognized automatically.

mod expr;
mod scope;
mod types;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashSet;

use tree_sitter::Node;

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{Binding, Decl, Import, ImportKind, Init, Lowered, Scope};

use self::scope::{Scopes, condition_init_expr, is_local_property};

thread_local! {
    static PARSER: RefCell<tree_sitter::Parser> = RefCell::new({
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_swift::LANGUAGE.into())
            .expect("tree-sitter-swift is a linked language");
        parser
    });
}

/// Swift standard library free functions that never refer to workspace defs.
const BUILTINS: &[&str] = &[
    "abs",
    "assert",
    "assertionFailure",
    "debugPrint",
    "dump",
    "fatalError",
    "max",
    "min",
    "numericCast",
    "precondition",
    "preconditionFailure",
    "print",
    "readLine",
    "repeatElement",
    "sequence",
    "stride",
    "swap",
    "type",
    "unsafeBitCast",
    "withExtendedLifetime",
    "withUnsafeBytes",
    "withUnsafeMutableBytes",
    "withUnsafeMutablePointer",
    "withUnsafePointer",
    "zip",
];

/// Swift access control level for a declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Visibility {
    /// `open` or `public`: visible across targets.
    Public,
    /// `package` or `internal` (Swift's default): visible within the target.
    Internal,
    /// `fileprivate` or `private`: confined to the file / lexical scope.
    Private,
}

/// Enclosing nominal type kind when lowering its members.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerKind {
    Value,
    Object,
    Unknown,
}

/// One declarator inside a `property_declaration` (`var a: Int = 1, b: String = "x"`).
pub(super) struct PropertyEntry<'t> {
    pub pattern: Node<'t>,
    pub type_annotation: Option<Node<'t>>,
    pub value: Option<Node<'t>>,
    pub computed: Option<Node<'t>>,
    pub observers: Option<Node<'t>>,
}

/// `file`, whose text is `source`, lowered.
pub(crate) fn lower(file: &DiscoveredFile, source: &str) -> Lowered {
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::Swift,
        file.is_test,
        line_count(source),
    );
    let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(source, None)) else {
        return lowered;
    };
    let root = tree.root_node();
    let mut lowerer = Lowerer {
        source,
        scopes: Scopes::new(root, source),
        namespaces: HashSet::new(),
        out: lowered,
    };
    lowerer.file(root);
    lowerer.out
}

struct Lowerer<'s> {
    source: &'s str,
    scopes: Scopes,
    /// Module names imported by this file.
    namespaces: HashSet<String>,
    out: Lowered,
}

/// Named children of `node`, skipping comments.
pub(super) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| !matches!(child.kind(), "comment" | "multiline_comment"))
        .collect()
}

/// Walk `node` in source order, skipping nested `lambda_literal` bodies.
fn walk_outside_lambdas<'t>(node: Node<'t>, visit: &mut impl FnMut(Node<'t>)) {
    visit(node);
    for child in children(node) {
        if child.kind() != "lambda_literal" {
            walk_outside_lambdas(child, visit);
        }
    }
}

impl Lowerer<'_> {
    pub(super) fn text(&self, node: Node<'_>) -> &str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    pub(super) fn line(&self, node: Node<'_>) -> u32 {
        (node.start_position().row as u32).saturating_add(1)
    }

    fn file(&mut self, root: Node<'_>) {
        let top = children(root);
        for &child in &top {
            if child.kind() == "import_declaration" {
                self.import(child);
            }
        }
        let mut body_parts = Vec::new();
        for child in top {
            match child.kind() {
                "import_declaration" | "directive" | "shebang_line" => {}
                "class_declaration" => self.class_or_extension(child, None, false),
                "protocol_declaration" => self.protocol(child, None),
                "typealias_declaration" => self.typealias(child, None),
                "function_declaration" => self.function(child, None, None, false),
                "property_declaration" => self.top_property(child),
                _ => body_parts.push(self.expr(child)),
            }
        }
        if !body_parts.is_empty() {
            self.out
                .bodies
                .push((Scope::File, ir::Node::new(Kind::Block, 1).with(body_parts)));
        }
    }

    fn push(
        &mut self,
        name: &str,
        kind: DefKind,
        node: Node<'_>,
        parent: Option<usize>,
        visibility: Visibility,
        in_test: bool,
    ) -> usize {
        let mut def = ir::Def::new(String::new(), kind, name);
        def.file = Some(self.out.path.clone());
        def.line = self.line(node);
        def.test = self.out.test || in_test || self.has_test_attribute(node);
        def.exported = match kind {
            DefKind::Impl => false,
            // Swift's default `internal` fields are target-wide (like Rust `pub(crate)`),
            // so only `private`/`fileprivate` fields are kept inside their type.
            DefKind::Field => visibility != Visibility::Private,
            _ => visibility == Visibility::Public,
        };
        def.annotations = self.attributes(node);
        let package_visible =
            parent.is_none() && kind != DefKind::Impl && visibility != Visibility::Private;
        self.out.decls.push(Decl {
            scope: Scope::File,
            parent,
            name: name.to_owned(),
            signature: None,
            default_export: false,
            package_visible,
            trait_impl: false,
            def,
            bindings: Vec::new(),
            supertypes: Vec::new(),
            variadic: false,
        });
        self.out.decls.len() - 1
    }

    // -------------------------------------------------------------- imports

    fn import(&mut self, node: Node<'_>) {
        let Some(ident) = children(node)
            .into_iter()
            .find(|c| c.kind() == "identifier")
        else {
            return;
        };
        let segments: Vec<String> = children(ident)
            .into_iter()
            .map(|c| self.text(c).to_owned())
            .collect();
        let Some(module) = segments.first().cloned() else {
            return;
        };
        let reexport = self.has_attribute(node, "_exported");
        let specifier = Some(segments.join("."));

        if segments.len() >= 2 {
            // `import struct Core.Queue`, `import func Core.make`, etc.
            let name = segments[1].clone();
            self.out.imports.push(Import {
                scope: Scope::File,
                path: segments,
                specifier,
                kind: ImportKind::Named { name, alias: None },
                reexport,
            });
            return;
        }

        // `import Core`: brings `Core`'s exports into scope AND binds `Core` as a namespace.
        self.namespaces.insert(module.clone());
        self.out.imports.push(Import {
            scope: Scope::File,
            path: segments.clone(),
            specifier: specifier.clone(),
            kind: ImportKind::Glob,
            reexport,
        });
        self.out.imports.push(Import {
            scope: Scope::File,
            path: segments,
            specifier,
            kind: ImportKind::Namespace { alias: module },
            reexport,
        });
    }

    // ---------------------------------------------------------- declarations

    fn class_or_extension(&mut self, node: Node<'_>, parent: Option<usize>, in_test: bool) {
        let decl_kind = node
            .child_by_field_name("declaration_kind")
            .map(|k| self.text(k).to_owned())
            .unwrap_or_else(|| "class".to_owned());
        if decl_kind == "extension" {
            self.extension(node, in_test);
            return;
        }
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_owned();
        let vis = self.visibility(node);
        let bounds = self.inheritance_and_constraints(node);
        let is_test_case = in_test
            || self.has_attribute(node, "Suite")
            || bounds
                .iter()
                .any(|b| b.name.rsplit('.').next() == Some("XCTestCase"));

        let index = self.push(&name, DefKind::Type, node, parent, vis, is_test_case);
        let owner_kind = match decl_kind.as_str() {
            "class" | "actor" => {
                self.out.decls[index].def.instances = Some(ir::Sharing::Object);
                OwnerKind::Object
            }
            _ => OwnerKind::Value,
        };
        self.out.decls[index].def.bounds = bounds;

        if let Some(body) = node.child_by_field_name("body") {
            self.type_members(body, index, owner_kind, is_test_case, false);
        }
    }

    fn extension(&mut self, node: Node<'_>, in_test: bool) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let ty = self.ty(name_node);
        let inheritances: Vec<ir::Type> = children(node)
            .into_iter()
            .filter(|c| c.kind() == "inheritance_specifier")
            .map(|c| self.ty(c))
            .collect();
        let implements = inheritances.first().cloned();
        let mut bounds = self.type_parameter_bounds(node);
        if inheritances.len() > 1 {
            bounds.extend(inheritances[1..].iter().cloned());
        }

        let index = self.push("", DefKind::Impl, node, None, Visibility::Internal, in_test);
        let is_trait_impl = implements.is_some();
        let decl = &mut self.out.decls[index];
        decl.trait_impl = is_trait_impl;
        decl.def.ty = Some(ty);
        decl.def.implements = implements;
        decl.def.bounds = bounds;

        if let Some(body) = node.child_by_field_name("body") {
            // An extension may extend a value type or a reference type; leave
            // non-mutating `self` passing unset when unknown.
            self.type_members(body, index, OwnerKind::Unknown, in_test, is_trait_impl);
        }
    }

    fn protocol(&mut self, node: Node<'_>, parent: Option<usize>) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_owned();
        let vis = self.visibility(node);
        let bounds = self.inheritance_and_constraints(node);
        let index = self.push(&name, DefKind::Type, node, parent, vis, false);
        self.out.decls[index].def.bounds = bounds;

        if let Some(body) = node.child_by_field_name("body") {
            self.type_members(body, index, OwnerKind::Unknown, false, false);
        }
    }

    fn associatedtype(&mut self, node: Node<'_>, owner: usize) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_owned();
        let vis = self.visibility(node);
        let default_node = node.child_by_field_name("default_value");
        let ty = default_node.map(|v| self.ty(v));
        let mut bounds = self.type_parameter_bounds(node);
        for child in children(node) {
            if child.id() == name_node.id()
                || default_node.is_some_and(|d| d.id() == child.id())
                || matches!(child.kind(), "modifiers" | "attribute" | "type_constraints")
            {
                continue;
            }
            bounds.push(self.ty(child));
        }
        let index = self.push(&name, DefKind::Type, node, Some(owner), vis, false);
        let def = &mut self.out.decls[index].def;
        def.ty = ty;
        def.bounds = bounds;
    }

    fn typealias(&mut self, node: Node<'_>, parent: Option<usize>) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_owned();
        let vis = self.visibility(node);
        let ty = node.child_by_field_name("value").map(|v| self.ty(v));
        let bounds = self.type_parameter_bounds(node);
        let index = self.push(&name, DefKind::Type, node, parent, vis, false);
        let def = &mut self.out.decls[index].def;
        def.ty = ty;
        def.bounds = bounds;
    }

    fn type_members(
        &mut self,
        body: Node<'_>,
        owner: usize,
        owner_kind: OwnerKind,
        in_test: bool,
        trait_impl: bool,
    ) {
        for member in children(body) {
            match member.kind() {
                "property_declaration" => {
                    self.member_property(member, owner, owner_kind, in_test, trait_impl);
                }
                "function_declaration" => {
                    self.function(member, Some(owner), Some(owner_kind), in_test);
                }
                "init_declaration" => {
                    self.init_decl(member, owner, in_test);
                }
                "deinit_declaration" => {
                    self.deinit_decl(member, owner, owner_kind, in_test);
                }
                "subscript_declaration" => {
                    self.subscript_decl(member, owner, owner_kind, in_test);
                }
                "enum_entry" => {
                    self.enum_entry(member, owner, in_test);
                }
                "protocol_function_declaration" => {
                    self.protocol_function(member, owner);
                }
                "protocol_property_declaration" => {
                    self.protocol_property(member, owner);
                }
                "class_declaration" => {
                    self.class_or_extension(member, Some(owner), in_test);
                }
                "protocol_declaration" => self.protocol(member, Some(owner)),
                "typealias_declaration" => self.typealias(member, Some(owner)),
                "associatedtype_declaration" => self.associatedtype(member, owner),
                _ => {}
            }
        }
    }

    fn enum_entry(&mut self, node: Node<'_>, owner: usize, in_test: bool) {
        let mut nc = node.walk();
        let names: Vec<Node<'_>> = node.children_by_field_name("name", &mut nc).collect();
        let mut dc = node.walk();
        let payloads: Vec<Node<'_>> = node
            .children_by_field_name("data_contents", &mut dc)
            .collect();
        let mut rc = node.walk();
        let raw_values: Vec<Node<'_>> = node.children_by_field_name("raw_value", &mut rc).collect();

        for (at, &name_node) in names.iter().enumerate() {
            let start = name_node.end_byte();
            let end = names
                .get(at + 1)
                .map_or(node.end_byte(), |next| next.start_byte());
            let mut bounds = Vec::new();
            for &payload in &payloads {
                if payload.start_byte() < start || payload.start_byte() >= end {
                    continue;
                }
                for param in children(payload) {
                    if let Some(ty) = param.child_by_field_name("type") {
                        bounds.push(self.ty(ty));
                    } else if matches!(
                        param.kind(),
                        "user_type"
                            | "type_identifier"
                            | "optional_type"
                            | "array_type"
                            | "dictionary_type"
                            | "tuple_type"
                            | "function_type"
                            | "opaque_type"
                            | "existential_type"
                    ) {
                        bounds.push(self.ty(param));
                    }
                }
            }
            let raw_value = raw_values
                .iter()
                .find(|v| v.start_byte() >= start && v.start_byte() < end)
                .map(|v| self.expr(*v));
            let name = self.text(name_node).to_owned();
            let index = self.push(
                &name,
                DefKind::Variant,
                name_node,
                Some(owner),
                Visibility::Public,
                in_test,
            );
            let def = &mut self.out.decls[index].def;
            def.bounds = bounds;
            def.body = raw_value;
        }
    }

    fn top_property(&mut self, node: Node<'_>) {
        let vis = self.visibility(node);
        for entry in self.property_entries(node) {
            let ty = entry
                .type_annotation
                .map(|t| self.ty(t))
                .or_else(|| entry.value.and_then(|v| self.infer_property_type(v)));
            let mut body = entry.value.map(|v| self.expr(v));
            let names = self.pattern_names(entry.pattern);
            for (at, name) in names.into_iter().enumerate() {
                let index = self.push(&name, DefKind::Constant, node, None, vis, false);
                let def = &mut self.out.decls[index].def;
                def.ty = ty
                    .clone()
                    .map(|t| if at == 0 { t } else { types::unasked(t) });
                def.body = body.take();
            }
        }
    }

    fn member_property(
        &mut self,
        node: Node<'_>,
        owner: usize,
        owner_kind: OwnerKind,
        in_test: bool,
        trait_impl: bool,
    ) {
        let vis = self.visibility(node);
        let is_static = self.is_static(node);

        for entry in self.property_entries(node) {
            let ty = entry
                .type_annotation
                .map(|t| self.ty(t))
                .or_else(|| entry.value.and_then(|v| self.infer_property_type(v)));
            let names = self.pattern_names(entry.pattern);

            if let Some(computed_node) = entry.computed {
                // Computed property -> lowered as a method so accessors are detected.
                let body = self.computed_property_body(computed_node);
                let bindings = self.bindings(computed_node);
                let setter_param = self.setter_param(computed_node, ty.clone());
                let mut body = Some(body);
                let mut bindings = Some(bindings);
                for (at, name) in names.into_iter().enumerate() {
                    let index =
                        self.push(&name, DefKind::Function, node, Some(owner), vis, in_test);
                    let mut params = Vec::new();
                    if !is_static {
                        params.push(self.self_param(owner_kind, false));
                    }
                    if let Some(param) = &setter_param {
                        params.push(param.clone());
                    }
                    let def = &mut self.out.decls[index].def;
                    def.params = params;
                    def.ty = ty
                        .clone()
                        .map(|t| if at == 0 { t } else { types::unasked(t) });
                    def.body = body.take();
                    self.out.decls[index].bindings = bindings.take().unwrap_or_default();
                    if trait_impl {
                        self.propagate_implements(index, owner);
                    }
                }
                continue;
            }

            if is_static {
                let mut body = entry.value.map(|v| self.expr(v));
                for (at, name) in names.into_iter().enumerate() {
                    let index =
                        self.push(&name, DefKind::Constant, node, Some(owner), vis, in_test);
                    let def = &mut self.out.decls[index].def;
                    def.ty = ty
                        .clone()
                        .map(|t| if at == 0 { t } else { types::unasked(t) });
                    def.body = body.take();
                }
                continue;
            }

            // Stored instance property -> `DefKind::Field`.
            let mut init_parts = Vec::new();
            if let Some(value) = entry.value {
                init_parts.push(self.expr(value));
            }
            if let Some(observers) = entry.observers {
                for clause in children(observers) {
                    for inner in children(clause) {
                        if inner.kind() == "statements" {
                            init_parts.push(self.block(inner));
                        }
                    }
                }
            }
            let mut body = match init_parts.len() {
                0 => None,
                1 => init_parts.pop(),
                _ => Some(ir::Node::new(Kind::Block, self.line(node)).with(init_parts)),
            };

            for (at, name) in names.into_iter().enumerate() {
                let index = self.push(&name, DefKind::Field, node, Some(owner), vis, in_test);
                let def = &mut self.out.decls[index].def;
                def.ty = ty
                    .clone()
                    .map(|t| if at == 0 { t } else { types::unasked(t) });
                def.body = body.take();
            }
        }
    }

    fn setter_param(&self, computed: Node<'_>, ty: Option<ir::Type>) -> Option<ir::Param> {
        let setter = children(computed)
            .into_iter()
            .find(|c| c.kind() == "computed_setter")?;
        let name = children(setter)
            .into_iter()
            .find(|c| c.kind() == "simple_identifier")
            .map(|id| self.text(id).to_owned())
            .unwrap_or_else(|| "newValue".to_owned());
        Some(ir::Param {
            name,
            ty: ty.map(types::unasked),
            receiver: false,
            passing: None,
            default: None,
        })
    }

    fn computed_property_body(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut getter = None;
        let mut extra = Vec::new();
        for child in children(node) {
            match child.kind() {
                "statements" => return self.block(child),
                "computed_getter" => {
                    for inner in children(child) {
                        if inner.kind() == "statements" {
                            getter = Some(self.block(inner));
                        }
                    }
                }
                "computed_setter" | "computed_modify" => {
                    for inner in children(child) {
                        if inner.kind() == "statements" {
                            extra.push(self.block(inner));
                        }
                    }
                }
                _ => {}
            }
        }
        match (getter, extra.is_empty()) {
            (Some(g), true) => g,
            (Some(g), false) => {
                let mut all = vec![g];
                all.extend(extra);
                ir::Node::new(Kind::Block, line).with(all)
            }
            (None, false) => ir::Node::new(Kind::Block, line).with(extra),
            (None, true) => ir::Node::new(Kind::Block, line),
        }
    }

    fn function(
        &mut self,
        node: Node<'_>,
        parent: Option<usize>,
        owner_kind: Option<OwnerKind>,
        in_test: bool,
    ) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_owned();
        let vis = self.visibility(node);
        let index = self.push(&name, DefKind::Function, node, parent, vis, in_test);
        let mut params = Vec::new();
        if let Some(kind) = owner_kind
            && !self.is_static(node)
        {
            params.push(self.self_param(kind, self.is_mutating(node)));
        }
        params.extend(self.parameters(node));
        let return_ty = node.child_by_field_name("return_type").map(|t| self.ty(t));
        let bounds = self.type_parameter_bounds(node);
        let body_node = node.child_by_field_name("body");
        let bindings = body_node.map(|b| self.bindings(b)).unwrap_or_default();
        let body = body_node.map(|b| self.block(b));

        let decl = &mut self.out.decls[index];
        decl.def.params = params;
        decl.def.ty = return_ty;
        decl.def.bounds = bounds;
        decl.def.body = body;
        decl.bindings = bindings;
        if let Some(owner) = parent {
            self.propagate_implements(index, owner);
        }
    }

    fn init_decl(&mut self, node: Node<'_>, owner: usize, in_test: bool) {
        let vis = self.visibility(node);
        let index = self.push("init", DefKind::Function, node, Some(owner), vis, in_test);
        // Initializers construct a new value (like Rust `fn new() -> Self`): they do
        // not take an existing instance as a `receiver`, so they are never mistaken
        // for field-setter accessors.
        let params = self.parameters(node);
        let bounds = self.type_parameter_bounds(node);
        let body_node = node.child_by_field_name("body");
        let bindings = body_node.map(|b| self.bindings(b)).unwrap_or_default();
        let body = body_node.map(|b| self.block(b));

        let line = self.line(node);
        let decl = &mut self.out.decls[index];
        decl.def.params = params;
        decl.def.constructor = true;
        decl.def.ty = Some(ir::Type::new("Self", line));
        decl.def.bounds = bounds;
        decl.def.body = body;
        decl.bindings = bindings;
        self.propagate_implements(index, owner);
    }

    fn deinit_decl(&mut self, node: Node<'_>, owner: usize, owner_kind: OwnerKind, in_test: bool) {
        let index = self.push(
            "deinit",
            DefKind::Function,
            node,
            Some(owner),
            Visibility::Internal,
            in_test,
        );
        let body_node = node.child_by_field_name("body");
        let bindings = body_node.map(|b| self.bindings(b)).unwrap_or_default();
        let body = body_node.map(|b| self.block(b));
        let self_param = self.self_param(owner_kind, true);
        let decl = &mut self.out.decls[index];
        decl.def.params = vec![self_param];
        decl.def.body = body;
        decl.bindings = bindings;
    }

    fn subscript_decl(
        &mut self,
        node: Node<'_>,
        owner: usize,
        owner_kind: OwnerKind,
        in_test: bool,
    ) {
        let vis = self.visibility(node);
        let index = self.push(
            "subscript",
            DefKind::Function,
            node,
            Some(owner),
            vis,
            in_test,
        );
        let mut params = Vec::new();
        if !self.is_static(node) {
            params.push(self.self_param(owner_kind, false));
        }
        params.extend(self.parameters(node));
        let return_ty = node.child_by_field_name("return_type").map(|t| self.ty(t));
        let computed = children(node)
            .into_iter()
            .find(|c| c.kind() == "computed_property");
        if let Some(computed_node) = computed
            && let Some(param) = self.setter_param(computed_node, return_ty.clone())
        {
            params.push(param);
        }
        let bindings = computed.map(|b| self.bindings(b)).unwrap_or_default();
        let body = computed.map(|b| self.computed_property_body(b));

        let decl = &mut self.out.decls[index];
        decl.def.params = params;
        decl.def.ty = return_ty;
        decl.def.body = body;
        decl.bindings = bindings;
        self.propagate_implements(index, owner);
    }

    fn protocol_function(&mut self, node: Node<'_>, owner: usize) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_owned();
        let index = self.push(
            &name,
            DefKind::Function,
            node,
            Some(owner),
            Visibility::Public,
            false,
        );
        let mut params = Vec::new();
        if !self.is_static(node) {
            params.push(self.self_param(OwnerKind::Unknown, self.is_mutating(node)));
        }
        params.extend(self.parameters(node));
        let return_ty = node.child_by_field_name("return_type").map(|t| self.ty(t));
        let bounds = self.type_parameter_bounds(node);
        let def = &mut self.out.decls[index].def;
        def.params = params;
        def.ty = return_ty;
        def.bounds = bounds;
    }

    fn protocol_property(&mut self, node: Node<'_>, owner: usize) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node).to_owned();
        let ty = self.property_type(node);
        let index = self.push(
            &name,
            DefKind::Function,
            node,
            Some(owner),
            Visibility::Public,
            false,
        );
        let self_param =
            (!self.is_static(node)).then(|| self.self_param(OwnerKind::Unknown, false));
        let def = &mut self.out.decls[index].def;
        if let Some(param) = self_param {
            def.params.push(param);
        }
        def.ty = ty;
    }

    fn propagate_implements(&mut self, index: usize, parent: usize) {
        let block = &self.out.decls[parent];
        if !block.trait_impl {
            return;
        }
        let implements = block.def.implements.clone().map(types::unasked);
        let decl = &mut self.out.decls[index];
        decl.trait_impl = true;
        decl.def.implements = implements;
    }

    fn self_param(&self, owner_kind: OwnerKind, mutating: bool) -> ir::Param {
        let passing = match owner_kind {
            OwnerKind::Object => Some(ir::Passing::Object),
            OwnerKind::Value | OwnerKind::Unknown if mutating => Some(ir::Passing::MutableBorrow),
            OwnerKind::Value => Some(ir::Passing::Copy),
            OwnerKind::Unknown => None,
        };
        ir::Param {
            name: "self".to_owned(),
            ty: None,
            receiver: true,
            passing,
            default: None,
        }
    }

    fn parameters(&mut self, node: Node<'_>) -> Vec<ir::Param> {
        let mut params = Vec::new();
        let named = children(node);
        for (idx, &child) in named.iter().enumerate() {
            if child.kind() != "parameter" {
                continue;
            }
            let name = child
                .child_by_field_name("name")
                .map(|n| self.text(n).to_owned())
                .unwrap_or_else(|| "_".to_owned());
            let ty = child.child_by_field_name("type").map(|t| self.ty(t));
            let is_inout = self.has_inout_modifier(child);
            // Default values in tree-sitter-swift appear as sibling `default_value` field on the function.
            let default = named.get(idx + 1).and_then(|next| {
                let is_default = node
                    .children_by_field_name("default_value", &mut node.walk())
                    .any(|dv| dv.id() == next.id());
                is_default.then(|| self.expr(*next))
            });
            params.push(ir::Param {
                name,
                ty,
                receiver: false,
                passing: is_inout.then_some(ir::Passing::MutableBorrow),
                default,
            });
        }
        params
    }

    fn has_inout_modifier(&self, param: Node<'_>) -> bool {
        for child in children(param) {
            if child.kind() == "parameter_modifiers" && self.text(child).contains("inout") {
                return true;
            }
        }
        false
    }

    // ------------------------------------------------------------- helpers

    pub(super) fn property_entries<'t>(&self, node: Node<'t>) -> Vec<PropertyEntry<'t>> {
        let mut nc = node.walk();
        let patterns: Vec<Node<'t>> = node.children_by_field_name("name", &mut nc).collect();
        let mut vc = node.walk();
        let values: Vec<Node<'t>> = node.children_by_field_name("value", &mut vc).collect();
        let mut cc = node.walk();
        let computeds: Vec<Node<'t>> = node
            .children_by_field_name("computed_value", &mut cc)
            .collect();
        let all_children = children(node);
        let type_anns: Vec<Node<'t>> = all_children
            .iter()
            .copied()
            .filter(|c| c.kind() == "type_annotation")
            .collect();
        let observers: Vec<Node<'t>> = all_children
            .into_iter()
            .filter(|c| c.kind() == "willset_didset_block")
            .collect();

        patterns
            .iter()
            .enumerate()
            .map(|(at, &pattern)| {
                let start = pattern.end_byte();
                let end = patterns
                    .get(at + 1)
                    .map_or(node.end_byte(), |next| next.start_byte());
                let in_span = |n: &&Node<'t>| n.start_byte() >= start && n.start_byte() < end;
                PropertyEntry {
                    pattern,
                    type_annotation: type_anns.iter().find(in_span).copied(),
                    value: values.iter().find(in_span).copied(),
                    computed: computeds.iter().find(in_span).copied(),
                    observers: observers.iter().find(in_span).copied(),
                }
            })
            .collect()
    }

    pub(super) fn pattern_names(&self, pat: Node<'_>) -> Vec<String> {
        let mut names = Vec::new();
        self.collect_pattern_names(pat, &mut names);
        names
    }

    fn collect_pattern_names(&self, node: Node<'_>, out: &mut Vec<String>) {
        if let Some(bound) = node.child_by_field_name("bound_identifier") {
            let name = self.text(bound);
            if !name.is_empty() && name != "_" {
                out.push(name.to_owned());
            }
            return;
        }
        if node.kind() == "simple_identifier" {
            let name = self.text(node);
            if !name.is_empty() && name != "_" {
                out.push(name.to_owned());
            }
            return;
        }
        for child in children(node) {
            if matches!(
                child.kind(),
                "pattern" | "simple_identifier" | "tuple_expression"
            ) {
                self.collect_pattern_names(child, out);
            }
        }
    }

    fn property_type(&mut self, node: Node<'_>) -> Option<ir::Type> {
        for child in children(node) {
            if child.kind() == "type_annotation" {
                return Some(self.ty(child));
            }
        }
        node.child_by_field_name("value")
            .and_then(|v| self.infer_property_type(v))
    }

    fn inheritance_and_constraints(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        let mut bounds = self.type_parameter_bounds(node);
        for child in children(node) {
            if child.kind() == "inheritance_specifier" {
                bounds.push(self.ty(child));
            }
        }
        bounds
    }

    fn type_parameter_bounds(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        let mut bounds = Vec::new();
        for child in children(node) {
            match child.kind() {
                "type_parameters" => {
                    for param in children(child) {
                        if param.kind() == "type_parameter" {
                            // `T: Equatable` has constraint as child after `type_identifier`.
                            for part in children(param) {
                                if !matches!(
                                    part.kind(),
                                    "type_identifier"
                                        | "type_modifiers"
                                        | "type_parameter_modifiers"
                                        | "type_parameter_pack"
                                ) {
                                    bounds.push(self.ty(part));
                                }
                            }
                        } else if param.kind() == "type_constraints" {
                            self.collect_where_constraints(param, &mut bounds);
                        }
                    }
                }
                "type_constraints" => self.collect_where_constraints(child, &mut bounds),
                _ => {}
            }
        }
        bounds
    }

    fn collect_where_constraints(&mut self, node: Node<'_>, bounds: &mut Vec<ir::Type>) {
        for constraint in children(node) {
            if constraint.kind() == "type_constraint" {
                for inner in children(constraint) {
                    match inner.kind() {
                        "inheritance_constraint" => {
                            if let Some(ty) = inner.child_by_field_name("inherits_from") {
                                bounds.push(self.ty(ty));
                            }
                        }
                        "equality_constraint" => {
                            if let Some(ty) = inner.child_by_field_name("must_equal") {
                                bounds.push(self.ty(ty));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn visibility(&self, node: Node<'_>) -> Visibility {
        let mut found = None;
        for child in children(node) {
            if child.kind() == "modifiers" {
                for modifier in children(child) {
                    if modifier.kind() == "visibility_modifier" {
                        let text = self.text(modifier).trim();
                        if !text.contains("(set)") {
                            if text.starts_with("open") || text.starts_with("public") {
                                return Visibility::Public;
                            } else if text.starts_with("private") || text.starts_with("fileprivate")
                            {
                                found = Some(Visibility::Private);
                            } else if text.starts_with("internal") || text.starts_with("package") {
                                found = Some(Visibility::Internal);
                            }
                        }
                    }
                }
            }
        }
        found.unwrap_or(Visibility::Internal)
    }

    fn is_static(&self, node: Node<'_>) -> bool {
        for child in children(node) {
            if child.kind() == "modifiers" {
                for modifier in children(child) {
                    if modifier.kind() == "property_modifier"
                        || modifier.kind() == "member_modifier"
                    {
                        let text = self.text(modifier).trim();
                        if matches!(text, "static" | "class") {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn is_mutating(&self, node: Node<'_>) -> bool {
        for child in children(node) {
            if child.kind() == "modifiers" {
                for modifier in children(child) {
                    if modifier.kind() == "mutation_modifier"
                        && self.text(modifier).trim() == "mutating"
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn attributes(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let mut attrs = Vec::new();
        for child in children(node) {
            match child.kind() {
                "attribute" => attrs.push(self.attribute_node(child)),
                "modifiers" => {
                    for modifier in children(child) {
                        if modifier.kind() == "attribute" {
                            attrs.push(self.attribute_node(modifier));
                        }
                    }
                }
                _ => {}
            }
        }
        attrs
    }

    fn attribute_name(&self, attr: Node<'_>) -> String {
        children(attr)
            .into_iter()
            .find(|c| {
                matches!(
                    c.kind(),
                    "user_type" | "simple_identifier" | "type_identifier"
                )
            })
            .map(|c| self.text(c).to_owned())
            .unwrap_or_else(|| {
                let text = self.text(attr).trim_start_matches('@');
                text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
                    .next()
                    .unwrap_or("")
                    .to_owned()
            })
    }

    fn attribute_node(&mut self, attr: Node<'_>) -> ir::Node {
        ir::Node::named(Kind::Name, self.line(attr), self.attribute_name(attr))
    }

    fn has_attribute(&self, node: Node<'_>, name: &str) -> bool {
        let matches_attr = |attr: Node<'_>| {
            let attr_name = self.attribute_name(attr);
            attr_name == name || attr_name.rsplit('.').next() == Some(name)
        };
        for child in children(node) {
            if child.kind() == "attribute" && matches_attr(child) {
                return true;
            }
            if child.kind() == "modifiers" {
                for modifier in children(child) {
                    if modifier.kind() == "attribute" && matches_attr(modifier) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn has_test_attribute(&self, node: Node<'_>) -> bool {
        self.has_attribute(node, "Test")
    }

    // ------------------------------------------------------------- bindings

    /// Local bindings inside a function/computed property body, outside nested
    /// closures, for local variable type inference during binding.
    fn bindings(&mut self, body: Node<'_>) -> Vec<Binding> {
        let mut nodes = Vec::new();
        walk_outside_lambdas(body, &mut |node| match node.kind() {
            "property_declaration" if is_local_property(node) => nodes.push(node),
            "if_statement" | "guard_statement" | "while_statement" | "for_statement" => {
                nodes.push(node);
            }
            _ => {}
        });

        let mut bindings = Vec::new();
        for node in nodes {
            match node.kind() {
                "property_declaration" => {
                    for entry in self.property_entries(node) {
                        let declared = entry.type_annotation.map(|t| self.ty(t));
                        let init = entry.value.map(|v| Init::Value(self.expr(v)));
                        for name in self.pattern_names(entry.pattern) {
                            bindings.push(Binding {
                                name,
                                declared: declared.clone(),
                                init: init.clone(),
                            });
                        }
                    }
                }
                "for_statement" => {
                    let declared = children(node)
                        .into_iter()
                        .find(|c| c.kind() == "type_annotation")
                        .map(|t| self.ty(t));
                    let init = node
                        .child_by_field_name("collection")
                        .map(|c| Init::Value(self.expr(c)));
                    if let Some(item) = node.child_by_field_name("item") {
                        for name in self.pattern_names(item) {
                            bindings.push(Binding {
                                name,
                                declared: declared.clone(),
                                init: init.clone(),
                            });
                        }
                    }
                }
                "if_statement" | "guard_statement" | "while_statement" => {
                    // `if let x = expr`, `guard let x = expr`, or shorthand `if let x`
                    let mut bc = node.walk();
                    let bounds: Vec<Node<'_>> = node
                        .children_by_field_name("bound_identifier", &mut bc)
                        .collect();
                    let mut cc = node.walk();
                    let conds: Vec<Node<'_>> =
                        node.children_by_field_name("condition", &mut cc).collect();
                    for bound in bounds {
                        let name = self.text(bound).to_owned();
                        let init = match condition_init_expr(self.source, bound, &conds) {
                            Some(expr) => Some(Init::Value(self.expr(expr))),
                            None => Some(Init::Value(ir::Node::named(
                                Kind::Name,
                                self.line(bound),
                                &name,
                            ))),
                        };
                        bindings.push(Binding {
                            name,
                            declared: None,
                            init,
                        });
                    }
                }
                _ => {}
            }
        }
        bindings
    }
}

/// A node of `kind` named `name`, holding `children`.
pub(super) fn node(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    ir::Node::named(kind, line, name).with(children)
}
