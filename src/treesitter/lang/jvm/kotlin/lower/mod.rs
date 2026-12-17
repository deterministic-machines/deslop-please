//! Kotlin's lowering: one file's syntax to the defs it writes, each with its
//! IR, its imports, and what each function binds its locals to, with no name
//! bound.
//!
//! Classes, interfaces, objects and type aliases are types, and a type declared
//! in another sits under it. A top-level function is a function of the module,
//! and a top-level property is a constant of it. A type declares a field for
//! each property and for each `val` or `var` of its primary constructor, a
//! function for each function and secondary constructor, and a variant for each
//! enum entry. A property with a getter, or one an interface declares without a
//! value, is a function that takes `this`, as a getter does. The members of a
//! companion or an object are static members of the class, and a `val` or
//! `const val` there is a constant. A secondary constructor is named `<init>`.
//! What the primary one runs, its parameters' defaults, the initializers and
//! the `init` blocks, is the type's body. An extension function is a function
//! whose first parameter is `this`, of the type it extends. A member of that
//! type it names without `this.` stays a name, since lowering knows only the
//! members of the classes around it; binding finds it on `this`. A function or
//! property marked `override` satisfies what its class extends and implements.
//! Context parameters are locals of their function, of their types: no call
//! writes them. An `expect` declaration is left out for its `actual` ones.
//!
//! What is neither `private` nor `internal` is exported.

mod expr;

use std::cell::RefCell;

use tree_sitter::Node;

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::lang::jvm::lower::{
    Class, Context, asking, children, def_line, has_token, line, push, this, tree, unasked,
};
use crate::treesitter::line_count;
use crate::treesitter::lowered::Lowered;

thread_local! {
    static PARSER: RefCell<tree_sitter::Parser> = RefCell::new({
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_kotlin::LANGUAGE.into())
            .expect("tree-sitter-kotlin is a linked language");
        parser
    });
}

/// The node kinds of a written type.
pub(super) const TYPES: [&str; 6] = [
    "user_type",
    "nullable_type",
    "non_nullable_type",
    "function_type",
    "parenthesized_type",
    "dynamic",
];

/// Where a function or property is declared.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// In a file, out of any class.
    Top,
    /// In a class: an instance's.
    Member,
    /// In an interface.
    Interface,
    /// In a companion or an object.
    Static,
}

/// `file`, whose text is `source`, lowered.
pub(crate) fn lower(file: &DiscoveredFile, source: &str) -> Lowered {
    let lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::Kotlin,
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
        extended: Vec::new(),
        generics: Vec::new(),
    };
    for node in children(tree.root_node()) {
        lowerer.top_level(node);
    }
    lowerer.out
}

pub(super) struct Lowerer<'s> {
    pub source: &'s str,
    pub code: Context,
    pub out: Lowered,
    /// The extension functions around the code, innermost last: each one's
    /// name and the type it extends, what `this@name` is.
    extended: Vec<(String, ir::Type)>,
    /// The type parameters of the types and the function being lowered.
    generics: Vec<String>,
}

impl<'s> Lowerer<'s> {
    /// A declaration of the file. An `expect` declaration of a
    /// multiplatform build is left out: its `actual` ones are the code.
    fn top_level(&mut self, node: Node<'_>) {
        if self.has_modifier(node, "expect") {
            return;
        }
        match node.kind() {
            "import_list" => {
                for import in children(node) {
                    self.import(import);
                }
            }
            "class_declaration" | "object_declaration" => {
                self.type_declaration(node, None);
            }
            "function_declaration" => self.function(node, None, Place::Top),
            "property_declaration" => self.property(node, None, Place::Top, &[], &mut Vec::new()),
            "type_alias" => self.type_alias(node, None),
            _ => {}
        }
    }

    pub fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    /// `import a.b.C`, `import a.b.*`, `import a.b.C as D`.
    fn import(&mut self, node: Node<'_>) {
        let parts = children(node);
        let Some(path) = parts.iter().find(|part| part.kind() == "identifier") else {
            return;
        };
        let segments: Vec<String> = children(*path)
            .into_iter()
            .map(|segment| self.text(segment).to_owned())
            .collect();
        let alias = parts
            .iter()
            .find(|part| part.kind() == "import_alias")
            .and_then(|alias| {
                children(*alias)
                    .first()
                    .map(|name| self.text(*name).to_owned())
            });
        let glob = parts.iter().any(|part| part.kind() == "wildcard_import");
        if let Some(import) = crate::treesitter::lang::jvm::lower::import(segments, glob, alias) {
            self.out.imports.push(import);
        }
    }

