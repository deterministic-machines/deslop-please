//! C#'s lowering: one file's syntax to the defs it writes, each with its IR,
//! its namespaces and its `using`s, with no name bound.
//!
//! Classes, structs, records, interfaces, enums, unions and delegates are
//! types, and a type declared in another sits under it. A type declares a field
//! for each name of a field declaration and for each property that only stores a
//! value, or a constant when it is `const` or static and never written again; a
//! variant for each enum member; and a function for each method, constructor,
//! operator and indexer. A property with code of its own, or one an interface
//! or an abstract class declares, is a function that takes `this`: its getter's
//! code, then its setter's. So is an event, which other types only add handlers
//! to. The parameters of a primary constructor are fields, a record's exported.
//! What a static constructor runs, and what a primary one gives its base, is
//! the type's body.
//!
//! An extension method's first parameter is what it is called on, and is no
//! receiver. The members of an `extension` block take the block's.
//!
//! A name written alone is a local or a name: which member of the types around
//! the code it is, only binding knows, since a type's parts may be in several
//! files.

mod expr;
mod types;

use std::cell::RefCell;

use tree_sitter::Node;

use super::discovery::declared_namespace;
use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{
    CSharpDecl, Decl, Import, ImportKind, InlineModule, Lowered, Scope, ask,
};

thread_local! {
    static PARSER: RefCell<tree_sitter::Parser> = RefCell::new({
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .expect("tree-sitter-c-sharp is a linked language");
        parser
    });
}

/// `file`, whose text is `source`, lowered.
pub(super) fn lower(file: &DiscoveredFile, source: &str) -> Lowered {
    let mut lowered = Lowered::new(
        &file.rel_path,
        file.module_id,
        Language::CSharp,
        file.is_test,
        line_count(source),
    );
    lowered.csharp.namespace = declared_namespace(source);
    let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(source, None)) else {
        return lowered;
    };
    let mut lowerer = Lowerer {
        source,
        out: lowered,
        scope: Scope::File,
        locals: Vec::new(),
        generics: Vec::new(),
        bound: Vec::new(),
        returns: None,
        supertypes: Vec::new(),
    };
    lowerer.unit(tree.root_node());
    lowerer.out
}

struct Lowerer<'s> {
    source: &'s str,
    out: Lowered,
    /// The namespace the code is in.
    scope: Scope,
    /// The locals in scope, the innermost last.
    locals: Vec<&'s str>,
    /// The type parameters in scope.
    generics: Vec<&'s str>,
    /// What each `?.` around the code is reached through, the innermost last.
    bound: Vec<ir::Node>,
    /// What the function around the code returns: what `return new()` makes.
    returns: Option<ir::Type>,
    /// What the type around the code extends and implements.
    supertypes: Vec<ir::Type>,
}

/// The parts of `node`, comments and preprocessor directives left out. `this`
/// and `base` are values the grammar gives no name.
fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| {
            let kind = child.kind();
            if child.is_named() {
                kind != "comment" && !kind.starts_with("preproc_")
            } else {
                matches!(kind, "this" | "base")
            }
        })
        .collect()
}

fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| child.kind() == kind)
}

fn line(node: Node<'_>) -> u32 {
    (node.start_position().row as u32).saturating_add(1)
}

/// The line a declaration is written on, past its attributes.
fn def_line(node: Node<'_>) -> u32 {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| !matches!(child.kind(), "attribute_list" | "comment"))
        .map_or_else(|| line(node), line)
}

/// A node of `kind` named `name`, holding `children`.
fn tree(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    ir::Node::named(kind, line, name).with(children)
}

/// A node that asks binding what it names.
fn asking(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    let mut found = tree(kind, line, name, children);
    found.symbol = ask();
    found
}

/// The receiver of an instance member of a type, a value or an object.
fn this(object: bool) -> ir::Param {
    ir::Param {
        name: "this".to_owned(),
        ty: None,
        receiver: true,
        passing: object.then_some(ir::Passing::Object),
        default: None,
    }
}

