//! Types, as a def's types; `expr` writes them as code. Go builds types with `*` (a
//! pointer), `[]` (a slice), `[N]` (an array, named by its length as
//! written), `map`, `chan` (or `<-chan`, `chan<-`), `fn` (its parameters as
//! one `()`, then its result), `struct`, `interface`, `...` (a variadic
//! parameter), `~` and `|` (a constraint's terms). A function's several
//! results are one `()`. A type of a package is named `pkg.T`.

use tree_sitter::Node;

use crate::ir::{self, Form, Sharing};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

/// `ty` asking for no symbol anywhere in it.
pub(super) fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}

/// The name of the type a method's receiver or an embedded field is: `Queue`
/// for `*Queue`, `Queue[T]` or `pkg.Queue`.
pub(super) fn receiver_name(ty: &ir::Type) -> Option<String> {
    let ty = match ty.name.as_str() {
        "*" => ty.args.first()?,
        _ => ty,
    };
    let name = ty.name.rsplit('.').next().unwrap_or_default();
    let named = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && !matches!(name, "map" | "chan" | "fn" | "struct" | "interface");
    named.then(|| name.to_owned())
}

impl Lowerer<'_> {
    /// A type a def's signature, a field or a local writes.
    pub(super) fn ty(&mut self, node: Node<'_>) -> ir::Type {
        let line = self.line(node);
        let built = |name: &str, args: Vec<ir::Type>| {
            let mut ty = ir::Type::new(name, line);
            ty.args = args;
            ty
        };
        match node.kind() {
            "type_identifier" | "identifier" => {
                let mut ty = ir::Type::new(self.text(node), line);
                ty.symbol = ask();
                ty
            }
            "qualified_type" => {
                let mut ty = ir::Type::new(self.text(node).replace(char::is_whitespace, ""), line);
                ty.symbol = ask();
                ty
            }
            "generic_type" | "type_instantiation_expression" => {
                let mut ty = match node.child_by_field_name("type") {
                    Some(base) => self.ty(base),
                    None => ir::Type::new(node.kind(), line),
                };
                let arguments = match node.kind() {
                    "generic_type" => node
                        .child_by_field_name("type_arguments")
                        .map(children)
                        .unwrap_or_default(),
                    _ => children(node).into_iter().skip(1).collect(),
                };
                ty.args
                    .extend(arguments.into_iter().map(|argument| self.ty(argument)));
                ty
            }
            "type_elem" | "type_constraint" => {
                let terms = children(node);
                match terms.as_slice() {
                    [one] => self.ty(*one),
                    _ => {
                        let args = terms.into_iter().map(|term| self.ty(term)).collect();
                        built("|", args).formed(Form::Union)
                    }
                }
            }
            "parenthesized_type" => match children(node).first() {
                Some(inner) => self.ty(*inner),
                None => built("()", Vec::new()),
            },
            "pointer_type"
            | "negated_type"
            | "slice_type"
            | "implicit_length_array_type"
            | "channel_type" => {
                let name = match node.kind() {
                    "pointer_type" => "*".to_owned(),
                    "negated_type" => "~".to_owned(),
                    "slice_type" => "[]".to_owned(),
                    "implicit_length_array_type" => "[...]".to_owned(),
                    _ => self.channel_name(node),
                };
                let args = children(node)
                    .into_iter()
                    .map(|inner| self.ty(inner))
                    .collect();
                let ty = built(&name, args);
                match node.kind() {
                    "pointer_type" => ty.formed(Form::Pointer).shared(Sharing::Handle),
                    "slice_type" => ty.formed(Form::Slice).shared(Sharing::Handle),
                    "implicit_length_array_type" => ty.formed(Form::Array),
                    "channel_type" => ty.formed(Form::Channel).shared(Sharing::Handle),
                    _ => ty,
                }
            }
            "array_type" => {
                let length = node.child_by_field_name("length");
                let name = format!("[{}]", length.map(|length| self.text(length)).unwrap_or(""));
                let mut args: Vec<ir::Type> = node
                    .child_by_field_name("element")
                    .map(|element| self.ty(element))
                    .into_iter()
                    .collect();
                if let Some(length) = length {
                    args.extend(self.length_names(length));
                }
                built(&name, args).formed(Form::Array)
            }
            "map_type" => {
                let args = ["key", "value"]
                    .into_iter()
                    .filter_map(|field| node.child_by_field_name(field))
                    .map(|part| self.ty(part))
                    .collect();
                built("map", args).formed(Form::Map).shared(Sharing::Handle)
            }
            "function_type" => {
                let args = self.function_type_parts(node);
                built("fn", args)
            }
            "struct_type" => {
                let args = if self.members {
                    Vec::new()
                } else {
                    self.member_types(node, "field_declaration")
                };
                built("struct", args)
            }
            "interface_type" => {
                let mut args = Vec::new();
                for element in children(node) {
                    match element.kind() {
                        "type_elem" => args.push(self.ty(element)),
                        "method_elem" if !self.members => {
                            let parts = self.function_type_parts(element);
                            args.push(built("fn", parts));
                        }
                        _ => {}
                    }
                }
                built("interface", args)
            }
            _ => built(self.text(node), Vec::new()),
        }
    }

    /// `chan`, `<-chan` or `chan<-`, as the channel type is written.
    pub(super) fn channel_name(&self, node: Node<'_>) -> String {
        let mut cursor = node.walk();
        let tokens: Vec<&str> = node
            .children(&mut cursor)
            .filter(|child| !child.is_named())
            .map(|child| self.text(child))
            .collect();
        tokens.concat()
    }

    /// The parameters of a function type or a method as one `()`, then its
    /// result.
    fn function_type_parts(&mut self, node: Node<'_>) -> Vec<ir::Type> {
        let line = self.line(node);
        let mut parameters = ir::Type::new("()", line).formed(Form::Tuple);
        if let Some(list) = node.child_by_field_name("parameters") {
            parameters.args = self.declared_types(list);
        }
        let mut parts = vec![parameters];
        if let Some(result) = node.child_by_field_name("result") {
            if result.kind() == "parameter_list" {
                let mut results = ir::Type::new("()", self.line(result)).formed(Form::Results);
                results.args = self.declared_types(result);
                parts.push(results);
            } else {
                parts.push(self.ty(result));
            }
        }
        parts
    }

    /// The type of each declaration of a parameter list, once however many
    /// names it declares.
    fn declared_types(&mut self, list: Node<'_>) -> Vec<ir::Type> {
        children(list)
            .into_iter()
            .filter_map(|parameter| parameter.child_by_field_name("type"))
            .map(|ty| self.ty(ty))
            .collect()
    }

    /// The type of each field an anonymous struct declares, once however many
    /// names it declares.
    fn member_types(&mut self, node: Node<'_>, kind: &str) -> Vec<ir::Type> {
        let Some(list) = children(node).into_iter().next() else {
            return Vec::new();
        };
        children(list)
            .into_iter()
            .filter(|member| member.kind() == kind)
            .filter_map(|member| member.child_by_field_name("type"))
            .map(|ty| self.ty(ty))
            .collect()
    }

    /// The names an array's length is worked out from, each as a type that
    /// asks to be bound: `[maxItems]T` reads `maxItems`.
    fn length_names(&mut self, length: Node<'_>) -> Vec<ir::Type> {
        let mut names = Vec::new();
        let mut stack = vec![length];
        while let Some(current) = stack.pop() {
            match current.kind() {
                "identifier" => {
                    let text = self.text(current);
                    if !self.scopes.is_local(text, current.start_byte())
                        && !super::BUILTINS.contains(&text)
                    {
                        let mut ty = ir::Type::new(text, self.line(current));
                        ty.symbol = ask();
                        names.push(ty);
                    }
                }
                "selector_expression" => {
                    let mut ty = ir::Type::new(
                        self.text(current).replace(char::is_whitespace, ""),
                        self.line(current),
                    );
                    ty.symbol = ask();
                    names.push(ty);
                }
                _ => {
                    let mut next = children(current);
                    next.reverse();
                    stack.extend(next);
                }
            }
        }
        names
    }
}