    fn has_modifier(&self, node: Node<'_>, word: &str) -> bool {
        children(node)
            .into_iter()
            .filter(|child| child.kind() == "modifiers")
            .flat_map(children)
            .any(|modifier| modifier.kind() != "annotation" && self.text(modifier) == word)
    }

    /// `val` or `var`, as `node` declares it.
    fn binding(&self, node: Node<'_>) -> Option<&'s str> {
        children(node)
            .into_iter()
            .find(|child| child.kind() == "binding_pattern_kind")
            .map(|kind| self.text(kind))
    }

    /// The name `node` declares: its first child of `kind`.
    fn name(&self, node: Node<'_>, kind: &str) -> Option<&'s str> {
        children(node)
            .into_iter()
            .find(|child| child.kind() == kind)
            .map(|name| self.text(name))
    }

    /// The type a receiver is written as: `Queue` in `fun Queue.size()`.
    fn receiver(&mut self, node: Node<'_>) -> Option<ir::Type> {
        let receiver = node.child_by_field_name("receiver")?;
        let ty = children(receiver)
            .into_iter()
            .find(|part| TYPES.contains(&part.kind()))?;
        Some(self.ty(ty))
    }

    /// Whether code of another build may name it: it is neither `private`
    /// nor `internal`.
    fn exported(&self, node: Node<'_>) -> bool {
        !self.has_modifier(node, "private") && !self.has_modifier(node, "internal")
    }

    /// A def `node` declares, exported unless it is `private` or `internal`.
    fn declare(
        &mut self,
        name: &str,
        kind: DefKind,
        parent: Option<usize>,
        node: Node<'_>,
    ) -> usize {
        let exported = self.exported(node);
        push(&mut self.out, name, kind, def_line(node), parent, exported)
    }

    /// The annotations written on `node`.
    fn annotations(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let annotations: Vec<Node<'_>> = children(node)
            .into_iter()
            .filter(|child| child.kind() == "modifiers")
            .flat_map(children)
            .filter(|modifier| modifier.kind() == "annotation")
            .collect();
        let mut found = Vec::new();
        for annotation in annotations {
            let at = line(annotation);
            for part in children(annotation) {
                match part.kind() {
                    "constructor_invocation" => found.extend(self.heritage_code(&[part])),
                    "use_site_target" => {}
                    _ => {
                        let name = self.ty(part).name;
                        found.push(asking(Kind::Name, at, &name, Vec::new()));
                    }
                }
            }
        }
        found
    }

    /// The bounds of a declaration's type parameters and constraints.
    fn type_parameters(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        let mut bounds = Vec::new();
        for list in children(node) {
            if !matches!(list.kind(), "type_parameters" | "type_constraints") {
                continue;
            }
            for parameter in children(list) {
                for bound in children(parameter) {
                    if TYPES.contains(&bound.kind()) {
                        bounds.push(self.ty(bound));
                    }
                }
            }
        }
        bounds
    }

    /// The names of the type parameters `node` declares: `T` of `<T : Any>`.
    fn type_parameter_names(&self, node: Node<'_>) -> Vec<String> {
        children(node)
            .into_iter()
            .filter(|list| list.kind() == "type_parameters")
            .flat_map(children)
            .filter(|parameter| parameter.kind() == "type_parameter")
            .filter_map(|parameter| {
                children(parameter)
                    .into_iter()
                    .find(|part| part.kind() == "type_identifier")
            })
            .map(|name| self.text(name).to_owned())
            .collect()
    }

    /// A class, an interface or an object, and everything it declares,
    /// under `parent` when it is written in one.
    fn type_declaration(&mut self, node: Node<'_>, parent: Option<usize>) -> Option<usize> {
        let name = self.name(node, "type_identifier")?.to_owned();
        let at = line(node);
        let path = self.code.nested_path(&name);
        let index = self.declare(&name, DefKind::Type, parent, node);
        let annotations = self.annotations(node);
        let mut bounds = self.type_parameters(node);
        let generics = self.generics.len();
        self.generics.extend(self.type_parameter_names(node));
        let object = node.kind() == "object_declaration";
        let interface = has_token(node, self.source, "interface");
        let parameters: Vec<Node<'_>> = children(node)
            .into_iter()
            .filter(|child| child.kind() == "primary_constructor")
            .flat_map(children)
            .filter(|child| child.kind() == "class_parameter")
            .collect();
        let members: Vec<Node<'_>> = children(node)
            .into_iter()
            .filter(|child| matches!(child.kind(), "class_body" | "enum_class_body"))
            .flat_map(children)
            .collect();

        let mut class = self.class(path, &members, object);
        let mut constructor = Vec::new();
        for parameter in &parameters {
            let Some(name) = self.name(*parameter, "simple_identifier") else {
                continue;
            };
            if self.binding(*parameter).is_some() {
                class.fields.insert(name.to_owned());
            }
            constructor.push(name.to_owned());
        }

        // What it extends and implements, and the arguments it passes on.
        let (supertypes, code) = self.heritage(node);
        bounds.extend(supertypes.iter().cloned());
        self.out.decls[index].supertypes = supertypes.iter().cloned().map(unasked).collect();
        class.supertypes = supertypes;
        self.code.enter_class(class);
        let saved = self.code.begin(object);
        for name in &constructor {
            self.code.declare(name);
        }
        let mut parts = self.heritage_code(&code);
        let bindings = self.code.end(saved);
        self.out.decls[index].bindings = bindings;

        // The primary constructor's `val`s and `var`s, and its defaults.
        for parameter in parameters {
            let Some(name) = self.name(parameter, "simple_identifier") else {
                continue;
            };
            let ty = children(parameter)
                .into_iter()
                .find(|part| TYPES.contains(&part.kind()))
                .map(|ty| self.ty(ty));
            if self.binding(parameter).is_some() {
                let field = self.declare(name, DefKind::Field, Some(index), parameter);
                self.out.decls[field].def.ty = ty;
                self.out.decls[field].def.annotations = self.annotations(parameter);
            }
            if let Some(default) = self.property_value(parameter) {
                let saved = self.code.begin(false);
                parts.push(self.expr(default));
                self.code.end(saved);
            }
        }

        let place = if object {
            Place::Static
        } else if interface {
            Place::Interface
        } else {
            Place::Member
        };
        for member in members {
            self.member(member, index, place, &constructor, &mut parts);
        }
        self.code.leave_class();
        self.generics.truncate(generics);
        // An enum makes each of its constants once, and an object is its only
        // value: a field of either type holds a value it does not keep.
        let instances = if object || has_token(node, self.source, "enum") {
            ir::Sharing::Constant
        } else {
            ir::Sharing::Object
        };
        let def = &mut self.out.decls[index].def;
        def.annotations = annotations;
        def.bounds = bounds;
        def.instances = Some(instances);
        def.body = Some(ir::Node::new(Kind::Block, at).with(parts));
        Some(index)
    }

    /// What a class or an object written `node` extends and implements,
    /// and the code it runs for them: the arguments it passes to a
    /// superclass's constructor, and the values it delegates to.
    pub fn heritage<'t>(&mut self, node: Node<'t>) -> (Vec<ir::Type>, Vec<Node<'t>>) {
        let mut types = Vec::new();
        let mut code = Vec::new();
        let specifiers = children(node)
            .into_iter()
            .filter(|child| child.kind() == "delegation_specifier");
        for specifier in specifiers {
            for part in children(specifier) {
                match part.kind() {
                    // `Base<Item>(1)` names `Base` as the call it is, which
                    // writes no type arguments, so `Item` is still asked here.
                    "constructor_invocation" => {
                        types.extend(
                            children(part)
                                .into_iter()
                                .filter(|inner| TYPES.contains(&inner.kind()))
                                .map(|inner| {
                                    let mut ty = self.ty(inner);
                                    ty.symbol = None;
                                    ty
                                }),
                        );
                        code.push(part);
                    }
                    "explicit_delegation" => {
                        for inner in children(part) {
                            if TYPES.contains(&inner.kind()) {
                                types.push(self.ty(inner));
                            } else {
                                code.push(inner);
                            }
                        }
                    }
                    kind if TYPES.contains(&kind) => types.push(self.ty(part)),
                    _ => {}
                }
            }
        }
        (types, code)
    }

    /// The code [`Lowerer::heritage`] found, lowered.
    pub fn heritage_code(&mut self, code: &[Node<'_>]) -> Vec<ir::Node> {
        let mut parts = Vec::new();
        for part in code {
            match part.kind() {
                // `Base(1)` calls what `Base` names.
                "constructor_invocation" => {
                    let at = line(*part);
                    let mut call = Vec::new();
                    for inner in children(*part) {
                        if inner.kind() == "value_arguments" {
                            call.extend(self.arguments(inner));
                        } else if TYPES.contains(&inner.kind()) {
                            let name = self.ty(inner).name;
                            call.insert(0, asking(Kind::Name, at, &name, Vec::new()));
                        }
                    }
                    parts.push(ir::Node::new(Kind::Call, at).with(call));
                }
                _ => parts.push(self.expr(*part)),
            }
        }
        parts
    }

    /// The names a class's members declare, for code in it to read. An
    /// object's members are all static.
    fn class(&self, path: String, members: &[Node<'_>], object: bool) -> Class {
        let mut class = Class::new(path);
        let add = |class: &mut Class, member: Node<'_>, is_static: bool| {
            let name = match member.kind() {
                "property_declaration" => children(member)
                    .into_iter()
                    .find(|part| part.kind() == "variable_declaration")
                    .and_then(|declaration| self.name(declaration, "simple_identifier")),
                "function_declaration" => self.name(member, "simple_identifier"),
                _ => self.name(member, "type_identifier"),
            };
            let Some(name) = name.map(str::to_owned) else {
                return;
            };
            let names = match (member.kind(), is_static) {
                ("property_declaration", false) => &mut class.fields,
                ("property_declaration", true) => &mut class.static_fields,
                ("function_declaration", false) => &mut class.methods,
                ("function_declaration", true) => &mut class.static_methods,
                ("enum_entry", _) => &mut class.static_fields,
                ("class_declaration" | "object_declaration", _) => &mut class.nested,
                _ => return,
            };
            names.insert(name);
        };
        for member in members {
            if member.kind() == "enum_entry" {
                if let Some(name) = self.name(*member, "simple_identifier") {
                    class.static_fields.insert(name.to_owned());
                }
                continue;
            }
            if member.kind() == "companion_object" {
                for inner in children(*member)
                    .into_iter()
                    .filter(|part| part.kind() == "class_body")
                    .flat_map(children)
                {
                    add(&mut class, inner, true);
                }
                continue;
            }
            add(&mut class, *member, object);
        }
        class
    }

    /// A member of the type `owner`; what it runs outside any def goes to
    /// `parts`. `constructor`: the primary constructor's parameters, which
    /// initializers read.
    fn member(
        &mut self,
        member: Node<'_>,
        owner: usize,
        place: Place,
        constructor: &[String],
        parts: &mut Vec<ir::Node>,
    ) {
        let at = line(member);
        match member.kind() {
            "property_declaration" => {
                self.property(member, Some(owner), place, constructor, parts);
            }
            "function_declaration" => self.function(member, Some(owner), place),
            "class_declaration" | "object_declaration" => {
                self.type_declaration(member, Some(owner));
            }
            "type_alias" => self.type_alias(member, Some(owner)),
            "companion_object" => {
                for inner in children(member)
                    .into_iter()
                    .filter(|part| part.kind() == "class_body")
                    .flat_map(children)
                {
                    self.member(inner, owner, Place::Static, &[], parts);
                }
            }
            "anonymous_initializer" => {
                let saved = self.code.begin(place == Place::Static);
                for name in constructor {
                    self.code.declare(name);
                }
                parts.push(self.braced(member));
                self.code.end(saved);
            }
            "secondary_constructor" => self.secondary_constructor(member, owner),
            "enum_entry" => {
                let Some(name) = self.name(member, "simple_identifier") else {
                    return;
                };
                push(
                    &mut self.out,
                    name,
                    DefKind::Variant,
                    def_line(member),
                    Some(owner),
                    true,
                );
                let saved = self.code.begin(true);
                let mut values = Vec::new();
                for part in children(member) {
                    match part.kind() {
                        "value_arguments" => values.extend(self.arguments(part)),
                        "class_body" => values.push(self.anonymous(part)),
                        _ => {}
                    }
                }
                self.code.end(saved);
                if !values.is_empty() {
                    parts.push(tree(Kind::Other, at, name, values));
                }
            }
            _ => {}
        }
    }

    /// `constructor(x: Int) : this(...) { }`, named `<init>`.
    fn secondary_constructor(&mut self, node: Node<'_>, owner: usize) {
        let at = line(node);
        let index = self.declare("<init>", DefKind::Function, Some(owner), node);
        let annotations = self.annotations(node);
        let saved = self.code.begin(false);
        let mut params = vec![this()];
        let mut variadic = false;
        let mut body = Vec::new();
        for part in children(node) {
            match part.kind() {
                "function_value_parameters" => {
                    params.extend(self.parameters(part));
                    variadic = self.variadic(part);
                }
                "constructor_delegation_call" => {
                    let delegate = if has_token(part, self.source, "super") {
                        "super"
                    } else {
                        "this"
                    };
                    let mut call = vec![ir::Node::named(Kind::Local, line(part), delegate)];
                    for arguments in children(part) {
                        call.extend(self.arguments(arguments));
                    }
                    body.push(ir::Node::new(Kind::Call, line(part)).with(call));
                }
                "statements" => body.push(self.braced(node)),
                _ => {}
            }
        }
        let bindings = self.code.end(saved);
        let decl = &mut self.out.decls[index];
        decl.def.params = params;
        decl.def.constructor = true;
        decl.def.annotations = annotations;
        decl.def.body = Some(ir::Node::ungroup(at, body));
        decl.bindings = bindings;
        decl.variadic = variadic;
    }

    /// What an `override` satisfies, when `node` is marked one.
    fn implements(&self, node: Node<'_>) -> Option<ir::Type> {
        self.has_modifier(node, "override")
            .then(|| self.code.overridden(line(node), "Any"))
            .flatten()
    }

    /// A function: of the module at the top, else of the type `owner`.
    fn function(&mut self, node: Node<'_>, owner: Option<usize>, place: Place) {
        let parts = children(node);
        let parameters = parts
            .iter()
            .position(|part| part.kind() == "function_value_parameters");
        let Some(name) = self.name(node, "simple_identifier") else {
            return;
        };
        let extended = self.receiver(node);
        let index = self.declare(name, DefKind::Function, owner, node);
        let annotations = self.annotations(node);
        let implements = self.implements(node);
        let returned = parameters.and_then(|start| {
            parts[start..]
                .iter()
                .find(|part| TYPES.contains(&part.kind()))
                .copied()
        });
        let ty = returned.map(|ty| self.ty(ty));
        let bounds = self.type_parameters(node);
        // `fun <T> first(xs: List<T>): T` returns what each call gives `T`.
        let generics = self.generics.len();
        self.generics.extend(self.type_parameter_names(node));
        if ty.as_ref().is_some_and(|ty| {
            ty.walk()
                .iter()
                .any(|part| self.generics.contains(&part.name))
        }) {
            self.out.opaque.push(index);
        }
        self.generics.truncate(generics);
        let is_static = matches!(place, Place::Top | Place::Static);
        let saved = self.code.begin(is_static);
        let mut params = Vec::new();
        let extension = extended.is_some();
        if let Some(extended) = extended {
            self.extended
                .push((name.to_owned(), unasked(extended.clone())));
            params.push(extended_this(extended));
        } else if !is_static {
            params.push(this());
        }
        self.context_parameters(node);
        let mut variadic = false;
        if let Some(start) = parameters {
            params.extend(self.parameters(parts[start]));
            variadic = self.variadic(parts[start]);
        }
        let body = parts
            .iter()
            .find(|part| part.kind() == "function_body")
            .map(|body| self.function_body(*body));
        if extension {
            self.extended.pop();
        }
        let bindings = self.code.end(saved);
        let decl = &mut self.out.decls[index];
        decl.def.params = params;
        decl.def.ty = ty;
        decl.def.bounds = bounds;
        decl.def.annotations = annotations;
        decl.def.implements = implements;
        decl.def.body = body;
        decl.bindings = bindings;
        decl.variadic = variadic;
    }

    /// `context(store: Store)`: locals of the function's body, of their types.
    /// Callers pass them from their own context.
    fn context_parameters(&mut self, node: Node<'_>) {
        let parameters: Vec<Node<'_>> = children(node)
            .into_iter()
            .filter(|child| child.kind() == "modifiers")
            .flat_map(children)
            .filter(|modifier| modifier.kind() == "context_receiver")
            .flat_map(children)
            .filter(|parameter| parameter.kind() == "parameter")
            .collect();
        for parameter in parameters {
            let Some(name) = self.name(parameter, "simple_identifier") else {
                continue;
            };
            let ty = children(parameter)
                .into_iter()
                .find(|part| TYPES.contains(&part.kind()))
                .map(|ty| self.ty(ty));
            self.code.bind(name, ty, None);
        }
    }

    /// `{ ... }`, or `= value`, which returns it.
    pub fn function_body(&mut self, body: Node<'_>) -> ir::Node {
        let at = line(body);
        match children(body).first() {
            Some(value) if has_token(body, self.source, "=") => {
                let value = self.expr(*value);
                ir::Node::new(Kind::Return, at).with(vec![value])
            }
            _ => self.block(body),
        }
    }

    /// Whether a parameter of a list is a `vararg`.
    fn variadic(&self, list: Node<'_>) -> bool {
        children(list)
            .into_iter()
            .filter(|part| part.kind() == "parameter_modifiers")
            .flat_map(children)
            .any(|modifier| self.text(modifier) == "vararg")
    }

    /// The parameters of a list, each declared a local of the code after
    /// it, with its default.
    pub fn parameters(&mut self, list: Node<'_>) -> Vec<ir::Param> {
        let mut params: Vec<ir::Param> = Vec::new();
        let mut spread = false;
        for part in children(list) {
            match part.kind() {
                "parameter_modifiers" => {
                    spread |= children(part)
                        .into_iter()
                        .any(|modifier| self.text(modifier) == "vararg")
                }
                "parameter" => {
                    let inner = children(part);
                    let Some(name) = self.name(part, "simple_identifier") else {
                        continue;
                    };
                    let name = name.to_owned();
                    let mut ty = inner
                        .iter()
                        .find(|part| TYPES.contains(&part.kind()))
                        .map(|ty| self.ty(*ty));
                    if std::mem::take(&mut spread) {
                        ty = ty.map(|ty| expr::array_of(ty, line(part)));
                    }
                    self.code.declare(&name);
                    params.push(ir::Param {
                        name,
                        ty,
                        receiver: false,
                        passing: None,
                        default: None,
                    });
                }
                _ => {
                    let default = self.expr(part);
                    if let Some(last) = params.last_mut() {
                        last.default = Some(default);
                    }
                }
            }
        }
        params
    }

    /// A property: a constant of the module at the top; else a field of
    /// the type `owner`, or a constant when it is a static `val`; or a
    /// function when a getter gives its value. What a setter runs goes to
    /// `parts`.
    fn property(
        &mut self,
        node: Node<'_>,
        owner: Option<usize>,
        place: Place,
        constructor: &[String],
        parts: &mut Vec<ir::Node>,
    ) {
        let Some(declaration) = children(node)
            .into_iter()
            .find(|part| part.kind() == "variable_declaration")
        else {
            return;
        };
        let Some(name) = self.name(declaration, "simple_identifier") else {
            return;
        };
        let extended = self.receiver(node);
        let value = self.property_value(node);
        // Without a type written, what follows `=` says it; what follows
        // `by` holds the value, and is not it.
        let delegated = children(node)
            .into_iter()
            .any(|part| part.kind() == "property_delegate");
        let ty = children(declaration)
            .into_iter()
            .find(|part| TYPES.contains(&part.kind()))
            .map(|ty| self.ty(ty))
            .or_else(|| {
                value
                    .filter(|_| !delegated)
                    .and_then(|value| self.value_type(value))
            });
        let accessors = accessors(node);
        let getter = accessors
            .iter()
            .find(|part| part.kind() == "getter")
            .and_then(|getter| {
                children(*getter)
                    .into_iter()
                    .find(|part| part.kind() == "function_body")
            });
        let abstract_member = place == Place::Interface && value.is_none();
        let val = self.binding(node) == Some("val");
        let is_static = matches!(place, Place::Top | Place::Static);
        let getter_like = getter.is_some() || extended.is_some() || abstract_member;
        let kind = if getter_like {
            DefKind::Function
        } else if place == Place::Top || (place == Place::Static && val) {
            DefKind::Constant
        } else {
            DefKind::Field
        };
        let index = self.declare(name, kind, owner, node);
        if delegated {
            self.out.opaque.push(index);
        }
        let annotations = self.annotations(node);
        let implements = self.implements(node);
        let saved = self.code.begin(is_static && extended.is_none());
        let mut params = Vec::new();
        if let Some(extended) = extended {
            params.push(extended_this(extended));
        } else if getter_like && !is_static {
            params.push(this());
        }
        let body = match getter {
            // The getter reads what the initializer stores as `field`.
            Some(getter) => {
                self.code.bind("field", ty.clone(), None);
                Some(self.function_body(getter))
            }
            None => {
                for name in constructor {
                    self.code.declare(name);
                }
                value.map(|value| self.expr(value))
            }
        };
        let bindings = self.code.end(saved);
        if let (Some(_), Some(value)) = (getter, value) {
            let saved = self.code.begin(is_static);
            for name in constructor {
                self.code.declare(name);
            }
            parts.push(self.expr(value));
            self.code.end(saved);
        }
        if let Some(setter) = accessors.iter().find(|part| part.kind() == "setter") {
            let pieces = children(*setter);
            if let Some(body) = pieces.iter().find(|part| part.kind() == "function_body") {
                let saved = self.code.begin(is_static);
                let parameter = pieces
                    .iter()
                    .find(|part| part.kind() == "parameter_with_optional_type")
                    .and_then(|parameter| self.name(*parameter, "simple_identifier"))
                    .unwrap_or("value");
                self.code.bind(parameter, ty.clone(), None);
                self.code.bind("field", ty.clone(), None);
                parts.push(self.function_body(*body));
                self.code.end(saved);
            }
        }
        let decl = &mut self.out.decls[index];
        decl.def.ty = ty;
        decl.def.params = params;
        decl.def.annotations = annotations;
        decl.def.implements = implements;
        decl.def.body = body;
        decl.bindings = bindings;
    }

    /// What gives a property its value: what follows its `=` or its `by`.
    pub fn property_value<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        let mut cursor = node.walk();
        let mut after = false;
        for child in node.children(&mut cursor) {
            if child.kind() == "property_delegate" {
                return children(child).into_iter().next();
            }
            if after && child.is_named() && !child.kind().contains("comment") {
                return Some(child);
            }
            after |= !child.is_named() && self.text(child) == "=";
        }
        None
    }

    /// `typealias Items = List<Item>`: a type that is what it stands for.
    fn type_alias(&mut self, node: Node<'_>, owner: Option<usize>) {
        let Some(name) = self.name(node, "type_identifier") else {
            return;
        };
        let index = self.declare(name, DefKind::Type, owner, node);
        let bounds = self.type_parameters(node);
        let ty = children(node)
            .into_iter()
            .find(|part| TYPES.contains(&part.kind()))
            .map(|ty| self.ty(ty));
        let def = &mut self.out.decls[index].def;
        def.ty = ty;
        def.bounds = bounds;
    }

    /// The body of an object written in code, or an enum entry's: an
    /// `other` named `class` holding what its members run, each function
    /// as a closure. Its members are reached through its own `this`, in a
    /// lambda around it too.
    pub fn anonymous(&mut self, body: Node<'_>) -> ir::Node {
        let members = children(body);
        let class = self.class(self.code.class_path(), &members, false);
        self.code.enter_class(class);
        let mut parts = Vec::new();
        for member in members {
            match member.kind() {
                "function_declaration" => parts.push(self.function_literal(member)),
                "property_declaration" | "anonymous_initializer" => {
                    self.statement(member, &mut parts);
                }
                _ => {}
            }
        }
        self.code.leave_class();
        ir::Node::named(Kind::Other, line(body), "class").with(parts)
    }
}

/// The `this` an extension takes: the first parameter, of the type it
/// extends, and no receiver.
fn extended_this(extended: ir::Type) -> ir::Param {
    ir::Param {
        name: "this".to_owned(),
        ty: Some(extended),
        receiver: false,
        passing: Some(ir::Passing::Object),
        default: None,
    }
}

/// The getter and setter of the property `node`: its own, and those written
/// on the lines after it, which the grammar reads as the next members.
fn accessors(node: Node<'_>) -> Vec<Node<'_>> {
    let mut found: Vec<Node<'_>> = children(node)
        .into_iter()
        .filter(|part| matches!(part.kind(), "getter" | "setter"))
        .collect();
    let mut next = node.next_named_sibling();
    while let Some(sibling) = next {
        match sibling.kind() {
            "getter" | "setter" => found.push(sibling),
            kind if kind.contains("comment") => {}
            _ => break,
        }
        next = sibling.next_named_sibling();
    }
    found
}
