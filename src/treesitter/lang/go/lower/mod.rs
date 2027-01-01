//! Go's lowering: one file's syntax to the defs it writes, each with its
//! IR, its imports, and what each function binds its locals to, with no name
//! bound.
//!
//! The defs come in the order a reader meets them at the top of the file:
//! each type, function, method and constant; then the fields of every
//! struct; then the methods of every interface. A method is written as an
//! `impl` block for its receiver's type holding the method, so binding puts
//! it under its type wherever in the package that is.
//!
//! What asks to be bound follows how Go names a def: a type, a call's
//! function, a selector's member, a literal's type, and an identifier read as
//! a value that no local, parameter or receiver of the code around it binds.
//! A package's name before a selector asks too, for the package; any other
//! name a selector is written on asks for nothing, and neither does a
//! builtin, a field's key in a literal, or what a `range` assigns to.

mod expr;
mod scope;
mod types;

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use tree_sitter::Node;

use crate::ir::{self, DefKind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{
    Binding, Decl, Import, ImportKind, Init, Lowered, Scope, shared, unasked,
};
use crate::treesitter::syntax::{self, all_of, children, line_of, listed};

use self::scope::Scopes;

/// Go's predeclared functions: names no def of the workspace can have.
const BUILTINS: &[&str] = &[
    "append", "cap", "clear", "close", "complex", "copy", "delete", "imag", "len", "make", "max",
    "min", "new", "panic", "print", "println", "real", "recover",
];

/// `file`, whose text is `source`, lowered.
pub(crate) fn lower(file: &DiscoveredFile, source: &str) -> Lowered {
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::Go,
        file.is_test,
        line_count(source),
    );
    let tree = syntax::parse(tree_sitter_go::LANGUAGE, source);
    let root = tree.root_node();
    let mut lowerer = Lowerer {
        source,
        scopes: Scopes::new(root, source),
        namespaces: HashSet::new(),
        receiver: None,
        members: false,
        out: lowered,
    };
    lowerer.file(root);
    lowerer.out
}

struct Lowerer<'s> {
    source: &'s str,
    scopes: Scopes,
    /// The names the file's imports give packages.
    namespaces: HashSet<String>,
    /// What the method being lowered calls its receiver.
    receiver: Option<String>,
    /// Lowering the types of a struct's or an interface's members, whose own
    /// fields and methods are defs of their own.
    members: bool,
    out: Lowered,
}

/// The children of `node` under `field`, comments left out.
fn field_children<'t>(node: Node<'t>, field: &str) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.children_by_field_name(field, &mut cursor)
        .filter(|child| child.is_named() && child.kind() != "comment")
        .collect()
}

