//! GDScript's lowering: one script's syntax to the defs it writes, each with
//! its IR, the imports of the global names it uses, and what each function
//! binds its locals to, with no name bound.
//!
//! The script is a class, a `type` def of its module named by its
//! `class_name`, its autoload, or its file. A `var` written in a class's body
//! is a field of it, a `const` a constant, a `func` or a `signal` a function,
//! and the values of an unnamed `enum` constants. A named `enum` is a type of
//! the module with a variant for each value, and an inner `class` a type of
//! the module with members of its own.
//!
//! A member is named without `self.` inside its class: the lowering writes
//! such a name as a `field` of `local self`, as Godot reads it. So it writes
//! a name no local, member or global gives, when the class extends a script
//! of the workspace, whose members it then has. A `preload` or `load` of a
//! script in a constant, an `extends` by path, and a name `class_name` or an
//! autoload makes global, are imports of the type they name.

mod expr;
mod types;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};

use tree_sitter::Node;

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{Binding, Decl, Import, ImportKind, Init, Lowered, Scope};

use super::Project;
use super::discovery::pascal_case;

thread_local! {
    static PARSER: RefCell<tree_sitter::Parser> = RefCell::new({
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_gdscript::LANGUAGE.into())
            .expect("tree-sitter-gdscript is a linked language");
        parser
    });
}

/// The kinds of a class's body that declare a variable.
const VARIABLES: [&str; 3] = [
    "variable_statement",
    "export_variable_statement",
    "onready_variable_statement",
];

/// `file`, whose text is `source`, lowered with what `project` says of the
/// scripts it names.
pub(crate) fn lower(file: &DiscoveredFile, source: &str, project: &Project) -> Lowered {
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::GDScript,
        file.is_test,
        line_count(source),
    );
    let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(source, None)) else {
        return lowered;
    };
    let name = project.type_of(&file.rel_path).map_or_else(
        || {
            let stem = file.rel_path.rsplit('/').next().unwrap_or("");
            pascal_case(stem.strip_suffix(".gd").unwrap_or(stem))
        },
        str::to_owned,
    );
    let mut lowerer = Lowerer {
        source,
        project,
        imports: BTreeMap::new(),
        class: None,
        locals: HashSet::new(),
        out: lowered,
    };
    lowerer.script(tree.root_node(), &name);
    lowerer.out
}

/// The class whose code is being lowered.
struct Class {
    /// The names of its members, which its code names without `self.`.
    members: HashSet<String>,
    /// It extends a script of the workspace, whose members it has too.
    inherits: bool,
}

struct Lowerer<'s> {
    source: &'s str,
    project: &'s Project,
    /// By the name the file writes, the script it imports and the type that
    /// script is.
    imports: BTreeMap<String, (String, String)>,
    class: Option<Class>,
    /// The locals of the function being lowered.
    locals: HashSet<String>,
    out: Lowered,
}

/// The named children of `node` that are code, comments left out.
fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() != "comment")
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

/// Whether `node` has a `static` keyword among its children.
fn is_static(node: Node<'_>) -> bool {
    node.child_by_field_name("static").is_some()
        || children(node)
            .iter()
            .any(|child| child.kind() == "static_keyword")
}

/// GDScript has no private declarations; a leading `_` says one is meant
/// for its class alone.
fn exported(name: &str) -> bool {
    !name.starts_with('_')
}

impl<'s> Lowerer<'s> {
    fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn line(&self, node: Node<'_>) -> u32 {
        (node.start_position().row as u32).saturating_add(1)
    }

