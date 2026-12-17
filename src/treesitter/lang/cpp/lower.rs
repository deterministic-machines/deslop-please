//! The declarations and executable code visible without preprocessing.
mod body;

use crate::ir::{Def, DefKind, Form, Param, Passing, Sharing, Type};
use crate::treesitter::lang::DiscoveredFile;
use crate::treesitter::line_count;
use crate::treesitter::lowered::{Decl, Import, ImportKind, Lowered, Scope, ask};
use std::cell::RefCell;
use tree_sitter::{Node, Parser};

thread_local! {
    static PARSER: RefCell<Parser> = RefCell::new({
        let mut parser = Parser::new();
        parser.set_language(&tree_sitter_cpp::LANGUAGE.into()).expect("linked C++ grammar");
        parser
    });
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk())
        .filter(|n| n.kind() != "comment")
        .collect()
}

fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    &source[node.byte_range()]
}

fn line(node: Node<'_>) -> u32 {
    node.start_position().row as u32 + 1
}

fn qualified(prefix: &str, name: &str) -> String {
    if prefix.is_empty() || name.starts_with("::") {
        name.trim_start_matches("::").to_owned()
    } else {
        format!("{prefix}::{name}")
    }
}

fn qualified_name(node: Node<'_>, source: &str) -> String {
    text(node, source).split_whitespace().collect()
}

// A conventional whole-file header guard describes the header on first inclusion.
fn top_level<'t>(root: Node<'t>, source: &str) -> Vec<Node<'t>> {
    let nodes = children(root);
    let [guard] = nodes.as_slice() else {
        return nodes;
    };
    if guard.kind() != "preproc_ifdef"
        || guard.child(0).is_none_or(|n| n.kind() != "#ifndef")
        || guard.child_by_field_name("alternative").is_some()
    {
        return nodes;
    }
    let Some(name) = guard.child_by_field_name("name") else {
        return nodes;
    };
    let body = children(*guard);
    if body.iter().find(|n| **n != name).is_some_and(|first| {
        first.kind() == "preproc_def"
            && first
                .child_by_field_name("name")
                .is_some_and(|n| text(n, source) == text(name, source))
    }) {
        return body;
    }
    nodes
}

fn include<'s>(node: Node<'_>, source: &'s str) -> Option<&'s str> {
    let path = node.child_by_field_name("path")?;
    (path.kind() == "string_literal")
        .then(|| text(path, source))?
        .strip_prefix('"')?
        .strip_suffix('"')
}

pub(super) fn includes(source: &str) -> Vec<String> {
    let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(source, None)) else {
        return vec![];
    };
    top_level(tree.root_node(), source)
        .into_iter()
        .filter(|n| n.kind() == "preproc_include")
        .filter_map(|n| include(n, source).map(str::to_owned))
        .collect()
}

pub(super) fn lower(file: &DiscoveredFile, source: &str) -> Lowered {
    let mut out = Lowered::new(
        &file.rel_path,
        file.module_id,
        file.language,
        file.is_test,
        line_count(source),
    );
    if let Some(tree) = PARSER.with(|parser| parser.borrow_mut().parse(source, None)) {
        let mut reader = Reader {
            source,
            out: &mut out,
        };
        for node in top_level(tree.root_node(), source) {
            reader.declaration(node, "", None, true);
        }
    }
    out
}

struct Reader<'s, 'o> {
    source: &'s str,
    out: &'o mut Lowered,
}

fn has_token(node: Node<'_>, source: &str, kind: &str, token: &str) -> bool {
    children(node)
        .iter()
        .any(|n| n.kind() == kind && text(*n, source) == token)
}

// References and parentheses contain an unnamed inner declarator.
fn inner(node: Node<'_>) -> Option<Node<'_>> {
    node.child_by_field_name("declarator").or_else(|| {
        matches!(
            node.kind(),
            "reference_declarator"
                | "abstract_reference_declarator"
                | "parenthesized_declarator"
                | "abstract_parenthesized_declarator"
        )
        .then(|| {
            children(node)
                .into_iter()
                .find(|n| n.kind() != "type_qualifier")
        })
        .flatten()
    })
}

fn declarator_name(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "identifier"
        | "field_identifier"
        | "qualified_identifier"
        | "destructor_name"
        | "operator_name" => Some(node),
        "pointer_declarator"
        | "reference_declarator"
        | "init_declarator"
        | "function_declarator"
        | "parenthesized_declarator"
        | "array_declarator" => declarator_name(inner(node)?),
        _ => None,
    }
}

