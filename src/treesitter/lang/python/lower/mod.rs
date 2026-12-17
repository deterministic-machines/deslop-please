//! Python's lowering: one file's syntax to the defs it writes, each with its
//! IR, its imports, and what each function binds its locals to, with no name
//! bound.
//!
//! A `class` or a `def` written directly in a module or in a class's body is
//! a def; one written anywhere else is code where it is written. A name
//! assigned outside every `def` and `class` is a constant of the module, and
//! one assigned in a class's body, outside its methods, a field of the class,
//! the first time it is. So is each `self.x` a method assigns. Record
//! classes and functions first so members have owners, then fields declared
//! in the class body before fields inferred from method assignments.
//!
//! A field's type is what it is annotated with; failing that, the type of
//! the parameter it is assigned from, or the type its first value is a
//! literal or a call of a class or a collection of; such a type asks for no
//! symbol, since the code that writes it names it already. A method with no
//! annotation of what it returns, that writes no field and returns one field
//! of `self` once, returns that field's type.

mod expr;
mod scope;
mod types;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{Binding, Decl, Import, ImportKind, Init, Lowered, Scope};

use self::scope::Scopes;

thread_local! {
    static PARSER: RefCell<tree_sitter::Parser> = RefCell::new({
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .expect("tree-sitter-python is a linked language");
        parser
    });
}

/// `file`, whose text is `source`, lowered.
pub(crate) fn lower(file: &DiscoveredFile, source: &str) -> Lowered {
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::Python,
        file.is_test,
        line_count(source),
    );
    let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(source, None)) else {
        return lowered;
    };
    let root = tree.root_node();
    let mut imported = HashSet::new();
    for node in all_of(root, &["import_statement", "import_from_statement"]) {
        imported.extend(bound_by_import(node, source));
    }
    let mut lowerer = Lowerer {
        source,
        scopes: Scopes::new(source, imported.clone()),
        imported,
        defs: HashMap::new(),
        consumed: HashSet::new(),
        fields: HashMap::new(),
        out: lowered,
    };
    lowerer.file(root);
    lowerer.out
}

struct Lowerer<'s> {
    source: &'s str,
    scopes: Scopes<'s>,
    /// The names the file's imports bind.
    imported: HashSet<String>,
    /// The decl each `class` and `def` that is a def is, by its node.
    defs: HashMap<usize, usize>,
    /// The assignments that made a constant or a field, by their node.
    consumed: HashSet<usize>,
    /// Each field, by its class's decl and its name.
    fields: HashMap<(usize, String), usize>,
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

/// The names an import statement binds.
fn bound_by_import(node: Node<'_>, source: &str) -> Vec<String> {
    let text = |node: Node<'_>| source.get(node.byte_range()).unwrap_or("").to_owned();
    let mut cursor = node.walk();
    let names: Vec<Node<'_>> = node.children_by_field_name("name", &mut cursor).collect();
    let mut bound = Vec::new();
    for name in names {
        match name.kind() {
            "dotted_name" if node.kind() == "import_statement" => {
                if let Some(first) = children(name).first() {
                    bound.push(text(*first));
                }
            }
            "dotted_name" => bound.push(text(name)),
            "aliased_import" => {
                if let Some(alias) = name.child_by_field_name("alias") {
                    bound.push(text(alias));
                }
            }
            _ => {}
        }
    }
    bound
}