    /// The text of a string literal, without its quotes.
    fn string(&self, node: Node<'_>) -> Option<&'s str> {
        if node.kind() != "string" {
            return None;
        }
        let text = self.text(node);
        let quote = text.chars().next()?;
        text.strip_prefix(quote)?.strip_suffix(quote)
    }

    fn script(&mut self, root: Node<'_>, name: &str) {
        let items = children(root);
        for item in &items {
            self.global_uses(*item);
        }
        let index = self.push(name, DefKind::Type, root, None);
        self.out.decls[index].def.exported = true;
        self.out.decls[index].def.line = items
            .iter()
            .find(|item| item.kind() == "class_name_statement")
            .map_or(1, |item| self.line(*item));
        self.class_body(index, &items);
        self.out
            .bodies
            .push((Scope::File, ir::Node::new(Kind::Block, 1)));
        let own = self.out.path.clone();
        for (alias, (path, ty)) in std::mem::take(&mut self.imports) {
            if path == own && alias == ty {
                continue;
            }
            self.out.imports.push(Import {
                scope: Scope::File,
                path: vec![path.clone()],
                specifier: Some(path),
                kind: ImportKind::Named {
                    name: ty,
                    alias: Some(alias),
                },
                reexport: false,
            });
        }
    }

    /// Note an import for each global name `node` writes.
    fn global_uses(&mut self, node: Node<'_>) {
        for identifier in all_of(node, &["identifier"]) {
            let name = self.text(identifier);
            if self.imports.contains_key(name) {
                continue;
            }
            if let Some(path) = self.project.globals.get(name)
                && let Some(ty) = self.project.type_of(path)
            {
                self.imports
                    .insert(name.to_owned(), (path.clone(), ty.to_owned()));
            }
        }
    }

    /// The script a `preload("res://…")` or `load("res://…")` call names.
    fn loaded_script(&self, value: Node<'_>) -> Option<(String, String)> {
        if value.kind() != "call" {
            return None;
        }
        let parts = children(value);
        let callee = parts.first()?;
        if !matches!(self.text(*callee), "preload" | "load") {
            return None;
        }
        let argument = children(value.child_by_field_name("arguments")?)
            .into_iter()
            .next()?;
        let path = self.project.script(self.string(argument)?)?;
        Some((path.to_owned(), self.project.type_of(path)?.to_owned()))
    }

    fn push(&mut self, name: &str, kind: DefKind, node: Node<'_>, parent: Option<usize>) -> usize {
        let mut def = ir::Def::new(String::new(), kind, name);
        def.file = Some(self.out.path.clone());
        def.line = self.line(node);
        def.test = self.out.test;
        def.exported = exported(name);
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

    /// The members of the class whose decl is `class`, written as `items`.
    fn class_body(&mut self, class: usize, items: &[Node<'_>]) {
        let mut members = HashSet::new();
        let mut inherits = false;
        for item in items {
            match item.kind() {
                "extends_statement" => inherits |= self.extends(class, *item),
                "class_name_statement" => {
                    if let Some(extends) = item.child_by_field_name("extends") {
                        inherits |= self.extends(class, extends);
                    }
                }
                "const_statement" => {
                    let loaded = item
                        .child_by_field_name("value")
                        .and_then(|value| self.loaded_script(value));
                    if let Some(name) = item.child_by_field_name("name") {
                        let name = self.text(name).to_owned();
                        match loaded {
                            Some(script) => {
                                self.imports.insert(name, script);
                            }
                            None => {
                                members.insert(name);
                            }
                        }
                    }
                }
                "function_definition" | "constructor_definition" | "signal_statement" => {
                    if let Some(name) = item.child_by_field_name("name") {
                        members.insert(self.text(name).to_owned());
                    } else if item.kind() == "constructor_definition" {
                        members.insert("_init".to_owned());
                    }
                }
                "enum_definition" if item.child_by_field_name("name").is_none() => {
                    for value in self.enumerators(*item) {
                        members.insert(self.text(value).to_owned());
                    }
                }
                kind if VARIABLES.contains(&kind) => {
                    if let Some(name) = item.child_by_field_name("name") {
                        members.insert(self.text(name).to_owned());
                    }
                }
                _ => {}
            }
        }
        let outer = self.class.replace(Class { members, inherits });
        let mut body = Vec::new();
        for item in items {
            self.member(class, *item, &mut body);
        }
        let line = self.out.decls[class].def.line;
        self.out.decls[class].def.body = Some(ir::Node::new(Kind::Block, line).with(body));
        self.class = outer;
    }

    /// What `extends` names: a supertype of `class`, and an import when it
    /// names a script by path. Whether that is a script of the workspace.
    fn extends(&mut self, class: usize, node: Node<'_>) -> bool {
        let Some(target) = children(node).into_iter().next() else {
            return false;
        };
        let line = self.line(node);
        let ty = if let Some(res) = self.string(target) {
            let Some(path) = self.project.script(res) else {
                return false;
            };
            let Some(name) = self.project.type_of(path) else {
                return false;
            };
            let (path, name) = (path.to_owned(), name.to_owned());
            self.imports
                .entry(name.clone())
                .or_insert((path, name.clone()));
            ir::Type::new(name, line)
        } else {
            types::unasked(self.annotation(target))
        };
        let inherits = self.imports.contains_key(&ty.name)
            || self
                .out
                .decls
                .iter()
                .any(|decl| decl.def.kind == DefKind::Type && decl.name == ty.name);
        let decl = &mut self.out.decls[class];
        decl.def.bounds.push(ty.clone());
        decl.supertypes.push(ty);
        inherits
    }

    /// The values an `enum` names.
    fn enumerators<'t>(&self, node: Node<'t>) -> Vec<Node<'t>> {
        node.child_by_field_name("body")
            .map(|body| {
                children(body)
                    .into_iter()
                    .filter_map(|enumerator| enumerator.child_by_field_name("left"))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// One item of a class's body; the code it runs as the class is made
    /// goes to `body`.
    fn member(&mut self, class: usize, node: Node<'_>, body: &mut Vec<ir::Node>) {
        let kind = node.kind();
        match kind {
            "function_definition" | "constructor_definition" => self.function(class, node),
            "signal_statement" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return;
                };
                let index = self.push(self.text(name), DefKind::Function, node, Some(class));
                let params = self.parameters(node);
                self.out.decls[index].def.params = params;
            }
            "const_statement" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return;
                };
                let name = self.text(name);
                if self.imports.contains_key(name) {
                    return;
                }
                let index = self.push(name, DefKind::Constant, node, Some(class));
                let ty = node
                    .child_by_field_name("type")
                    .filter(|ty| ty.kind() == "type")
                    .map(|ty| self.annotation(ty));
                let value = node.child_by_field_name("value");
                let ty = ty.or_else(|| value.and_then(|value| self.literal_type(value)));
                let value = value.map(|value| self.code(&HashSet::new(), |this| this.expr(value)));
                let def = &mut self.out.decls[index].def;
                def.ty = ty;
                def.body = value;
            }
            "enum_definition" => self.enumeration(class, node),
            "class_definition" => self.inner_class(node),
            _ if VARIABLES.contains(&kind) => self.variable(class, node, body),
            _ => {}
        }
    }