// The declarator nearest the name determines whether this is a function:
// `int *f()` declares a function and `int (*f)()` declares a pointer.
fn function_declarator(node: Node<'_>) -> Option<Node<'_>> {
    let mut name = declarator_name(node)?;
    while name != node {
        let parent = name.parent()?;
        if parent.kind() != "parenthesized_declarator" {
            return (parent.kind() == "function_declarator").then_some(parent);
        }
        name = parent;
    }
    None
}

// Only cv on the parameter itself is ignored when matching function types.
fn parameter_cv_owner<'t>(param: Node<'t>, mut declarator: Option<Node<'t>>) -> Node<'t> {
    let mut owner = param;
    while let Some(d) = declarator {
        if !matches!(
            d.kind(),
            "identifier" | "parenthesized_declarator" | "abstract_parenthesized_declarator"
        ) {
            owner = d;
        }
        declarator = inner(d);
    }
    owner
}

// Keep token boundaries: `unsigned int` and a type named `unsignedint` are distinct.
fn signature_tokens<'s>(
    node: Node<'_>,
    name: Option<Node<'_>>,
    cv_owner: Node<'_>,
    source: &'s str,
    tokens: &mut Vec<&'s str>,
) {
    if Some(node) == name
        || node.kind() == "comment"
        || (node.kind() == "type_qualifier"
            && node.parent() == Some(cv_owner)
            && matches!(text(node, source), "const" | "volatile"))
    {
        return;
    }
    if node.child_count() == 0 {
        tokens.push(text(node, source));
    } else {
        for child in node.children(&mut node.walk()) {
            signature_tokens(child, name, cv_owner, source, tokens);
        }
    }
}

fn declared_type(node: Node<'_>, declarator: Option<Node<'_>>, source: &str) -> Option<Type> {
    let base = node.child_by_field_name("type")?;
    let mut ty = Type::new(text(base, source), line(base));
    if matches!(base.kind(), "type_identifier" | "qualified_identifier") {
        ty.symbol = ask();
    }
    let mut cursor = declarator;
    let mut read_only = has_token(node, source, "type_qualifier", "const");
    while let Some(d) = cursor {
        let (spelling, form) = match d.kind() {
            "init_declarator"
            | "parenthesized_declarator"
            | "abstract_parenthesized_declarator" => {
                cursor = inner(d);
                continue;
            }
            "function_declarator" | "abstract_function_declarator"
                if function_declarator(d) != Some(d) =>
            {
                let list = d.child_by_field_name("parameters")?;
                let mut parameters = Type::new("()", line(list)).formed(Form::Tuple);
                for param in list.children(&mut list.walk()) {
                    if param.kind() == "..." {
                        parameters.args.push(Type::new("...", line(param)));
                    } else if let Some(ty) =
                        declared_type(param, param.child_by_field_name("declarator"), source)
                        && !(list.named_child_count() == 1 && ty.name == "void")
                    {
                        parameters.args.push(ty);
                    }
                }
                let mut signature = Type::new("fn", line(d));
                signature.args = vec![parameters, ty];
                ty = signature;
                cursor = inner(d);
                continue;
            }
            "abstract_pointer_declarator" | "pointer_declarator" => ("*", Form::Pointer),
            "abstract_reference_declarator" | "reference_declarator" => {
                let spelling = if text(d, source).starts_with("&&") {
                    "&&"
                } else {
                    "&"
                };
                (
                    spelling,
                    if read_only {
                        Form::Reference
                    } else {
                        Form::MutableReference
                    },
                )
            }
            _ => break,
        };
        let mut wrapper = Type::new(spelling, line(d))
            .formed(form)
            .shared(Sharing::Handle);
        wrapper.args.push(ty);
        ty = wrapper;
        read_only = has_token(d, source, "type_qualifier", "const");
        cursor = inner(d);
    }
    Some(ty)
}

