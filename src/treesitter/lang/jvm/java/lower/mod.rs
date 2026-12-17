//! Java's lowering: one file's syntax to the defs it writes, each with its IR,
//! its imports, and what each method binds its locals to, with no name bound.
//!
//! Classes, interfaces, enums, records and annotation types are types, and a
//! type declared in another sits under it. A type declares a field for each
//! name of a field declaration, static or not, or a constant when it is `static
//! final` or an interface's; a function for each method and constructor; a
//! variant for each enum constant; and a field for each record component. A
//! record's accessors and the getters and setters Lombok writes are functions
//! too. A constructor is named `<init>`. An instance method or constructor
//! takes `this` as its receiver. A method marked `@Override` satisfies what its
//! class extends and implements. What a type's body runs outside its members,
//! an initializer block or an enum constant's arguments, is the type's body.
//!
//! `public` and `protected` export, and so does being an interface's member;
//! `private` and no modifier do not.

mod expr;

use std::cell::RefCell;

use tree_sitter::Node;

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::lang::jvm::lower::{
    Class, Context, accessor, asking, children, def_line, has_token, line, push, this, unasked,
};
use crate::treesitter::line_count;
use crate::treesitter::lowered::Lowered;

thread_local! {
    static PARSER: RefCell<tree_sitter::Parser> = RefCell::new({
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_java::LANGUAGE.into())
            .expect("tree-sitter-java is a linked language");
        parser
    });
}

/// The node kinds that declare a type.
pub(super) const TYPES: [&str; 5] = [
    "class_declaration",
    "interface_declaration",
    "enum_declaration",
    "record_declaration",
    "annotation_type_declaration",
];

/// `file`, whose text is `source`, lowered.
pub(crate) fn lower(file: &DiscoveredFile, source: &str) -> Lowered {
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::Java,
        file.is_test,
        line_count(source),
    );
    let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(source, None)) else {
        return lowered;
    };
    let mut lowerer = Lowerer {
        source,
        code: Context::default(),
        out: lowered,
    };
    for node in children(tree.root_node()) {
        match node.kind() {
            "import_declaration" => lowerer.import(node),
            kind if TYPES.contains(&kind) => {
                lowerer.type_declaration(node, None, false);
            }
            _ => {}
        }
    }
    lowerer.out
}

pub(super) struct Lowerer<'s> {
    pub source: &'s str,
    pub code: Context,
    pub out: Lowered,
}

impl<'s> Lowerer<'s> {
    pub fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    /// `import a.b.C;`, `import a.b.*;`, `import static a.b.C.f;`.
    fn import(&mut self, node: Node<'_>) {
        let parts = children(node);
        let glob = parts.iter().any(|part| part.kind() == "asterisk");
        let Some(path) = parts
            .iter()
            .find(|part| matches!(part.kind(), "identifier" | "scoped_identifier"))
        else {
            return;
        };
        let segments = self
            .text(*path)
            .split('.')
            .map(|segment| segment.trim().to_owned())
            .collect();
        if let Some(import) = crate::treesitter::lang::jvm::lower::import(segments, glob, None) {
            self.out.imports.push(import);
        }
    }