fn exported(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// Every node under `node`, in the order they are written, but what is
/// inside a function written in place.
fn walk_outside_literals<'t>(node: Node<'t>, visit: &mut impl FnMut(Node<'t>)) {
    visit(node);
    for child in children(node) {
        if child.kind() != "func_literal" {
            walk_outside_literals(child, visit);
        }
    }
}

impl Lowerer<'_> {
    fn text(&self, node: Node<'_>) -> &str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn file(&mut self, root: Node<'_>) {
        let top = listed(root);
        for node in &top {
            if node.kind() == "import_declaration" {
                self.imports(*node);
            }
        }
        // The struct and interface types, whose members come after every
        // other def.
        let mut holders = Vec::new();
        for node in top {
            match node.kind() {
                "type_declaration" => {
                    for spec in children(node) {
                        if matches!(spec.kind(), "type_spec" | "type_alias")
                            && let Some(index) = self.type_spec(spec)
                        {
                            let ty = spec.child_by_field_name("type");
                            if ty.is_some_and(types::has_members) {
                                holders.push((index, spec));
                            }
                        }
                    }
                }
                "function_declaration" => self.function(node),
                "method_declaration" => self.method(node),
                "const_declaration" | "var_declaration" => {
                    for spec in children(node) {
                        match spec.kind() {
                            "const_spec" | "var_spec" => self.constants(spec),
                            "var_spec_list" => {
                                for inner in children(spec) {
                                    if inner.kind() == "var_spec" {
                                        self.constants(inner);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        for &(index, spec) in &holders {
            for field in all_of(spec, &["field_declaration"]) {
                let in_struct = field
                    .parent()
                    .filter(|list| list.kind() == "field_declaration_list")
                    .and_then(|list| list.parent())
                    .is_some_and(|parent| parent.kind() == "struct_type");
                if in_struct {
                    self.field(field, index);
                }
            }
        }
        for &(index, spec) in &holders {
            for method in all_of(spec, &["method_elem"]) {
                if method
                    .parent()
                    .is_some_and(|parent| parent.kind() == "interface_type")
                {
                    self.interface_method(method, index);
                }
            }
        }
    }

    fn push(&mut self, name: &str, kind: DefKind, node: Node<'_>, parent: Option<usize>) -> usize {
        let mut def = ir::Def::new(String::new(), kind, name);
        def.file = Some(self.out.path.clone());
        def.line = line_of(node);
        def.test = self.out.test;
        def.exported = kind != DefKind::Impl && exported(name);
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
        self.out.decls.len() - 1
    }

    /// A type: its type parameters' constraints, and what it is declared as
    /// when that is not a struct or an interface, are its bounds; so are the
    /// types an interface embeds.
    fn type_spec(&mut self, node: Node<'_>) -> Option<usize> {
        let name = self.text(node.child_by_field_name("name")?).to_owned();
        let index = self.push(&name, DefKind::Type, node, None);
        let declared = node.child_by_field_name("type");
        // The fields and methods written anywhere in a struct or an
        // interface are its own defs.
        self.members = declared.is_some_and(types::has_members);
        let mut bounds = self.type_parameters(node);
        if let Some(ty) = declared {
            match ty.kind() {
                "struct_type" => {}
                "interface_type" => {
                    for element in children(ty) {
                        if element.kind() == "type_elem" {
                            bounds.push(self.ty(element));
                        }
                    }
                }
                _ => bounds.push(self.ty(ty)),
            }
        }
        self.members = false;
        self.out.decls[index].def.bounds = bounds;
        Some(index)
    }

    /// The constraints of a declaration's type parameters.
    fn type_parameters(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        let Some(list) = node.child_by_field_name("type_parameters") else {
            return Vec::new();
        };
        children(list)
            .filter(|parameter| parameter.kind() == "type_parameter_declaration")
            .filter_map(|parameter| parameter.child_by_field_name("type"))
            .map(|constraint| self.ty(constraint))
            .collect()
    }

    fn function(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let index = self.push(&name, DefKind::Function, node, None);
        let bounds = self.type_parameters(node);
        self.out.decls[index].def.bounds = bounds;
        self.signature(node, index, None);
        self.body(node, index);
    }

    /// A method, as an `impl` block for its receiver's type holding it. The
    /// block names nothing: the method's receiver names the type.
    fn method(&mut self, node: Node<'_>) {
        let Some(parameter) = node
            .child_by_field_name("receiver")
            .and_then(|list| children(list).find(|child| child.kind() == "parameter_declaration"))
        else {
            return;
        };
        let (Some(receiver_type), Some(name)) = (
            parameter.child_by_field_name("type"),
            node.child_by_field_name("name"),
        ) else {
            return;
        };
        let ty = self.ty(receiver_type);
        let Some(type_name) = types::receiver_name(&ty) else {
            return;
        };
        let block = self.push(&type_name, DefKind::Impl, node, None);
        self.out.decls[block].def.ty = Some(unasked(ty.clone()));
        let name = self.text(name).to_owned();
        let index = self.push(&name, DefKind::Function, node, Some(block));
        let receiver_name = parameter
            .child_by_field_name("name")
            .map_or_else(|| "_".to_owned(), |name| self.text(name).to_owned());
        let receiver = ir::Param {
            name: receiver_name.clone(),
            passing: Some(if ty.form == Some(ir::Form::Pointer) {
                ir::Passing::Pointer
            } else {
                ir::Passing::Copy
            }),
            ty: Some(ty),
            receiver: true,
            default: None,
        };
        let saved = self.receiver.replace(receiver_name);
        self.signature(node, index, Some(receiver));
        self.body(node, index);
        self.receiver = saved;
    }

    /// A function's parameters after its `receiver`, and its results.
    fn signature(&mut self, node: Node<'_>, index: usize, receiver: Option<ir::Param>) {
        let mut params = Vec::from_iter(receiver);
        if let Some(list) = node.child_by_field_name("parameters") {
            params.extend(self.parameters(list));
        }
        let ty = node
            .child_by_field_name("result")
            .map(|result| self.results(result));
        let def = &mut self.out.decls[index].def;
        def.params = params;
        def.ty = ty;
    }

    /// A function's body, and what it binds its locals to.
    fn body(&mut self, node: Node<'_>, index: usize) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        self.out.decls[index].bindings = self.bindings(body);
        self.out.decls[index].def.body = Some(self.expr(body));
    }

    /// The parameters of a list, one for each name; one named `_` for a
    /// parameter written without a name. Names declared together share one
    /// type, which only the first asks to bind.
    fn parameters(&mut self, list: Node<'_>) -> Vec<ir::Param> {
        let mut params = Vec::new();
        for parameter in children(list) {
            if !matches!(
                parameter.kind(),
                "parameter_declaration" | "variadic_parameter_declaration"
            ) {
                continue;
            }
            let ty = parameter.child_by_field_name("type").map(|ty| {
                let ty = self.ty(ty);
                if parameter.kind() == "variadic_parameter_declaration" {
                    let mut variadic = ir::Type::new("...", ty.line);
                    variadic.args.push(ty);
                    variadic
                } else {
                    ty
                }
            });
            let names: Vec<String> = field_children(parameter, "name")
                .into_iter()
                .map(|name| self.text(name).to_owned())
                .collect();
            if names.is_empty() {
                params.push(ir::Param {
                    name: "_".to_owned(),
                    ty,
                    receiver: false,
                    passing: None,
                    default: None,
                });
                continue;
            }
            for (name, ty) in names.into_iter().zip(shared(ty)) {
                params.push(ir::Param {
                    name,
                    ty,
                    receiver: false,
                    passing: None,
                    default: None,
                });
            }
        }
        params
    }

    /// What a function returns: its one result, or a `()` with a type for
    /// each value it returns.
    fn results(&mut self, result: Node<'_>) -> ir::Type {
        if result.kind() != "parameter_list" {
            return self.ty(result);
        }
        let mut all = ir::Type::new("()", line_of(result)).formed(ir::Form::Results);
        all.args = self
            .parameters(result)
            .into_iter()
            .filter_map(|param| param.ty)
            .collect();
        all
    }

    /// A constant or a variable of the package for each name `spec`
    /// declares. They share its type, which the first asks to bind, and the
    /// first holds its value.
    fn constants(&mut self, spec: Node<'_>) {
        let ty = self.ty_at(spec, "type");
        let value = spec.child_by_field_name("value").map(|value| {
            let values = listed(value);
            match values.as_slice() {
                [one] => self.expr(*one),
                _ => self.expr(value),
            }
        });
        let mut value = value;
        for (name, ty) in field_children(spec, "name").into_iter().zip(shared(ty)) {
            let name = self.text(name).to_owned();
            let index = self.push(&name, DefKind::Constant, spec, None);
            let def = &mut self.out.decls[index].def;
            def.ty = ty;
            def.body = value.take();
        }
    }

    /// A field of the struct `owner` is, or of one written inside it, for
    /// each name it declares; an embedded field is named by its type.
    fn field(&mut self, node: Node<'_>, owner: usize) {
        self.members = true;
        let ty = self.ty_at(node, "type");
        self.members = false;
        let mut names: Vec<String> = field_children(node, "name")
            .into_iter()
            .map(|name| self.text(name).to_owned())
            .collect();
        if names.is_empty()
            && let Some(embedded) = ty.as_ref().and_then(types::receiver_name)
        {
            names.push(embedded);
        }
        for (name, ty) in names.into_iter().zip(shared(ty)) {
            let index = self.push(&name, DefKind::Field, node, Some(owner));
            self.out.decls[index].def.ty = ty;
        }
    }

    /// A method an interface declares, taking the interface's value as its
    /// receiver.
    fn interface_method(&mut self, node: Node<'_>, owner: usize) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let index = self.push(&name, DefKind::Function, node, Some(owner));
        let receiver = ir::Param {
            name: "_".to_owned(),
            ty: None,
            receiver: true,
            passing: None,
            default: None,
        };
        self.members = true;
        self.signature(node, index, Some(receiver));
        self.members = false;
    }

    // -------------------------------------------------------------- imports

    fn imports(&mut self, node: Node<'_>) {
        for child in children(node) {
            match child.kind() {
                "import_spec" => self.import_spec(child),
                "import_spec_list" => {
                    for spec in children(child) {
                        if spec.kind() == "import_spec" {
                            self.import_spec(spec);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn import_spec(&mut self, node: Node<'_>) {
        let Some(path) = node.child_by_field_name("path") else {
            return;
        };
        let specifier = match path.kind() {
            "interpreted_string_literal" => self.text(path).trim_matches('"'),
            "raw_string_literal" => self.text(path).trim_matches('`'),
            _ => return,
        }
        .to_owned();
        if specifier.is_empty() {
            return;
        }
        let kind = match node.child_by_field_name("name") {
            None => ImportKind::Namespace {
                alias: default_alias(&specifier),
            },
            Some(name) => match name.kind() {
                "dot" => ImportKind::Glob,
                "blank_identifier" => ImportKind::SideEffect,
                "package_identifier" => ImportKind::Namespace {
                    alias: self.text(name).to_owned(),
                },
                _ => return,
            },
        };
        if let ImportKind::Namespace { alias } = &kind {
            self.namespaces.insert(alias.clone());
        }
        self.out.imports.push(Import {
            scope: Scope::File,
            path: specifier
                .split('/')
                .filter(|segment| !segment.is_empty())
                .map(str::to_owned)
                .collect(),
            specifier: Some(specifier),
            kind,
            reexport: false,
        });
    }

    // ------------------------------------------------------------- bindings

    /// What the body binds its locals to, outside the functions written in
    /// it: every `:=` in the order written, then every `var`.
    fn bindings(&mut self, body: Node<'_>) -> Vec<Binding> {
        let mut short = Vec::new();
        let mut specs = Vec::new();
        walk_outside_literals(body, &mut |node| match node.kind() {
            "short_var_declaration" => short.push(node),
            "var_spec" => specs.push(node),
            _ => {}
        });
        let mut bindings = Vec::new();
        for node in short {
            let (Some(left), Some(right)) = (
                node.child_by_field_name("left"),
                node.child_by_field_name("right"),
            ) else {
                continue;
            };
            let names = listed(left);
            let values = listed(right);
            for (at, name) in names.iter().enumerate() {
                if name.kind() != "identifier" {
                    continue;
                }
                let value = if values.len() == names.len() {
                    values.get(at)
                } else if at == 0 && values.len() == 1 {
                    values.first()
                } else {
                    None
                };
                let init = value.map(|value| Init::Value(self.expr(*value)));
                bindings.push(Binding {
                    name: self.text(*name).to_owned(),
                    declared: None,
                    init,
                });
            }
        }
        for spec in specs {
            let declared = self.ty_at(spec, "type");
            let values = spec
                .child_by_field_name("value")
                .map(listed)
                .unwrap_or_default();
            for (at, name) in field_children(spec, "name").into_iter().enumerate() {
                let init = values.get(at).map(|value| Init::Value(self.expr(*value)));
                bindings.push(Binding {
                    name: self.text(name).to_owned(),
                    declared: declared.clone(),
                    init,
                });
            }
        }
        bindings
    }
}

/// The name an unaliased import gives its package: the last segment of its
/// path, before a `/v2` or later major version.
fn default_alias(specifier: &str) -> String {
    let segments: Vec<&str> = specifier
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let mut index = segments.len().saturating_sub(1);
    if index > 0 && is_major_version(segments[index]) {
        index -= 1;
    }
    segments.get(index).copied().unwrap_or(specifier).to_owned()
}

fn is_major_version(segment: &str) -> bool {
    segment
        .strip_prefix('v')
        .filter(|digits| !digits.starts_with('0'))
        .and_then(|digits| digits.parse::<u32>().ok())
        .is_some_and(|major| major >= 2)
}