impl Reader<'_, '_> {
    fn push(
        &mut self,
        name: String,
        kind: DefKind,
        node: Node<'_>,
        parent: Option<usize>,
        public: bool,
    ) -> usize {
        let mut def = Def::new("", kind, &name);
        def.line = line(node);
        def.file = Some(self.out.path.clone());
        def.test = self.out.test;
        def.exported = public;
        self.out.decls.push(Decl {
            scope: Scope::File,
            parent,
            name,
            signature: None,
            def,
            bindings: vec![],
            supertypes: vec![],
            default_export: false,
            package_visible: false,
            trait_impl: false,
            variadic: false,
        });
        self.out.decls.len() - 1
    }

    fn declaration(&mut self, node: Node<'_>, prefix: &str, parent: Option<usize>, public: bool) {
        match node.kind() {
            "namespace_definition" => {
                if let Some(body) = node.child_by_field_name("body") {
                    let name = node.child_by_field_name("name");
                    let namespace = qualified(
                        prefix,
                        &name.map_or_else(
                            || super::ANONYMOUS_NAMESPACE.to_owned(),
                            |n| qualified_name(n, self.source),
                        ),
                    );
                    let start = self.out.decls.len();
                    for child in children(body) {
                        self.declaration(child, &namespace, None, public);
                    }
                    if name.is_none() {
                        for decl in &mut self.out.decls[start..] {
                            decl.def.exported = false;
                        }
                    }
                }
            }
            "class_specifier" | "struct_specifier" => self.class(node, prefix, parent, public),
            "declaration" | "field_declaration" | "function_definition" => {
                if let Some(class) = node
                    .child_by_field_name("type")
                    .filter(|n| matches!(n.kind(), "class_specifier" | "struct_specifier"))
                {
                    self.class(class, prefix, parent, public);
                }
                for d in node.children_by_field_name("declarator", &mut node.walk()) {
                    if let Some(function) = function_declarator(d) {
                        self.function(node, d, function, prefix, parent, public);
                    } else if parent.is_some()
                        && let Some(name) = declarator_name(d)
                    {
                        let index = self.push(
                            text(name, self.source).into(),
                            DefKind::Field,
                            node,
                            parent,
                            public,
                        );
                        self.out.decls[index].def.ty = declared_type(node, Some(d), self.source);
                    }
                }
            }
            "preproc_include" if parent.is_none() && prefix.is_empty() => {
                if let Some(path) = include(node, self.source) {
                    self.out.imports.push(Import {
                        scope: Scope::File,
                        path: vec![],
                        specifier: Some(path.into()),
                        kind: ImportKind::Include {
                            position: self.out.decls.len(),
                        },
                        reexport: false,
                    });
                }
            }
            _ => {}
        }
    }

    fn class(&mut self, node: Node<'_>, prefix: &str, parent: Option<usize>, public: bool) {
        let (Some(name), Some(body)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("body"),
        ) else {
            return;
        };
        let name = qualified_name(name, self.source);
        let full = qualified(prefix, &name);
        let index = self.push(
            if parent.is_some() { name } else { full.clone() },
            DefKind::Type,
            node,
            parent,
            public,
        );
        // Recorded so lookup knows a base may declare a name this class does not.
        let bases = children(node)
            .into_iter()
            .filter(|n| n.kind() == "base_class_clause")
            .flat_map(children)
            .filter(|n| n.kind() != "access_specifier" && n.kind() != "attribute_declaration")
            .map(|base| Type::new(text(base, self.source), line(base)))
            .collect();
        self.out.decls[index].supertypes = bases;
        let mut visible = node.kind() == "struct_specifier";
        for child in children(body) {
            if child.kind() == "access_specifier" {
                visible = matches!(text(child, self.source), "public" | "protected");
            } else {
                self.declaration(child, &full, Some(index), visible);
            }
        }
    }