    /// A `var` of a class: a field, whose setter and getter run in the
    /// class's body.
    fn variable(&mut self, class: usize, node: Node<'_>, body: &mut Vec<ir::Node>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let index = self.push(&name, DefKind::Field, node, Some(class));
        let value = node.child_by_field_name("value");
        let ty = node
            .child_by_field_name("type")
            .filter(|ty| ty.kind() == "type")
            .map(|ty| self.annotation(ty))
            .or_else(|| value.and_then(|value| self.literal_type(value)));
        let lowered = value.map(|value| self.code(&HashSet::new(), |this| this.expr(value)));
        let annotations = self.annotations(node);
        let def = &mut self.out.decls[index].def;
        def.ty = ty;
        def.body = lowered;
        def.annotations = annotations;
        if let Some(setget) = node.child_by_field_name("setget") {
            for accessor in children(setget) {
                let Some(code) = accessor.child_by_field_name("body") else {
                    continue;
                };
                let mut params = HashSet::new();
                let mut lets = Vec::new();
                for parameters in children(accessor)
                    .into_iter()
                    .filter(|child| child.kind() == "parameters")
                {
                    for parameter in all_of(parameters, &["identifier"]) {
                        let name = self.text(parameter);
                        params.insert(name.to_owned());
                        lets.push(ir::Node::named(Kind::Let, self.line(parameter), name));
                    }
                }
                let line = self.line(accessor);
                let block = self.code(&params, |this| this.block(code));
                lets.push(block);
                body.push(ir::Node::new(Kind::Closure, line).with(lets));
            }
        }
    }