    fn modifiers(node: Node<'_>) -> Option<Node<'_>> {
        children(node)
            .into_iter()
            .find(|child| child.kind() == "modifiers")
    }

    fn has_modifier(&self, node: Node<'_>, word: &str) -> bool {
        Self::modifiers(node).is_some_and(|modifiers| has_token(modifiers, self.source, word))
    }

    /// Whether code outside the type `node` is written in can name it.
    fn exported(&self, node: Node<'_>, in_interface: bool) -> bool {
        !self.has_modifier(node, "private")
            && (in_interface
                || self.has_modifier(node, "public")
                || self.has_modifier(node, "protected"))
    }

    /// The annotations written on `node`, and whether one is `@Override`.
    fn annotations(&mut self, node: Node<'_>) -> (Vec<ir::Node>, bool) {
        let mut found = Vec::new();
        let mut overrides = false;
        for annotation in Self::modifiers(node).map(children).unwrap_or_default() {
            if !matches!(annotation.kind(), "marker_annotation" | "annotation") {
                continue;
            }
            let Some(name) = annotation.child_by_field_name("name") else {
                continue;
            };
            let at = line(annotation);
            let name = self.text(name).replace(char::is_whitespace, "");
            overrides |= name == "Override" || name == "java.lang.Override";
            let named = asking(Kind::Name, at, &name, Vec::new());
            found.push(match annotation.child_by_field_name("arguments") {
                None => named,
                Some(arguments) => {
                    let mut parts = vec![named];
                    for argument in children(arguments) {
                        parts.push(self.element_value(argument));
                    }
                    ir::Node::new(Kind::Call, at).with(parts)
                }
            });
        }
        (found, overrides)
    }

    /// An annotation's argument: `key = value`, a value, or an annotation.
    fn element_value(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        match node.kind() {
            "element_value_pair" => {
                let key = node
                    .child_by_field_name("key")
                    .map(|key| ir::Node::named(Kind::Lit, at, self.text(key)));
                let value = node
                    .child_by_field_name("value")
                    .map(|value| self.element_value(value));
                ir::Node::named(Kind::Other, at, "=").with(key.into_iter().chain(value).collect())
            }
            "element_value_array_initializer" => {
                let values = children(node)
                    .into_iter()
                    .map(|value| self.element_value(value))
                    .collect();
                ir::Node::named(Kind::Other, at, "{}").with(values)
            }
            "marker_annotation" | "annotation" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|name| self.text(name).to_owned())
                    .unwrap_or_default();
                asking(Kind::Name, at, &name, Vec::new())
            }
            _ => self.expr(node),
        }
    }

    /// A type and everything it declares, under `parent` when it is written
    /// in one.
    pub fn type_declaration(
        &mut self,
        node: Node<'_>,
        parent: Option<usize>,
        in_interface: bool,
    ) -> Option<usize> {
        let name = self.text(node.child_by_field_name("name")?).to_owned();
        let path = self.code.nested_path(&name);
        let exported = self.exported(node, in_interface);
        let index = push(
            &mut self.out,
            &name,
            DefKind::Type,
            def_line(node),
            parent,
            exported,
        );
        let (annotations, _) = self.annotations(node);
        let mut bounds = self.type_parameters(node);
        let mut supertypes = Vec::new();
        for child in children(node) {
            match child.kind() {
                "superclass" => supertypes.extend(children(child).first().map(|ty| self.ty(*ty))),
                "super_interfaces" | "extends_interfaces" => {
                    for list in children(child) {
                        supertypes.extend(children(list).into_iter().map(|ty| self.ty(ty)));
                    }
                }
                _ => {}
            }
        }
        bounds.extend(supertypes.iter().cloned());
        let interface = matches!(
            node.kind(),
            "interface_declaration" | "annotation_type_declaration"
        );
        let members: Vec<Node<'_>> = node
            .child_by_field_name("body")
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .flat_map(|member| match member.kind() {
                "enum_body_declarations" => children(member),
                _ => vec![member],
            })
            .collect();
        let components: Vec<Node<'_>> = node
            .child_by_field_name("parameters")
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .filter(|component| component.kind() == "formal_parameter")
            .collect();
        let mut class = self.class(path, &members, interface);
        self.out.decls[index].supertypes = supertypes.iter().cloned().map(unasked).collect();
        class.supertypes = supertypes;
        for component in &components {
            if let Some(name) = component.child_by_field_name("name") {
                class.fields.insert(self.text(name).to_owned());
            }
        }
        let accessors = self.accessors(node, &members, &components, &class);
        class
            .methods
            .extend(accessors.iter().map(|(method, _, _)| method.clone()));
        self.code.enter_class(class);
        for component in components {
            let (Some(name), Some(ty)) = (
                component.child_by_field_name("name"),
                component.child_by_field_name("type"),
            ) else {
                continue;
            };
            let name = self.text(name).to_owned();
            let field = push(
                &mut self.out,
                &name,
                DefKind::Field,
                line(component),
                Some(index),
                true,
            );
            self.out.decls[field].def.ty = Some(self.ty(ty));
        }
        let mut parts = Vec::new();
        for member in members {
            self.member(member, index, interface, &mut parts);
        }
        for (method, field, setter) in accessors {
            let field = (index..self.out.decls.len()).find(|&at| {
                let decl = &self.out.decls[at];
                decl.parent == Some(index) && decl.def.kind == DefKind::Field && decl.name == field
            });
            if let Some(field) = field {
                accessor(&mut self.out, index, field, &method, setter);
            }
        }
        self.code.leave_class();
        let def = &mut self.out.decls[index].def;
        def.annotations = annotations;
        def.bounds = bounds;
        def.instances = Some(if node.kind() == "enum_declaration" {
            ir::Sharing::Constant
        } else {
            ir::Sharing::Object
        });
        def.body = Some(ir::Node::new(Kind::Block, line(node)).with(parts));
        Some(index)
    }

    /// The methods a type has that no code writes, each with the field it
    /// reads or writes and whether it writes it: a record's accessors, and
    /// the getters and setters of Lombok's `@Getter`, `@Setter`, `@Data`
    /// and `@Value`. A method the type declares itself is its own.
    fn accessors(
        &self,
        node: Node<'_>,
        members: &[Node<'_>],
        components: &[Node<'_>],
        class: &Class,
    ) -> Vec<(String, String, bool)> {
        let mut found = Vec::new();
        for component in components {
            if let Some(name) = component.child_by_field_name("name") {
                let name = self.text(name);
                found.push((name.to_owned(), name.to_owned(), false));
            }
        }
        let value = self.annotated(node, &["Value"]);
        let getters = value || self.annotated(node, &["Getter", "Data"]);
        let setters = !value && self.annotated(node, &["Setter", "Data"]);
        for member in members {
            if member.kind() != "field_declaration" || self.has_modifier(*member, "static") {
                continue;
            }
            let getter = getters || self.annotated(*member, &["Getter"]);
            let setter = (setters || self.annotated(*member, &["Setter"]))
                && !self.has_modifier(*member, "final");
            let boolean = member
                .child_by_field_name("type")
                .is_some_and(|ty| self.text(ty) == "boolean");
            let mut cursor = member.walk();
            for declarator in member.children_by_field_name("declarator", &mut cursor) {
                let Some(name) = declarator.child_by_field_name("name") else {
                    continue;
                };
                let name = self.text(name);
                let mut letters = name.chars();
                let capital: String = letters
                    .next()
                    .map(|first| first.to_uppercase().chain(letters).collect())
                    .unwrap_or_default();
                if getter {
                    let prefix = if boolean { "is" } else { "get" };
                    found.push((format!("{prefix}{capital}"), name.to_owned(), false));
                }
                if setter {
                    found.push((format!("set{capital}"), name.to_owned(), true));
                }
            }
        }
        found.retain(|(method, _, _)| !class.methods.contains(method));
        found
    }

    /// Whether `node` is annotated with one of `names`, written bare or
    /// with its package.
    fn annotated(&self, node: Node<'_>, names: &[&str]) -> bool {
        Self::modifiers(node)
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .filter(|annotation| matches!(annotation.kind(), "marker_annotation" | "annotation"))
            .filter_map(|annotation| annotation.child_by_field_name("name"))
            .any(|name| {
                let name = self.text(name);
                names.contains(&name.rsplit('.').next().unwrap_or(name))
            })
    }

    /// The names a type's members declare, for code in it to read.
    fn class(&self, path: String, members: &[Node<'_>], interface: bool) -> Class {
        let mut class = Class::new(path);
        for member in members {
            let is_static = interface || self.has_modifier(*member, "static");
            match member.kind() {
                "field_declaration" | "constant_declaration" => {
                    let names = &mut if is_static || member.kind() == "constant_declaration" {
                        &mut class.static_fields
                    } else {
                        &mut class.fields
                    };
                    let mut cursor = member.walk();
                    for declarator in member.children_by_field_name("declarator", &mut cursor) {
                        if let Some(name) = declarator.child_by_field_name("name") {
                            names.insert(self.text(name).to_owned());
                        }
                    }
                }
                "method_declaration" => {
                    if let Some(name) = member.child_by_field_name("name") {
                        let name = self.text(name).to_owned();
                        if self.has_modifier(*member, "static") {
                            class.static_methods.insert(name);
                        } else {
                            class.methods.insert(name);
                        }
                    }
                }
                "enum_constant" => {
                    if let Some(name) = member.child_by_field_name("name") {
                        class.static_fields.insert(self.text(name).to_owned());
                    }
                }
                kind if TYPES.contains(&kind) => {
                    if let Some(name) = member.child_by_field_name("name") {
                        class.nested.insert(self.text(name).to_owned());
                    }
                }
                _ => {}
            }
        }
        class
    }

    /// A member of the type `owner`; what it runs outside any def goes to
    /// `parts`.
    fn member(
        &mut self,
        member: Node<'_>,
        owner: usize,
        interface: bool,
        parts: &mut Vec<ir::Node>,
    ) {
        match member.kind() {
            "field_declaration" | "constant_declaration" => self.field(member, owner, interface),
            "method_declaration" | "annotation_type_element_declaration" => {
                self.method(member, owner, interface, false);
            }
            "constructor_declaration" | "compact_constructor_declaration" => {
                self.method(member, owner, interface, true);
            }
            kind if TYPES.contains(&kind) => {
                self.type_declaration(member, Some(owner), interface);
            }
            "enum_constant" => {
                let Some(name) = member.child_by_field_name("name") else {
                    return;
                };
                let name = self.text(name).to_owned();
                push(
                    &mut self.out,
                    &name,
                    DefKind::Variant,
                    def_line(member),
                    Some(owner),
                    true,
                );
                let saved = self.code.begin(true);
                let mut values = member
                    .child_by_field_name("arguments")
                    .map(|arguments| self.all(arguments))
                    .unwrap_or_default();
                values.extend(
                    member
                        .child_by_field_name("body")
                        .map(|body| self.anonymous(body)),
                );
                self.code.end(saved);
                if !values.is_empty() {
                    parts.push(ir::Node::named(Kind::Other, line(member), &name).with(values));
                }
            }
            "static_initializer" | "block" => {
                let saved = self.code.begin(member.kind() == "static_initializer");
                let found = match member.kind() {
                    "block" => self.expr(member),
                    _ => ir::Node::ungroup(line(member), self.all(member)),
                };
                self.code.end(saved);
                parts.push(found);
            }
            _ => {}
        }
    }

    /// A field for each name `node` declares, or a constant for each when
    /// they are static and final.
    fn field(&mut self, node: Node<'_>, owner: usize, interface: bool) {
        let constant = node.kind() == "constant_declaration" || interface;
        let is_static = constant || self.has_modifier(node, "static");
        let kind = if is_static && (constant || self.has_modifier(node, "final")) {
            DefKind::Constant
        } else {
            DefKind::Field
        };
        let exported = self.exported(node, interface);
        let (annotations, _) = self.annotations(node);
        let ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
        let mut annotations = Some(annotations);
        let mut cursor = node.walk();
        let declarators: Vec<Node<'_>> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        for (at, declarator) in declarators.into_iter().enumerate() {
            let Some(name) = declarator.child_by_field_name("name") else {
                continue;
            };
            let name = self.text(name).to_owned();
            let index = push(
                &mut self.out,
                &name,
                kind,
                line(declarator),
                Some(owner),
                exported,
            );
            let saved = self.code.begin(is_static);
            let body = declarator
                .child_by_field_name("value")
                .map(|value| self.expr(value));
            let bindings = self.code.end(saved);
            let decl = &mut self.out.decls[index];
            decl.def.ty = ty.clone().map(|ty| if at == 0 { ty } else { unasked(ty) });
            decl.def.body = body;
            decl.def.annotations = annotations.take().unwrap_or_default();
            decl.bindings = bindings;
        }
    }

    /// A method or a constructor of the type `owner`.
    fn method(&mut self, node: Node<'_>, owner: usize, interface: bool, constructor: bool) {
        let name = if constructor {
            "<init>".to_owned()
        } else {
            let Some(name) = node.child_by_field_name("name") else {
                return;
            };
            self.text(name).to_owned()
        };
        let is_static = self.has_modifier(node, "static");
        let exported = self.exported(node, interface);
        let index = push(
            &mut self.out,
            &name,
            DefKind::Function,
            def_line(node),
            Some(owner),
            exported,
        );
        let (annotations, overrides) = self.annotations(node);
        let implements = overrides
            .then(|| self.code.overridden(line(node), "Object"))
            .flatten();
        let ty = (!constructor)
            .then(|| node.child_by_field_name("type"))
            .flatten()
            .map(|ty| self.ty(ty));
        let mut bounds = self.type_parameters(node);
        bounds.extend(self.thrown(node));
        let mut params = if is_static { Vec::new() } else { vec![this()] };
        let saved = self.code.begin(is_static);
        let mut variadic = false;
        if let Some(list) = node.child_by_field_name("parameters") {
            params.extend(self.parameters(list));
            variadic = children(list)
                .iter()
                .any(|parameter| parameter.kind() == "spread_parameter");
        }
        // A compact constructor's parameters are its record's components.
        if node.kind() == "compact_constructor_declaration" {
            self.code.declare_fields();
        }
        let body = node
            .child_by_field_name("body")
            .map(|body| self.expr(body))
            .or_else(|| {
                node.child_by_field_name("value")
                    .map(|value| self.element_value(value))
            });
        let bindings = self.code.end(saved);
        let decl = &mut self.out.decls[index];
        decl.def.params = params;
        decl.def.constructor = constructor;
        decl.def.ty = ty;
        decl.def.bounds = bounds;
        decl.def.annotations = annotations;
        decl.def.implements = implements;
        decl.def.body = body;
        decl.bindings = bindings;
        decl.variadic = variadic;
    }

    /// The parameters of a list, each declared a local of the code after it.
    pub fn parameters(&mut self, list: Node<'_>) -> Vec<ir::Param> {
        let mut params = Vec::new();
        for parameter in children(list) {
            let (name, ty) = match parameter.kind() {
                "formal_parameter" => (
                    parameter.child_by_field_name("name"),
                    parameter.child_by_field_name("type").map(|ty| self.ty(ty)),
                ),
                // `Item... items` is an array of them.
                "spread_parameter" => {
                    let parts = children(parameter);
                    let name = parts
                        .iter()
                        .find(|part| part.kind() == "variable_declarator")
                        .and_then(|declarator| declarator.child_by_field_name("name"));
                    let ty = parts
                        .iter()
                        .find(|part| {
                            !matches!(
                                part.kind(),
                                "variable_declarator"
                                    | "modifiers"
                                    | "annotation"
                                    | "marker_annotation"
                            )
                        })
                        .map(|ty| {
                            let element = self.ty(*ty);
                            expr::array_of(element, line(parameter))
                        });
                    (name, ty)
                }
                _ => continue,
            };
            let Some(name) = name else { continue };
            let name = self.text(name).to_owned();
            self.code.declare(&name);
            params.push(ir::Param {
                name,
                ty,
                receiver: false,
                passing: None,
                default: None,
            });
        }
        params
    }

    /// The types a method's `throws` clause names.
    fn thrown(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        children(node)
            .into_iter()
            .filter(|child| child.kind() == "throws")
            .flat_map(children)
            .map(|ty| self.ty(ty))
            .collect()
    }

    /// The bounds of a declaration's type parameters.
    fn type_parameters(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        let Some(list) = node.child_by_field_name("type_parameters") else {
            return Vec::new();
        };
        let mut bounds = Vec::new();
        for parameter in children(list) {
            for bound in children(parameter) {
                if bound.kind() == "type_bound" {
                    bounds.extend(children(bound).into_iter().map(|ty| self.ty(ty)));
                }
            }
        }
        bounds
    }

    /// The body of a class written in code, an anonymous one or a local
    /// one: an `other` named `class` holding what its members run, each
    /// method as a closure. Its members are reached through its own `this`.
    pub fn anonymous(&mut self, body: Node<'_>) -> ir::Node {
        let members = children(body);
        let class = self.class(self.code.class_path(), &members, false);
        self.code.enter_class(class);
        let mut parts = Vec::new();
        for member in members {
            let at = line(member);
            match member.kind() {
                "method_declaration" | "constructor_declaration" => {
                    self.code.enter();
                    let mut closure: Vec<ir::Node> = node_params(
                        member
                            .child_by_field_name("parameters")
                            .map(|list| self.parameters(list))
                            .unwrap_or_default(),
                        at,
                    );
                    closure.extend(
                        member
                            .child_by_field_name("body")
                            .map(|body| self.expr(body)),
                    );
                    self.code.leave();
                    if closure.is_empty() {
                        closure.push(ir::Node::new(Kind::Block, at));
                    }
                    parts.push(ir::Node::new(Kind::Closure, at).with(closure));
                }
                "field_declaration" | "block" => self.statement(member, &mut parts),
                _ => {}
            }
        }
        self.code.leave_class();
        ir::Node::named(Kind::Other, line(body), "class").with(parts)
    }
}

/// A closure's `let` for each parameter.
fn node_params(params: Vec<ir::Param>, at: u32) -> Vec<ir::Node> {
    params
        .into_iter()
        .map(|param| {
            let mut binding = ir::Node::named(Kind::Let, at, &param.name);
            binding.ty = param.ty;
            binding
        })
        .collect()
}