    fn function(
        &mut self,
        node: Node<'_>,
        d: Node<'_>,
        function: Node<'_>,
        prefix: &str,
        parent: Option<usize>,
        public: bool,
    ) {
        let Some(identifier) = declarator_name(function) else {
            return;
        };
        let bare = qualified_name(identifier, self.source);
        let full = qualified(prefix, &bare);
        let is_static = has_token(node, self.source, "storage_class_specifier", "static");
        let name = if parent.is_some() {
            bare.clone()
        } else {
            full.clone()
        };
        let index = self.push(
            name,
            DefKind::Function,
            node,
            parent,
            public && (parent.is_some() || !is_static),
        );
        let mut params = Vec::new();
        // Whether an out-of-line definition is static is supplied by its declaration.
        let owner = if parent.is_some() {
            Some(prefix)
        } else if bare.contains("::") {
            full.rsplit_once("::").map(|p| p.0)
        } else {
            None
        };
        if let Some(owner) = owner.filter(|_| !is_static) {
            let mut ty = Type::new(owner, line(node));
            ty.symbol = ask();
            params.push(Param {
                name: "this".into(),
                ty: Some(ty),
                receiver: true,
                passing: Some(Passing::Pointer),
                default: None,
            });
        }
        let mut signature = Vec::new();
        if let Some(list) = function.child_by_field_name("parameters") {
            for param in children(list) {
                let declarator = param.child_by_field_name("declarator");
                let name = declarator.and_then(declarator_name);
                let ty = declared_type(param, declarator, self.source);
                if name.is_none()
                    && ty.as_ref().is_some_and(|t| t.name == "void")
                    && list.named_child_count() == 1
                {
                    continue;
                }
                let passing = ty.as_ref().map(|t| match t.form {
                    Some(Form::Reference) => Passing::SharedBorrow,
                    Some(Form::MutableReference) => Passing::MutableBorrow,
                    Some(Form::Pointer) => Passing::Pointer,
                    _ => Passing::Owned,
                });
                let mut tokens = Vec::new();
                let cv_owner = parameter_cv_owner(param, declarator);
                for child in param
                    .children(&mut param.walk())
                    .take_while(|n| n.kind() != "=")
                {
                    signature_tokens(child, name, cv_owner, self.source, &mut tokens);
                }
                signature.push(tokens.join(" "));
                params.push(Param {
                    name: name.map_or("", |n| text(n, self.source)).into(),
                    ty,
                    receiver: false,
                    passing,
                    default: None,
                });
            }
            if list.children(&mut list.walk()).any(|n| n.kind() == "...") {
                signature.push("...".into());
            }
        }
        let qualifiers = children(function)
            .into_iter()
            .filter(|n| matches!(n.kind(), "type_qualifier" | "ref_qualifier"))
            .map(|n| text(n, self.source))
            .collect::<String>();
        let decl = &mut self.out.decls[index];
        decl.signature = Some(format!("({}){qualifiers}", signature.join(",")));
        decl.def.ty = declared_type(node, Some(d), self.source);
        if let Some(body) = node.child_by_field_name("body") {
            let mut reader = body::Body::new(self.source, &params);
            let mut lowered = reader.expression(body);
            if let Some(list) = children(node)
                .into_iter()
                .find(|n| n.kind() == "field_initializer_list")
            {
                let initializers = children(list)
                    .into_iter()
                    .flat_map(children)
                    .filter(|n| matches!(n.kind(), "argument_list" | "initializer_list"))
                    .map(|n| reader.expression(n));
                lowered.children.splice(0..0, initializers);
            }
            decl.def.body = Some(lowered);
        }
        decl.def.params = params;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;
    use crate::tree::Tree;

    fn read(source: &str) -> Lowered {
        let module = Tree::new().root();
        lower(
            &DiscoveredFile {
                abs_path: "queue.hpp".into(),
                rel_path: "queue.hpp".into(),
                module_id: module,
                package_id: module,
                language: Language::Cpp,
                is_test: false,
            },
            source,
        )
    }

    #[test]
    fn a_header_guard_exposes_its_contents_and_other_conditions_do_not() {
        let source = r#"#ifndef QUEUE_HPP
#define QUEUE_HPP
#include "active.h"
#ifdef DEBUG
#include "debug.h"
int debug();
#endif
#include <vector>
int run();
#endif
"#;
        assert_eq!(includes(source), ["active.h"]);
        let file = read(source);
        assert_eq!(
            file.decls
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["run"]
        );
        assert_eq!(file.imports.len(), 1);
    }

    #[test]
    fn protected_callbacks_are_exported_data_members() {
        let file = read(
            "class Hooks { protected: Result *(*callback)(const Item& item, unsigned int); private: int hidden; public: int* result(); };",
        );
        assert_eq!(
            file.decls
                .iter()
                .map(|d| (d.name.as_str(), d.def.kind, d.def.exported))
                .collect::<Vec<_>>(),
            [
                ("Hooks", DefKind::Type, true),
                ("callback", DefKind::Field, true),
                ("hidden", DefKind::Field, false),
                ("result", DefKind::Function, true)
            ]
        );
        let callback = file.decls[1].def.ty.as_ref().unwrap();
        assert_eq!(
            (callback.name.as_str(), callback.form),
            ("*", Some(Form::Pointer))
        );
        let [signature] = callback.args.as_slice() else {
            panic!("pointer has one pointee")
        };
        assert_eq!(signature.name, "fn");
        let [parameters, result] = signature.args.as_slice() else {
            panic!("function has parameters and a result")
        };
        assert_eq!(parameters.form, Some(Form::Tuple));
        let [item, count] = parameters.args.as_slice() else {
            panic!("callback has two parameters")
        };
        assert_eq!(item.form, Some(Form::Reference));
        assert_eq!(item.args[0].name, "Item");
        assert_eq!(count.name, "unsigned int");
        assert_eq!(result.form, Some(Form::Pointer));
        assert_eq!(result.args[0].name, "Result");
    }

    #[test]
    fn signatures_ignore_parameter_names_and_defaults_and_preserve_type_tokens() {
        let file = read(
            "void send(unsigned int value = 1); void send(unsigned int count) {} void send(unsignedint);",
        );
        assert_eq!(file.decls[0].signature, file.decls[1].signature);
        assert_ne!(file.decls[0].signature, file.decls[2].signature);
    }

    #[test]
    fn signatures_ignore_cv_only_on_the_parameter_itself() {
        let file = read(
            "void f(int); void f(const volatile int value); \
             void f(int*); void f(int* const value); void f(const int*); \
             void f(int&); void f(const int&);",
        );
        let signature = |i: usize| file.decls[i].signature.as_deref().unwrap();
        assert_eq!(signature(0), signature(1));
        assert_eq!(signature(2), signature(3));
        assert_ne!(signature(2), signature(4));
        assert_ne!(signature(5), signature(6));
    }

    #[test]
    fn declarations_in_anonymous_namespaces_keep_internal_linkage() {
        let file = read(
            "namespace test { namespace { struct Helper { void run() {} }; void call() {} } }",
        );
        let names: Vec<_> = file.decls.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "test::(anonymous namespace)::Helper",
                "run",
                "test::(anonymous namespace)::call"
            ]
        );
        assert!(file.decls.iter().all(|d| !d.def.exported));
    }

    #[test]
    fn class_scope_qualifiers_and_reference_parameters_survive_lowering() {
        let file = read(
            "namespace app { class Queue { int count; public: int size() const; void read(const Queue& q); }; }\nint app::Queue::size() const { return this->count; }",
        );
        let names = file
            .decls
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            ["app::Queue", "count", "size", "read", "app::Queue::size"]
        );
        assert!(!file.decls[1].def.exported);
        assert!(file.decls[2].def.exported);
        let param = &file.decls[3].def.params[1];
        assert_eq!(param.name, "q");
        assert_eq!(param.passing, Some(Passing::SharedBorrow));
        assert_eq!(file.decls[2].signature, file.decls[4].signature);
        let body = file.decls[4].def.body.as_ref().unwrap();
        assert_eq!(body.children[0].children[0].name(), "count");
    }
}