    /// The annotations written on a declaration: `@export`, `@onready`.
    fn annotations(&self, node: Node<'_>) -> Vec<ir::Node> {
        all_of(node, &["annotation"])
            .into_iter()
            .filter(|annotation| {
                annotation
                    .parent()
                    .is_some_and(|parent| parent.kind() == "annotations")
                    && annotation
                        .parent()
                        .and_then(|parent| parent.parent())
                        .is_some_and(|owner| owner.id() == node.id())
            })
            .filter_map(|annotation| children(annotation).into_iter().next())
            .map(|name| ir::Node::named(Kind::Name, self.line(name), self.text(name)))
            .collect()
    }

    /// An `enum`: named, a type of the module with a variant for each value;
    /// unnamed, a constant of `class` for each.
    fn enumeration(&mut self, class: usize, node: Node<'_>) {
        let owner = match node.child_by_field_name("name") {
            Some(name) => {
                let index = self.push(self.text(name), DefKind::Type, node, None);
                Some(index)
            }
            None => None,
        };
        for value in self.enumerators(node) {
            let name = self.text(value);
            match owner {
                Some(owner) => {
                    self.push(name, DefKind::Variant, value, Some(owner));
                }
                None => {
                    let index = self.push(name, DefKind::Constant, value, Some(class));
                    self.out.decls[index].def.ty = Some(ir::Type::new("int", self.line(value)));
                }
            }
        }
    }

    /// An inner `class`: a type of the module, with members of its own.
    fn inner_class(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let index = self.push(self.text(name), DefKind::Type, node, None);
        let mut items = Vec::new();
        if let Some(extends) = node.child_by_field_name("extends") {
            items.push(extends);
        }
        if let Some(body) = node.child_by_field_name("body") {
            items.extend(children(body));
        }
        self.class_body(index, &items);
    }

    /// A `func` of `class`: a method that takes `self`, unless it is static.
    fn function(&mut self, class: usize, node: Node<'_>) {
        let name = node
            .child_by_field_name("name")
            .map_or("_init", |name| self.text(name));
        let index = self.push(name, DefKind::Function, node, Some(class));
        let mut params = self.parameters(node);
        if !is_static(node) {
            params.insert(
                0,
                ir::Param {
                    name: "self".to_owned(),
                    ty: None,
                    receiver: true,
                    passing: Some(ir::Passing::Object),
                    default: None,
                },
            );
        }
        let ty = node
            .child_by_field_name("return_type")
            .filter(|ty| self.text(*ty) != "void")
            .map(|ty| self.annotation(ty));
        let locals = self.function_locals(node);
        let body = node
            .child_by_field_name("body")
            .map(|body| self.code(&locals, |this| this.block(body)));
        let bindings = self.bindings(node);
        let annotations = self.annotations(node);
        let decl = &mut self.out.decls[index];
        decl.def.params = params;
        decl.def.ty = ty;
        decl.def.body = body;
        decl.def.annotations = annotations;
        decl.bindings = bindings;
    }