/// The `module` or `class_definition` `node` is written directly in,
/// through its decorators.
fn scope_owner(node: Node<'_>) -> Option<Node<'_>> {
    let mut current = node;
    loop {
        let parent = current.parent()?;
        match parent.kind() {
            "decorated_definition" => current = parent,
            "module" => return Some(parent),
            "block" => {
                let owner = parent.parent()?;
                return matches!(owner.kind(), "module" | "class_definition").then_some(owner);
            }
            _ => return None,
        }
    }
}

/// The decorators written on a `def` or a `class`, in order.
fn decorators(node: Node<'_>) -> Vec<Node<'_>> {
    node.parent()
        .filter(|parent| parent.kind() == "decorated_definition")
        .map(|parent| {
            children(parent)
                .into_iter()
                .filter(|child| child.kind() == "decorator")
                .filter_map(|decorator| children(decorator).into_iter().next())
                .collect()
        })
        .unwrap_or_default()
}

impl<'s> Lowerer<'s> {
    fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn line(&self, node: Node<'_>) -> u32 {
        (node.start_position().row as u32).saturating_add(1)
    }

    fn file(&mut self, root: Node<'_>) {
        let classes: Vec<Node<'_>> = all_of(root, &["class_definition"])
            .into_iter()
            .filter(|node| scope_owner(*node).is_some())
            .collect();
        for &class in &classes {
            self.class(class);
        }
        for function in all_of(root, &["function_definition"]) {
            self.function(function);
        }
        let reexport = self.out.path.rsplit('/').next() == Some("__init__.py");
        for node in all_of(root, &["import_statement", "import_from_statement"]) {
            let at_top = self.holder(node).is_none();
            self.import(node, reexport && at_top);
        }
        let mut self_fields = Vec::new();
        for node in all_of(root, &["assignment"]) {
            self.assignment(node, &mut self_fields);
        }
        for (class, name, ty) in self_fields {
            self.field(class, &name, ty, None);
        }
        for &class in &classes {
            let index = self.defs[&class.id()];
            let mut parts = Vec::new();
            if let Some(superclasses) = class.child_by_field_name("superclasses") {
                for argument in children(superclasses) {
                    if matches!(
                        argument.kind(),
                        "identifier" | "attribute" | "subscript" | "generic_type"
                    ) {
                        let bound = self.annotation(argument);
                        self.out.decls[index].def.bounds.push(bound);
                    } else {
                        parts.push(self.expr(argument));
                    }
                }
            }
            if let Some(body) = class.child_by_field_name("body") {
                for statement in children(body) {
                    self.statement(statement, &mut parts);
                }
            }
            let line = self.line(class);
            self.out.decls[index].def.body = Some(ir::Node::new(Kind::Block, line).with(parts));
        }
        for index in 0..self.out.decls.len() {
            self.returned_field(index);
        }
        let mut parts = Vec::new();
        for statement in children(root) {
            self.statement(statement, &mut parts);
        }
        self.out
            .bodies
            .push((Scope::File, ir::Node::new(Kind::Block, 1).with(parts)));
    }

    fn push(&mut self, name: &str, kind: DefKind, node: Node<'_>, parent: Option<usize>) -> usize {
        let mut def = ir::Def::new(String::new(), kind, name);
        def.file = Some(self.out.path.clone());
        def.line = self.line(node);
        def.test = self.out.test;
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

    /// The `class` or `def` that is a def and holds `node` most closely.
    fn holder(&self, node: Node<'_>) -> Option<usize> {
        let mut current = node.parent();
        while let Some(parent) = current {
            if let Some(&index) = self.defs.get(&parent.id()) {
                return Some(index);
            }
            current = parent.parent();
        }
        None
    }

    /// A class: its name, the class it is written in, and its decorators.
    fn class(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let parent = self.holder(node);
        let index = self.push(&name, DefKind::Type, node, parent);
        self.defs.insert(node.id(), index);
        // Python has no private declarations: `from mod import _foo` is legal.
        self.out.decls[index].def.exported = true;
        let annotations = decorators(node)
            .into_iter()
            .map(|decorator| self.expr(decorator))
            .collect();
        self.out.decls[index].def.annotations = annotations;
    }

    /// A function written in a module or a class's body.
    fn function(&mut self, node: Node<'_>) {
        let parent = match scope_owner(node) {
            Some(owner) if owner.kind() == "module" => None,
            Some(owner) => match self.defs.get(&owner.id()) {
                Some(&class) => Some(class),
                None => return,
            },
            None => return,
        };
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name).to_owned();
        let decorated = decorators(node);
        let binds_self = !decorated.iter().any(|decorator| {
            let text = self.text(*decorator);
            let last = text.rsplit('.').next().unwrap_or(text).trim();
            matches!(last, "staticmethod" | "classmethod")
        });
        let index = self.push(&name, DefKind::Function, node, parent);
        self.defs.insert(node.id(), index);
        let mut params = self.parameters(node);
        if parent.is_some()
            && binds_self
            && let Some(first) = params.first_mut()
            && first.name == "self"
        {
            first.receiver = true;
            first.passing = Some(ir::Passing::Object);
        }
        let annotations = decorated
            .into_iter()
            .map(|decorator| self.expr(decorator))
            .collect();
        let ty = node
            .child_by_field_name("return_type")
            .map(|ty| self.annotation(ty));
        let body = node
            .child_by_field_name("body")
            .map(|body| self.block(body));
        let bindings = self.bindings(node);
        let decl = &mut self.out.decls[index];
        decl.def.exported = parent.is_none();
        // `__init__` fills the instance it gets as `self`; it makes no
        // method that works on the fields.
        decl.def.constructor =
            name == "__init__" && params.first().is_some_and(|param| param.receiver);
        decl.def.params = params;
        decl.def.annotations = annotations;
        decl.def.ty = ty;
        decl.def.body = body;
        decl.bindings = bindings;
    }

    /// A function's parameters, each with its annotation and default.
    fn parameters(&mut self, node: Node<'_>) -> Vec<ir::Param> {
        let Some(parameters) = node.child_by_field_name("parameters") else {
            return Vec::new();
        };
        let mut params = Vec::new();
        for parameter in children(parameters) {
            let (name, ty, default) = match parameter.kind() {
                "identifier" => (Some(parameter), None, None),
                "typed_parameter" => {
                    let first = children(parameter).into_iter().next().and_then(|first| {
                        if matches!(
                            first.kind(),
                            "list_splat_pattern" | "dictionary_splat_pattern"
                        ) {
                            children(first).into_iter().next()
                        } else {
                            Some(first)
                        }
                    });
                    (first, parameter.child_by_field_name("type"), None)
                }
                "default_parameter" => (
                    parameter.child_by_field_name("name"),
                    None,
                    parameter.child_by_field_name("value"),
                ),
                "typed_default_parameter" => (
                    parameter.child_by_field_name("name"),
                    parameter.child_by_field_name("type"),
                    parameter.child_by_field_name("value"),
                ),
                "list_splat_pattern" | "dictionary_splat_pattern" => {
                    (children(parameter).into_iter().next(), None, None)
                }
                _ => continue,
            };
            let Some(name) = name else { continue };
            let name = self.text(name).to_owned();
            if name.is_empty() {
                continue;
            }
            params.push(ir::Param {
                name,
                ty: ty.map(|ty| self.annotation(ty)),
                receiver: false,
                passing: None,
                default: default.map(|value| self.expr(value)),
            });
        }
        params
    }

    /// An assignment: of a name outside every `def` and `class`, a constant;
    /// of a name in a class's body, a field the first time; of `self.x` in a
    /// method, a field once every other def is in.
    fn assignment(
        &mut self,
        node: Node<'_>,
        self_fields: &mut Vec<(usize, String, Option<ir::Type>)>,
    ) {
        let Some(left) = node.child_by_field_name("left") else {
            return;
        };
        let annotation = node.child_by_field_name("type");
        let value = node.child_by_field_name("right");
        match left.kind() {
            // `a = b = c` binds `b` in the value of what binds `a`.
            "identifier"
                if node
                    .parent()
                    .is_some_and(|parent| parent.kind() == "assignment") => {}
            "identifier" => {
                let name = self.text(left).to_owned();
                match self.enclosing(node) {
                    Some(owner) if owner.kind() == "class_definition" => {
                        let Some(&class) = self.defs.get(&owner.id()) else {
                            return;
                        };
                        let ty = match annotation {
                            Some(annotation) => Some(self.annotation(annotation)),
                            None => value.and_then(|value| self.value_type(value)),
                        };
                        // Assigned again, it is code of the class that only
                        // gives the field a type when it has none.
                        if self.fields.contains_key(&(class, name.clone())) {
                            self.field(class, &name, ty.map(types::unasked), None);
                            return;
                        }
                        let value = value.map(|value| self.value(value));
                        self.field(class, &name, ty, value);
                        self.consumed.insert(node.id());
                    }
                    Some(_) => {}
                    None => {
                        let index = self.push(&name, DefKind::Constant, node, None);
                        let ty = annotation.map(|annotation| self.annotation(annotation));
                        let body = value.map(|value| self.value(value));
                        let def = &mut self.out.decls[index].def;
                        def.exported = true;
                        def.ty = ty;
                        def.body = body;
                        self.consumed.insert(node.id());
                    }
                }
            }
            "attribute" => {
                let Some(object) = left.child_by_field_name("object") else {
                    return;
                };
                let Some(attribute) = left.child_by_field_name("attribute") else {
                    return;
                };
                if self.text(object) != "self" {
                    return;
                }
                let Some(holder) = self.holder(node) else {
                    return;
                };
                let class = match self.out.decls[holder].def.kind {
                    DefKind::Type => holder,
                    _ => match self.out.decls[holder].parent {
                        Some(class) => class,
                        None => return,
                    },
                };
                let ty = annotation
                    .map(|annotation| self.annotation(annotation))
                    .or_else(|| self.parameter_type(holder, value))
                    .or_else(|| value.and_then(|value| self.value_type(value)))
                    .map(types::unasked);
                self_fields.push((class, self.text(attribute).to_owned(), ty));
            }
            _ => {}
        }
    }

    /// The `def`, `lambda` or `class` `node` is written in, if any.
    fn enclosing<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        let mut current = node.parent();
        while let Some(parent) = current {
            if matches!(
                parent.kind(),
                "function_definition" | "lambda" | "class_definition"
            ) {
                return Some(parent);
            }
            current = parent.parent();
        }
        None
    }

    /// The type of the parameter of `holder` that `value` names.
    fn parameter_type(&self, holder: usize, value: Option<Node<'_>>) -> Option<ir::Type> {
        let value = value.filter(|value| value.kind() == "identifier")?;
        let name = self.text(value);
        self.out.decls[holder]
            .def
            .params
            .iter()
            .find(|param| param.name == name)?
            .ty
            .clone()
    }

    /// The field `name` of `class`, new or the one there is, which takes
    /// `ty` when it has no type yet.
    fn field(&mut self, class: usize, name: &str, ty: Option<ir::Type>, value: Option<ir::Node>) {
        if let Some(&existing) = self.fields.get(&(class, name.to_owned())) {
            let def = &mut self.out.decls[existing].def;
            if def.ty.is_none() {
                def.ty = ty;
            }
            return;
        }
        let line = self.out.decls[class].def.line;
        let index = self.out.decls.len();
        self.out.decls.push(Decl {
            scope: Scope::File,
            parent: Some(class),
            name: name.to_owned(),
            signature: None,
            default_export: false,
            package_visible: false,
            trait_impl: false,
            def: ir::Def::new(String::new(), DefKind::Field, name),
            bindings: Vec::new(),
            supertypes: Vec::new(),
            variadic: false,
        });
        let def = &mut self.out.decls[index].def;
        def.file = Some(self.out.path.clone());
        def.line = value.as_ref().map_or(line, |value| value.line);
        def.test = self.out.test;
        def.ty = ty;
        def.body = value;
        self.fields.insert((class, name.to_owned()), index);
    }

    /// A method with no annotation of what it returns, that writes no field
    /// from a parameter and returns one field of `self` once, returns what
    /// that field holds.
    fn returned_field(&mut self, index: usize) {
        let decl = &self.out.decls[index];
        let Some(class) = decl.parent else { return };
        if decl.def.kind != DefKind::Function || decl.def.ty.is_some() {
            return;
        }
        let Some(body) = &decl.def.body else { return };
        let params: Vec<&str> = decl
            .def
            .params
            .iter()
            .map(|param| param.name.as_str())
            .collect();
        let mut returned = Vec::new();
        let mut writes = false;
        expr::self_fields(body, &params, &mut |field, write, is_returned| {
            writes |= write;
            if is_returned {
                returned.push(field.to_owned());
            }
        });
        let [only] = returned.as_slice() else { return };
        if writes {
            return;
        }
        let Some(&field) = self.fields.get(&(class, only.clone())) else {
            return;
        };
        let ty = self.out.decls[field].def.ty.clone().map(types::unasked);
        if ty.is_some() {
            self.out.decls[index].def.ty = ty;
        }
    }

    // -------------------------------------------------------------- imports

    fn import(&mut self, node: Node<'_>, reexport: bool) {
        let mut cursor = node.walk();
        let names: Vec<Node<'_>> = node.children_by_field_name("name", &mut cursor).collect();
        if node.kind() == "import_statement" {
            for name in names {
                let (specifier, path, alias) = match name.kind() {
                    "dotted_name" => {
                        let segments = self.segments(name);
                        let Some(first) = segments.first().cloned() else {
                            continue;
                        };
                        // `import a.b` binds `a` alone.
                        (segments.join("."), vec![first.clone()], first)
                    }
                    "aliased_import" => {
                        let (Some(module), Some(alias)) = (
                            name.child_by_field_name("name"),
                            name.child_by_field_name("alias"),
                        ) else {
                            continue;
                        };
                        let segments = self.segments(module);
                        (segments.join("."), segments, self.text(alias).to_owned())
                    }
                    _ => continue,
                };
                if path.is_empty() {
                    continue;
                }
                self.push_import(specifier, path, ImportKind::Namespace { alias }, reexport);
            }
            return;
        }
        let Some(module) = node.child_by_field_name("module_name") else {
            return;
        };
        let (specifier, path) = match module.kind() {
            "dotted_name" => {
                let segments = self.segments(module);
                (segments.join("."), segments)
            }
            "relative_import" => {
                let mut dots = String::new();
                let mut segments = Vec::new();
                for child in children(module) {
                    match child.kind() {
                        "import_prefix" => dots = self.text(child).to_owned(),
                        "dotted_name" => segments = self.segments(child),
                        _ => {}
                    }
                }
                (format!("{dots}{}", segments.join(".")), segments)
            }
            _ => return,
        };
        if specifier.is_empty() {
            return;
        }
        if children(node)
            .iter()
            .any(|child| child.kind() == "wildcard_import")
        {
            self.push_import(specifier, path, ImportKind::Glob, reexport);
            return;
        }
        for name in names {
            let kind = match name.kind() {
                "dotted_name" => ImportKind::Named {
                    name: self.text(name).to_owned(),
                    alias: None,
                },
                "aliased_import" => {
                    let (Some(original), Some(alias)) = (
                        name.child_by_field_name("name"),
                        name.child_by_field_name("alias"),
                    ) else {
                        continue;
                    };
                    ImportKind::Named {
                        name: self.text(original).to_owned(),
                        alias: Some(self.text(alias).to_owned()),
                    }
                }
                _ => continue,
            };
            self.push_import(specifier.clone(), path.clone(), kind, reexport);
        }
    }

    fn push_import(
        &mut self,
        specifier: String,
        path: Vec<String>,
        kind: ImportKind,
        reexport: bool,
    ) {
        self.out.imports.push(Import {
            scope: Scope::File,
            path,
            specifier: Some(specifier),
            kind,
            reexport,
        });
    }

    /// A dotted name's segments.
    fn segments(&self, node: Node<'_>) -> Vec<String> {
        self.text(node)
            .split('.')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect()
    }

    // ------------------------------------------------------------- bindings

    /// What a function binds its locals to: every assignment of a name in
    /// it, in the order written, with its annotation and its value.
    fn bindings(&mut self, function: Node<'_>) -> Vec<Binding> {
        let Some(body) = function.child_by_field_name("body") else {
            return Vec::new();
        };
        let mut bindings = Vec::new();
        for node in all_of(body, &["assignment"]) {
            let Some(left) = node.child_by_field_name("left") else {
                continue;
            };
            if left.kind() != "identifier" {
                continue;
            }
            let declared = node
                .child_by_field_name("type")
                .map(|ty| types::unasked(self.annotation(ty)));
            let init = node
                .child_by_field_name("right")
                .map(|value| Init::Value(self.expr(value)));
            bindings.push(Binding {
                name: self.text(left).to_owned(),
                declared,
                init,
            });
        }
        bindings
    }
}