/// The type a member is written in.
#[derive(Clone, Copy)]
struct Owner {
    decl: usize,
    interface: bool,
    /// Its values are references to objects.
    object: bool,
}

impl<'s> Lowerer<'s> {
    fn text(&self, node: Node<'_>) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    /// An identifier, without the `@` that lets a keyword be one.
    fn name(&self, node: Node<'_>) -> &'s str {
        let text = self.text(node);
        text.strip_prefix('@').unwrap_or(text)
    }

    fn field_name(&self, node: Node<'_>, field: &str) -> Option<&'s str> {
        node.child_by_field_name(field).map(|name| self.name(name))
    }

    fn has_modifier(&self, node: Node<'_>, word: &str) -> bool {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .any(|child| child.kind() == "modifier" && self.text(child) == word)
    }

    /// A file: its namespaces and types, and the statements a program may have
    /// at its top, which are the file's body.
    fn unit(&mut self, root: Node<'_>) {
        self.scope = self.namespace("", 1);
        let nodes = children(root);
        let statements: Vec<Node<'_>> = nodes
            .iter()
            .filter(|node| node.kind() == "global_statement")
            .flat_map(|node| children(*node))
            .collect();
        for node in nodes {
            self.top_level(node, "");
        }
        if let Some(first) = statements.first() {
            let body = self.statements(line(*first), &statements);
            self.out.bodies.push((self.scope, body));
        }
    }

    /// A declaration written straight in the namespace `inside`.
    fn top_level(&mut self, node: Node<'_>, inside: &str) {
        match node.kind() {
            "using_directive" => self.using(node),
            "namespace_declaration" | "file_scoped_namespace_declaration" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return;
                };
                let (name, _) = self.path(name);
                let whole = if inside.is_empty() {
                    name
                } else {
                    format!("{inside}.{name}")
                };
                let around = self.scope;
                self.scope = self.namespace(&whole, line(node));
                let members = match node.child_by_field_name("body") {
                    Some(body) => children(body),
                    None => children(node),
                };
                for member in members {
                    self.top_level(member, &whole);
                }
                self.scope = around;
            }
            _ => {
                self.type_declaration(node, None);
            }
        }
    }

    /// The scope of the namespace whose whole name is `name`.
    fn namespace(&mut self, name: &str, line: u32) -> Scope {
        if name == self.out.csharp.namespace {
            return Scope::File;
        }
        let modules = &mut self.out.inline_modules;
        let index = modules
            .iter()
            .position(|module| module.name == name)
            .unwrap_or_else(|| {
                modules.push(InlineModule {
                    parent: Scope::File,
                    name: name.to_owned(),
                    test: self.out.test,
                    line,
                });
                modules.len() - 1
            });
        Scope::Inline(index)
    }

    /// `using a.B;` and `using static a.B.C;` bring in what `a.B` or `C`
    /// holds, `using X = a.B.C;` one name. A `global` one is every file's of
    /// the project.
    fn using(&mut self, node: Node<'_>) {
        let alias = node.child_by_field_name("name");
        let Some(target) = children(node)
            .into_iter()
            .rfind(|child| Some(*child) != alias)
        else {
            return;
        };
        if !matches!(
            target.kind(),
            "identifier" | "qualified_name" | "generic_name" | "alias_qualified_name"
        ) {
            return;
        }
        let (specifier, _) = self.path(target);
        let mut path: Vec<String> = specifier.split('.').map(str::to_owned).collect();
        let kind = match alias {
            None => ImportKind::Glob,
            Some(alias) => {
                let Some(name) = path.pop() else { return };
                ImportKind::Named {
                    name,
                    alias: Some(self.name(alias).to_owned()),
                }
            }
        };
        self.out.imports.push(Import {
            scope: Scope::File,
            path,
            specifier: Some(specifier),
            kind,
            reexport: child_of_kind(node, "global").is_some(),
        });
    }

    /// A def of the file, written at `line` in `parent`, with nothing bound.
    /// It is exported when it says so and what it is written in is.
    fn push(
        &mut self,
        name: &str,
        kind: DefKind,
        line: u32,
        parent: Option<usize>,
        exported: bool,
    ) -> usize {
        let mut def = ir::Def::new(String::new(), kind, name);
        def.file = Some(self.out.path.clone());
        def.line = line;
        def.test = self.out.test;
        def.exported = exported && parent.is_none_or(|parent| self.out.decls[parent].def.exported);
        self.out.csharp.decls.push(CSharpDecl::default());
        self.out.decls.push(Decl {
            scope: self.scope,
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

    /// Whether code outside the assembly, or outside the type it is written
    /// in, can name the member `node`.
    fn exported(&self, node: Node<'_>, interface: bool) -> bool {
        if self.has_modifier(node, "public") || self.has_modifier(node, "protected") {
            // `private protected` stays in the assembly.
            return !self.has_modifier(node, "private");
        }
        interface && !self.has_modifier(node, "private") && !self.has_modifier(node, "internal")
    }

    /// The attributes written on `node`: each its name, or a call of it with
    /// its arguments.
    fn attributes(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let attributes: Vec<Node<'_>> = children(node)
            .into_iter()
            .filter(|child| child.kind() == "attribute_list")
            .flat_map(children)
            .filter(|child| child.kind() == "attribute")
            .collect();
        attributes
            .into_iter()
            .filter_map(|attribute| {
                let at = line(attribute);
                let name = self.type_name(attribute.child_by_field_name("name")?);
                let Some(arguments) = child_of_kind(attribute, "attribute_argument_list") else {
                    return Some(name);
                };
                let mut parts = vec![name];
                for argument in children(arguments) {
                    let named = argument.child_by_field_name("name");
                    let value = children(argument)
                        .into_iter()
                        .rfind(|part| Some(*part) != named)
                        .map(|value| self.expr(value));
                    parts.extend(match named {
                        Some(named) => Some(tree(
                            Kind::Other,
                            at,
                            "=",
                            std::iter::once(ir::Node::named(Kind::Lit, at, self.name(named)))
                                .chain(value)
                                .collect(),
                        )),
                        None => value,
                    });
                }
                Some(ir::Node::new(Kind::Call, at).with(parts))
            })
            .collect()
    }

    /// A type and everything it declares, under `parent` when it is written
    /// in one.
    fn type_declaration(&mut self, node: Node<'_>, parent: Option<Owner>) -> Option<usize> {
        let kind = node.kind();
        if !matches!(
            kind,
            "class_declaration"
                | "struct_declaration"
                | "record_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "union_declaration"
                | "delegate_declaration"
        ) {
            return None;
        }
        let name = self.field_name(node, "name")?;
        let exported = self.exported(node, parent.is_some_and(|parent| parent.interface));
        let index = self.push(
            name,
            DefKind::Type,
            def_line(node),
            parent.map(|parent| parent.decl),
            exported,
        );
        let generics = self.generics.len();
        let locals = std::mem::take(&mut self.locals);
        let arity = self.type_parameters(node);
        let annotations = self.attributes(node);
        let mut bounds = self.constraints(node);
        let mut parts = Vec::new();
        let value = matches!(kind, "struct_declaration" | "union_declaration")
            || (kind == "record_declaration" && child_of_kind(node, "struct").is_some());
        let owner = Owner {
            decl: index,
            interface: kind == "interface_declaration",
            object: !value,
        };
        self.out.csharp.decls[index] = CSharpDecl {
            arity,
            partial: self.has_modifier(node, "partial"),
            interface: owner.interface,
            ..CSharpDecl::default()
        };
        let mut supertypes = Vec::new();
        for base in child_of_kind(node, "base_list")
            .map(children)
            .unwrap_or_default()
        {
            match base.kind() {
                // What an enum's values are stored as.
                "predefined_type" => {}
                "argument_list" => parts.push(self.base_arguments(base)),
                "primary_constructor_base_type" => {
                    supertypes.extend(base.child_by_field_name("type").map(|ty| self.ty(ty)));
                    parts.extend(
                        child_of_kind(base, "argument_list").map(|list| self.base_arguments(list)),
                    );
                }
                _ => supertypes.push(self.ty(base)),
            }
        }
        bounds.extend(supertypes.iter().cloned());
        self.out.decls[index].supertypes = supertypes.clone();
        let supertypes = std::mem::replace(&mut self.supertypes, supertypes);
        let members = node
            .child_by_field_name("body")
            .map(children)
            .unwrap_or_default();
        if kind == "delegate_declaration" {
            bounds.extend(node.child_by_field_name("type").map(|ty| self.ty(ty)));
            if let Some(list) = node.child_by_field_name("parameters") {
                let (params, _) = self.parameters(list);
                bounds.extend(params.into_iter().filter_map(|param| param.ty));
            }
        } else if let Some(list) = child_of_kind(node, "parameter_list") {
            self.primary_parameters(list, owner, kind == "record_declaration", &members);
        }
        if let Some(cases) = node.child_by_field_name("cases") {
            bounds.extend(children(cases).into_iter().map(|ty| self.ty(ty)));
        }
        for member in members {
            self.member(member, owner, &mut parts);
        }
        self.supertypes = supertypes;
        self.locals = locals;
        self.generics.truncate(generics);
        let def = &mut self.out.decls[index].def;
        def.annotations = annotations;
        def.bounds = bounds;
        def.instances = match kind {
            "enum_declaration" => Some(ir::Sharing::Constant),
            _ => owner.object.then_some(ir::Sharing::Object),
        };
        def.body = Some(ir::Node::new(Kind::Block, line(node)).with(parts));
        Some(index)
    }

    /// `class Ring(int size) : Buffer(size)`: a call of the base.
    fn base_arguments(&mut self, list: Node<'_>) -> ir::Node {
        let at = line(list);
        let mut parts = vec![ir::Node::named(Kind::Local, at, "base")];
        parts.extend(self.arguments(list));
        ir::Node::new(Kind::Call, at).with(parts)
    }

    /// A field for each parameter of a primary constructor: every member of
    /// the type may read it. A record's is a property, unless the record
    /// writes that itself.
    fn primary_parameters(
        &mut self,
        list: Node<'_>,
        owner: Owner,
        record: bool,
        members: &[Node<'_>],
    ) {
        let (params, _) = self.parameters(list);
        self.locals.clear();
        for param in params {
            let written = members.iter().any(|member| {
                member.kind() == "property_declaration"
                    && self.field_name(*member, "name") == Some(param.name.as_str())
            });
            if record && written {
                continue;
            }
            let field = self.push(
                &param.name,
                DefKind::Field,
                line(list),
                Some(owner.decl),
                record,
            );
            self.out.csharp.decls[field].component = record;
            let def = &mut self.out.decls[field].def;
            def.ty = param.ty;
            def.body = param.default;
        }
    }

    /// A member of the type `owner`; what it runs outside any def goes to
    /// `parts`.
    fn member(&mut self, node: Node<'_>, owner: Owner, parts: &mut Vec<ir::Node>) {
        match node.kind() {
            "field_declaration" => self.field(node, owner),
            "event_field_declaration" => self.event(node, owner),
            "event_declaration" | "indexer_declaration" => self.property(node, owner, None),
            "property_declaration" => {
                if self.stores(node, owner) {
                    self.stored_property(node, owner);
                } else {
                    self.property(node, owner, None);
                }
            }
            "constructor_declaration" if self.has_modifier(node, "static") => {
                parts.extend(self.function_body(node, true));
                self.locals.clear();
            }
            "method_declaration"
            | "constructor_declaration"
            | "destructor_declaration"
            | "operator_declaration"
            | "conversion_operator_declaration" => self.function(node, owner, None),
            "extension_declaration" => self.extension(node, owner),
            "enum_member_declaration" => {
                let Some(name) = self.field_name(node, "name") else {
                    return;
                };
                let index = self.push(
                    name,
                    DefKind::Variant,
                    def_line(node),
                    Some(owner.decl),
                    true,
                );
                self.out.decls[index].def.annotations = self.attributes(node);
                if let Some(value) = node.child_by_field_name("value") {
                    let value = self.expr(value);
                    parts.push(tree(Kind::Other, line(node), name, vec![value]));
                }
            }
            _ => {
                self.type_declaration(node, Some(owner));
            }
        }
    }

    /// The kind of a stored member: a constant when nothing writes it again.
    fn stored(&self, node: Node<'_>, writable: bool) -> DefKind {
        if self.has_modifier(node, "const") || (self.has_modifier(node, "static") && !writable) {
            DefKind::Constant
        } else {
            DefKind::Field
        }
    }

    fn field(&mut self, node: Node<'_>, owner: Owner) {
        let Some(declaration) = child_of_kind(node, "variable_declaration") else {
            return;
        };
        let kind = self.stored(node, !self.has_modifier(node, "readonly"));
        let exported = self.exported(node, owner.interface);
        let mut annotations = self.attributes(node);
        let ty = declaration
            .child_by_field_name("type")
            .and_then(|ty| self.declared(ty));
        for declarator in children(declaration) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            let Some(name) = self.field_name(declarator, "name") else {
                continue;
            };
            let index = self.push(name, kind, line(declarator), Some(owner.decl), exported);
            let body = self.initializer(declarator, ty.as_ref());
            self.locals.clear();
            let def = &mut self.out.decls[index].def;
            def.ty = ty.clone();
            def.body = body;
            def.annotations = std::mem::take(&mut annotations);
        }
    }

    /// What a declarator gives the name it declares.
    fn initializer(&mut self, declarator: Node<'_>, ty: Option<&ir::Type>) -> Option<ir::Node> {
        let name = declarator.child_by_field_name("name");
        children(declarator)
            .into_iter()
            .rfind(|part| Some(*part) != name && part.kind() != "bracketed_argument_list")
            .map(|value| self.typed(value, ty))
    }

    /// `event EventHandler Changed;`: a function for each name.
    fn event(&mut self, node: Node<'_>, owner: Owner) {
        let Some(declaration) = child_of_kind(node, "variable_declaration") else {
            return;
        };
        let exported = self.exported(node, owner.interface);
        let mut annotations = self.attributes(node);
        let ty = declaration
            .child_by_field_name("type")
            .map(|ty| self.ty(ty));
        for declarator in children(declaration) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            let Some(name) = self.field_name(declarator, "name") else {
                continue;
            };
            let index = self.push(
                name,
                DefKind::Function,
                line(declarator),
                Some(owner.decl),
                exported,
            );
            let receiver = (!self.has_modifier(node, "static")).then(|| this(owner.object));
            let def = &mut self.out.decls[index].def;
            def.ty = ty.clone();
            def.params = receiver.into_iter().collect();
            def.annotations = std::mem::take(&mut annotations);
        }
    }

    /// Whether a property only stores a value: its accessors have no code, and
    /// it is no other type's to write.
    fn stores(&self, node: Node<'_>, owner: Owner) -> bool {
        let Some(accessors) = node.child_by_field_name("accessors") else {
            return false;
        };
        let declared_only = owner.interface && !self.has_modifier(node, "static")
            || self.has_modifier(node, "abstract")
            || self.has_modifier(node, "extern")
            || (self.has_modifier(node, "partial") && node.child_by_field_name("value").is_none());
        !declared_only
            && children(accessors)
                .iter()
                .all(|accessor| accessor.child_by_field_name("body").is_none())
    }

    fn stored_property(&mut self, node: Node<'_>, owner: Owner) {
        let Some(name) = self.field_name(node, "name") else {
            return;
        };
        let writable = node
            .child_by_field_name("accessors")
            .map(children)
            .unwrap_or_default()
            .iter()
            .filter_map(|accessor| accessor.child_by_field_name("name"))
            .any(|accessor| self.text(accessor) == "set");
        let index = self.push(
            name,
            self.stored(node, writable),
            def_line(node),
            Some(owner.decl),
            self.exported(node, owner.interface),
        );
        let annotations = self.attributes(node);
        let ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
        let body = node
            .child_by_field_name("value")
            .map(|value| self.typed(value, ty.as_ref()));
        self.locals.clear();
        let def = &mut self.out.decls[index].def;
        def.ty = ty;
        def.body = body;
        def.annotations = annotations;
    }

    /// A property, an indexer or an event with code of its own: one function
    /// of what its accessors run. `on` is what an `extension` block's is
    /// called on.
    fn property(&mut self, node: Node<'_>, owner: Owner, on: Option<&ir::Param>) {
        let name = match node.kind() {
            "indexer_declaration" => "this[]",
            _ => match self.field_name(node, "name") {
                Some(name) => name,
                None => return,
            },
        };
        let index = self.push(
            name,
            DefKind::Function,
            def_line(node),
            Some(owner.decl),
            self.exported(node, owner.interface),
        );
        self.out.csharp.decls[index].partial = self.has_modifier(node, "partial");
        let annotations = self.attributes(node);
        let implements = self.implements(node);
        let ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
        let mut params = self.receiver(node, owner, on, index);
        if let Some(list) = node.child_by_field_name("parameters") {
            params.extend(self.parameters(list).0);
        }
        let returns = std::mem::replace(&mut self.returns, ty.clone());
        let mut bodies = Vec::new();
        // An indexer or a property may be its getter alone: `=> items[at]`.
        if let Some(value) = node.child_by_field_name("value") {
            bodies.push(self.arrow(value, true));
        }
        let mut setter = false;
        for accessor in node
            .child_by_field_name("accessors")
            .map(children)
            .unwrap_or_default()
        {
            let Some(body) = accessor.child_by_field_name("body") else {
                continue;
            };
            let getter = accessor
                .child_by_field_name("name")
                .is_some_and(|name| self.text(name) == "get");
            let locals = self.locals.len();
            // `field` is what the compiler stores the property in.
            self.locals.push("field");
            if !getter {
                setter = true;
                self.locals.push("value");
            }
            bodies.push(match body.kind() {
                "arrow_expression_clause" => self.arrow(body, getter),
                _ => self.block(body),
            });
            self.locals.truncate(locals);
        }
        self.returns = returns;
        self.locals.clear();
        if setter {
            params.push(ir::Param {
                name: "value".to_owned(),
                // The property's own type says it, and names what it names.
                ty: None,
                receiver: false,
                passing: None,
                default: None,
            });
        }
        let def = &mut self.out.decls[index].def;
        def.annotations = annotations;
        def.implements = implements;
        def.ty = ty;
        def.params = params;
        def.body = match bodies.len() {
            0 => None,
            1 => bodies.pop(),
            _ => Some(ir::Node::new(Kind::Block, line(node)).with(bodies)),
        };
    }

    /// What the member `index` is reached through: `this`, what the member of
    /// an `extension` block is called on, or nothing for a static one.
    fn receiver(
        &mut self,
        node: Node<'_>,
        owner: Owner,
        on: Option<&ir::Param>,
        index: usize,
    ) -> Vec<ir::Param> {
        if self.has_modifier(node, "static") {
            return Vec::new();
        }
        match on {
            Some(on) => {
                self.out.csharp.decls[index].extension = true;
                vec![on.clone()]
            }
            None => vec![this(owner.object)],
        }
    }

    /// The type a member is written to satisfy: the interface it names, or for
    /// an `override` what its type extends.
    fn implements(&mut self, node: Node<'_>) -> Option<ir::Type> {
        if let Some(interface) = child_of_kind(node, "explicit_interface_specifier") {
            return children(interface).first().map(|ty| self.ty(*ty));
        }
        if !self.has_modifier(node, "override") {
            return None;
        }
        let at = line(node);
        // The type's bounds already name them.
        let mut named = self
            .supertypes
            .iter()
            .map(|ty| ir::Type::new(ty.name.as_str(), at));
        Some(match (named.next(), named.next()) {
            (None, _) => ir::Type::new("object", at),
            (Some(only), None) => only,
            (Some(first), Some(second)) => {
                let mut union = ir::Type::new("|", at).formed(ir::Form::Union);
                union.args = [first, second].into_iter().chain(named).collect();
                union
            }
        })
    }

    /// A method, a constructor, a finalizer or an operator of the type `owner`.
    /// `on` is what an `extension` block's is called on.
    fn function(&mut self, node: Node<'_>, owner: Owner, on: Option<&ir::Param>) {
        let constructor = node.kind() == "constructor_declaration";
        let name = match node.kind() {
            "constructor_declaration" => "<init>".to_owned(),
            "destructor_declaration" => "Finalize".to_owned(),
            "operator_declaration" => {
                let operator = node.child_by_field_name("operator");
                format!("operator {}", operator.map_or("", |op| self.text(op)))
            }
            "conversion_operator_declaration" => {
                let ty = node.child_by_field_name("type");
                format!("operator {}", ty.map_or("", |ty| self.text(ty)))
            }
            _ => match self.field_name(node, "name") {
                Some(name) => name.to_owned(),
                None => return,
            },
        };
        let index = self.push(
            &name,
            DefKind::Function,
            def_line(node),
            Some(owner.decl),
            self.exported(node, owner.interface),
        );
        let generics = self.generics.len();
        let arity = self.type_parameters(node);
        let annotations = self.attributes(node);
        let implements = self.implements(node);
        let ty = ["returns", "type"]
            .iter()
            .find_map(|field| node.child_by_field_name(field))
            .map(|ty| self.ty(ty));
        let bounds = self.constraints(node);
        let mut params = self.receiver(node, owner, on, index);
        let mut variadic = false;
        if let Some(list) = node.child_by_field_name("parameters") {
            let (listed, any) = self.parameters(list);
            params.extend(listed);
            variadic = any;
            let extends = children(list)
                .first()
                .is_some_and(|first| self.has_modifier(*first, "this"));
            self.out.csharp.decls[index].extension |= extends;
        }
        self.out.csharp.decls[index].arity = arity;
        self.out.csharp.decls[index].partial = self.has_modifier(node, "partial");
        let nothing = ty.as_ref().is_none_or(|ty| ty.name == "void");
        let returns = std::mem::replace(&mut self.returns, ty.clone());
        let body = self.function_body(node, nothing);
        self.returns = returns;
        self.locals.clear();
        self.generics.truncate(generics);
        let decl = &mut self.out.decls[index];
        decl.variadic = variadic;
        decl.def.params = params;
        decl.def.constructor = constructor;
        decl.def.ty = ty;
        decl.def.bounds = bounds;
        decl.def.annotations = annotations;
        decl.def.implements = implements;
        decl.def.body = body;
    }

    /// The code of a function, after the constructor it runs first.
    /// `nothing`: it returns no value.
    fn function_body(&mut self, node: Node<'_>, nothing: bool) -> Option<ir::Node> {
        let first = child_of_kind(node, "constructor_initializer").map(|initializer| {
            let at = line(initializer);
            let base = child_of_kind(initializer, "base").is_some();
            let callee = if base { "base" } else { "this" };
            let mut parts = vec![ir::Node::named(Kind::Local, at, callee)];
            parts.extend(
                child_of_kind(initializer, "argument_list")
                    .map_or_else(Vec::new, |list| self.arguments(list)),
            );
            ir::Node::new(Kind::Call, at).with(parts)
        });
        let body = node.child_by_field_name("body")?;
        let mut lowered = match body.kind() {
            "arrow_expression_clause" => self.arrow(body, !nothing),
            _ => self.block(body),
        };
        if let Some(first) = first {
            lowered.children.insert(0, first);
        }
        Some(lowered)
    }

    /// `=> value`: a block that returns the value, or only runs it.
    fn arrow(&mut self, clause: Node<'_>, returned: bool) -> ir::Node {
        let at = line(clause);
        let returns = self.returns.clone();
        let mut parts: Vec<ir::Node> = children(clause)
            .into_iter()
            .map(|value| self.typed(value, returns.as_ref()))
            .collect();
        if returned {
            parts = vec![ir::Node::new(Kind::Return, at).with(vec![ir::Node::ungroup(at, parts)])];
        }
        ir::Node::new(Kind::Block, at).with(parts)
    }

    /// `extension(Queue queue) { ... }`: functions called on a `Queue`. One
    /// that names no parameter only adds static members.
    fn extension(&mut self, node: Node<'_>, owner: Owner) {
        let generics = self.generics.len();
        self.type_parameters(node);
        let on = child_of_kind(node, "receiver_parameter").and_then(|receiver| {
            let ty = receiver.child_by_field_name("type").map(|ty| self.ty(ty));
            Some(ir::Param {
                name: self.field_name(receiver, "name")?.to_owned(),
                ty,
                receiver: false,
                passing: None,
                default: None,
            })
        });
        let name = child_of_kind(node, "receiver_parameter")
            .and_then(|receiver| self.field_name(receiver, "name"));
        for member in child_of_kind(node, "extension_body")
            .map(children)
            .unwrap_or_default()
        {
            self.locals.extend(name);
            match member.kind() {
                "property_declaration" | "indexer_declaration" => {
                    self.property(member, owner, on.as_ref());
                }
                _ => self.function(member, owner, on.as_ref()),
            }
        }
        self.generics.truncate(generics);
    }

    /// The parameters of a list, each declared a local of the code after it,
    /// and whether the last takes any number of arguments.
    fn parameters(&mut self, list: Node<'_>) -> (Vec<ir::Param>, bool) {
        let mut params = Vec::new();
        for parameter in children(list) {
            if parameter.kind() != "parameter" {
                continue;
            }
            let Some(name) = parameter.child_by_field_name("name") else {
                continue;
            };
            let declared = parameter.child_by_field_name("type");
            let ty = declared.map(|ty| self.ty(ty));
            let default = children(parameter)
                .into_iter()
                .rfind(|part| {
                    *part != name
                        && Some(*part) != declared
                        && !matches!(part.kind(), "attribute_list" | "modifier")
                })
                .map(|value| self.expr(value));
            let passing =
                if self.has_modifier(parameter, "ref") || self.has_modifier(parameter, "out") {
                    Some(ir::Passing::MutableBorrow)
                } else if self.has_modifier(parameter, "in") {
                    Some(ir::Passing::SharedBorrow)
                } else {
                    None
                };
            let name = self.name(name);
            self.locals.push(name);
            params.push(ir::Param {
                name: name.to_owned(),
                ty,
                receiver: false,
                passing,
                default,
            });
        }
        // The grammar writes `params Item[] items` straight in the list.
        let rest = list.child_by_field_name("name");
        if let Some(name) = rest {
            let ty = list.child_by_field_name("type").map(|ty| self.ty(ty));
            let name = self.name(name);
            self.locals.push(name);
            params.push(ir::Param {
                name: name.to_owned(),
                ty,
                receiver: false,
                passing: None,
                default: None,
            });
        }
        (params, rest.is_some())
    }

    /// Put a declaration's type parameters in scope: how many there are.
    fn type_parameters(&mut self, node: Node<'_>) -> usize {
        let before = self.generics.len();
        let list = child_of_kind(node, "type_parameter_list");
        for parameter in list.map(children).unwrap_or_default() {
            self.generics.extend(self.field_name(parameter, "name"));
        }
        self.generics.len() - before
    }

    /// The types a declaration's `where` clauses name.
    fn constraints(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        children(node)
            .into_iter()
            .filter(|child| child.kind() == "type_parameter_constraints_clause")
            .flat_map(children)
            .filter_map(|constraint| constraint.child_by_field_name("type"))
            .map(|ty| self.ty(ty))
            .collect()
    }
}