    /// `lower` run with `locals` as the locals its code sees.
    fn code<T>(&mut self, locals: &HashSet<String>, lower: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.locals, locals.clone());
        let lowered = lower(self);
        self.locals = outer;
        lowered
    }

    /// A function's or a signal's parameters, each with its type and default.
    fn parameters(&mut self, node: Node<'_>) -> Vec<ir::Param> {
        let Some(parameters) = node.child_by_field_name("parameters") else {
            return Vec::new();
        };
        let mut params = Vec::new();
        for parameter in children(parameters) {
            let parameter = if parameter.kind() == "variadic_parameter" {
                match children(parameter).into_iter().next() {
                    Some(inner) => inner,
                    None => continue,
                }
            } else {
                parameter
            };
            let name = match parameter.kind() {
                "identifier" => parameter,
                _ => match children(parameter)
                    .into_iter()
                    .find(|child| child.kind() == "identifier")
                {
                    Some(name) => name,
                    None => continue,
                },
            };
            let ty = parameter
                .child_by_field_name("type")
                .filter(|ty| ty.kind() == "type")
                .map(|ty| self.annotation(ty));
            let default = parameter
                .child_by_field_name("value")
                .map(|value| self.code(&HashSet::new(), |this| this.expr(value)));
            params.push(ir::Param {
                name: self.text(name).to_owned(),
                ty,
                receiver: false,
                passing: None,
                default,
            });
        }
        params
    }

    /// The names a function binds: its parameters, and each `var`, `const`,
    /// `for`, pattern and lambda parameter in its body. GDScript scopes them
    /// to a block; a function's are read as one scope, since a local named
    /// like a member hides it anyway.
    fn function_locals(&self, node: Node<'_>) -> HashSet<String> {
        let mut locals = HashSet::new();
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in children(parameters) {
                if let Some(name) = all_of(parameter, &["identifier"]).first() {
                    locals.insert(self.text(*name).to_owned());
                }
            }
        }
        let Some(body) = node.child_by_field_name("body") else {
            return locals;
        };
        for bound in all_of(
            body,
            &[
                "variable_statement",
                "const_statement",
                "for_statement",
                "pattern_binding",
                "lambda",
            ],
        ) {
            match bound.kind() {
                "variable_statement" | "const_statement" => {
                    if let Some(name) = bound.child_by_field_name("name") {
                        locals.insert(self.text(name).to_owned());
                    }
                }
                "for_statement" => {
                    if let Some(name) = bound.child_by_field_name("left") {
                        locals.insert(self.text(name).to_owned());
                    }
                }
                "pattern_binding" => {
                    for name in children(bound) {
                        locals.insert(self.text(name).to_owned());
                    }
                }
                _ => {
                    if let Some(parameters) = bound.child_by_field_name("parameters") {
                        for parameter in children(parameters) {
                            if let Some(name) = all_of(parameter, &["identifier"]).first() {
                                locals.insert(self.text(*name).to_owned());
                            }
                        }
                    }
                    if let Some(name) = bound.child_by_field_name("name") {
                        locals.insert(self.text(name).to_owned());
                    }
                }
            }
        }
        locals
    }

    /// What a function binds its locals to: each `var` in it, with its type
    /// or the type it is cast to with `as`, and its value; each typed `for`.
    fn bindings(&mut self, function: Node<'_>) -> Vec<Binding> {
        let Some(body) = function.child_by_field_name("body") else {
            return Vec::new();
        };
        let locals = self.function_locals(function);
        let mut bindings = Vec::new();
        for node in all_of(body, &["variable_statement", "for_statement"]) {
            let (name, ty, value) = if node.kind() == "for_statement" {
                (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("type"),
                    None,
                )
            } else {
                (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("type"),
                    node.child_by_field_name("value"),
                )
            };
            let Some(name) = name else { continue };
            let declared = ty
                .filter(|ty| ty.kind() == "type")
                .map(|ty| types::unasked(self.annotation(ty)))
                .or_else(|| value.and_then(|value| self.cast_type(value)));
            let init = value.map(|value| Init::Value(self.code(&locals, |this| this.expr(value))));
            bindings.push(Binding {
                name: self.text(name).to_owned(),
                declared,
                init,
            });
        }
        bindings
    }
}
