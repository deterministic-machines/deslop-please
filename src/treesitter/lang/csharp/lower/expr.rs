//! C# code, lowered to the kinds in `docs/ir.md`. A name written alone is a
//! local, or a name asking what it names; a member always asks.

use tree_sitter::Node;

use super::types::{arguments, made};
use super::{Lowerer, asking, child_of_kind, children, line, tree};
use crate::ir::{self, Form, Kind};

/// What a type test checks a value against: an `other` named `is` of the type
/// `ty`, holding what it tests inside the value.
fn tested(line: u32, ty: Option<ir::Type>, inside: Vec<ir::Node>) -> ir::Node {
    let mut tested = tree(Kind::Other, line, "is", inside);
    tested.ty = ty;
    tested
}

/// What `new()` makes where a value of the type `ty` is wanted.
fn wanted(ty: &ir::Type) -> Option<&ir::Type> {
    let inside = ty.form == Some(Form::Optional)
        || (matches!(ty.name.as_str(), "Task" | "ValueTask") && ty.args.len() == 1);
    if inside {
        return wanted(ty.args.first()?);
    }
    ty.symbol.is_some().then_some(ty)
}

fn is_pattern(node: Node<'_>) -> bool {
    node.kind().ends_with("_pattern") || node.kind() == "discard"
}

impl<'s> Lowerer<'s> {
    /// Each part of `node`, lowered.
    fn all(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .into_iter()
            .map(|child| self.expr(child))
            .collect()
    }

    fn field_expr(&mut self, node: Node<'_>, field: &str) -> Option<ir::Node> {
        node.child_by_field_name(field).map(|part| self.expr(part))
    }

    /// Run `inner` with the locals it declares in scope in it alone.
    fn scoped<T>(&mut self, inner: impl FnOnce(&mut Self) -> T) -> T {
        let locals = self.locals.len();
        let found = inner(self);
        self.locals.truncate(locals);
        found
    }

    /// A block of statements, in a scope of its own.
    pub(super) fn block(&mut self, node: Node<'_>) -> ir::Node {
        self.statements(line(node), &children(node))
    }

    pub(super) fn statements(&mut self, at: u32, nodes: &[Node<'_>]) -> ir::Node {
        self.scoped(|lowerer| {
            // A local function is in scope before it is written too.
            for node in nodes {
                if node.kind() == "local_function_statement" {
                    let name = lowerer.field_name(*node, "name");
                    lowerer.locals.extend(name);
                }
            }
            let mut parts = Vec::new();
            for node in nodes {
                lowerer.statement(*node, &mut parts);
            }
            ir::Node::new(Kind::Block, at).with(parts)
        })
    }

    /// One statement as one node, in a scope of its own.
    fn single(&mut self, node: Node<'_>) -> ir::Node {
        if node.kind() == "block" {
            return self.block(node);
        }
        self.scoped(|lowerer| {
            let mut parts = Vec::new();
            lowerer.statement(node, &mut parts);
            match <[ir::Node; 1]>::try_from(parts) {
                Ok([only]) => only,
                Err(parts) => ir::Node::new(Kind::Block, line(node)).with(parts),
            }
        })
    }

    /// A `let` of the local `name`.
    fn local(
        &mut self,
        name: &'s str,
        at: u32,
        ty: Option<ir::Type>,
        value: Option<ir::Node>,
    ) -> ir::Node {
        self.locals.push(name);
        let mut lowered = tree(Kind::Let, at, name, value.into_iter().collect());
        lowered.ty = ty;
        lowered
    }

    /// `int a = 1, b;`: a `let` for each name.
    fn declaration(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let ty = node
            .child_by_field_name("type")
            .and_then(|ty| self.declared(ty));
        for declarator in children(node) {
            if declarator.kind() != "variable_declarator" {
                continue;
            }
            let Some(name) = self.field_name(declarator, "name") else {
                continue;
            };
            let value = self.initializer(declarator, ty.as_ref());
            out.push(self.local(name, line(declarator), ty.clone(), value));
        }
    }

    /// A value given to what is declared of the type `ty`, which is what a
    /// `new()` makes.
    pub(super) fn typed(&mut self, node: Node<'_>, ty: Option<&ir::Type>) -> ir::Node {
        if node.kind() == "implicit_object_creation_expression" {
            let at = line(node);
            let ty = ty.and_then(wanted).map(|ty| made(ty, at));
            return self.creation(node, ty);
        }
        self.expr(node)
    }

    /// `new Queue(4) { Limit = 2 }`: a `new` of the fields it writes, or a call
    /// of an `other` named `new`, or, when it is given both, an `other` named
    /// `new` holding the call and then the fields.
    fn creation(&mut self, node: Node<'_>, ty: Option<ir::Node>) -> ir::Node {
        let at = line(node);
        let given = child_of_kind(node, "argument_list")
            .map(|list| self.arguments(list))
            .unwrap_or_default();
        let written = child_of_kind(node, "initializer_expression")
            .map(|list| self.written(list))
            .unwrap_or_default();
        let fields = !written.is_empty() && written.iter().all(|part| part.kind == Kind::Init);
        match ty {
            Some(ty) if fields && given.is_empty() && ty.symbol.is_some() => ir::Node {
                kind: Kind::New,
                children: written,
                ..ty
            },
            ty => {
                let made = tree(Kind::Other, at, "new", ty.into_iter().collect());
                let mut parts = vec![made];
                parts.extend(given);
                let call = ir::Node::new(Kind::Call, at).with(parts);
                if written.is_empty() {
                    return call;
                }
                let mut parts = vec![call];
                parts.extend(written);
                tree(Kind::Other, at, "new", parts)
            }
        }
    }

    /// What an initializer writes into a value: an `init` for each member
    /// named, and the elements of a collection.
    fn written(&mut self, list: Node<'_>) -> Vec<ir::Node> {
        children(list)
            .into_iter()
            .map(|part| {
                let at = line(part);
                if part.kind() != "assignment_expression" {
                    return self.expr(part);
                }
                let value = part.child_by_field_name("right").map(|right| {
                    if right.kind() == "initializer_expression" {
                        let inside = self.written(right);
                        tree(Kind::Other, line(right), "{}", inside)
                    } else {
                        self.expr(right)
                    }
                });
                match part.child_by_field_name("left") {
                    Some(left) if left.kind() == "identifier" && value.is_some() => {
                        asking(Kind::Init, at, self.name(left), value.into_iter().collect())
                    }
                    // `["key"] = value`.
                    left => {
                        let mut parts = left.map(|left| self.all(left)).unwrap_or_default();
                        parts.extend(value);
                        tree(Kind::Other, at, "=", parts)
                    }
                }
            })
            .collect()
    }

    /// A statement, added to `out`.
    fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let at = line(node);
        let kind = node.kind();
        let lowered = match kind {
            "local_declaration_statement" => {
                for part in children(node) {
                    if part.kind() == "variable_declaration" {
                        self.declaration(part, out);
                    }
                }
                return;
            }
            "variable_declaration" => {
                self.declaration(node, out);
                return;
            }
            "expression_statement" => {
                out.extend(self.all(node));
                return;
            }
            "empty_statement" => return,
            "block" => self.block(node),
            "checked_statement" | "unsafe_statement" => {
                let blocks = children(node)
                    .into_iter()
                    .map(|block| self.block(block))
                    .collect();
                ir::Node::ungroup(at, blocks)
            }
            "if_statement" => {
                let mut parts: Vec<ir::Node> =
                    self.field_expr(node, "condition").into_iter().collect();
                for field in ["consequence", "alternative"] {
                    parts.extend(node.child_by_field_name(field).map(|arm| self.single(arm)));
                }
                ir::Node::new(Kind::Branch, at).with(parts)
            }
            "while_statement" | "do_statement" => {
                let mut parts: Vec<ir::Node> =
                    self.field_expr(node, "condition").into_iter().collect();
                parts.extend(
                    node.child_by_field_name("body")
                        .map(|body| self.single(body)),
                );
                ir::Node::new(Kind::Loop, at).with(parts)
            }
            "for_statement" => self.scoped(|lowerer| {
                let body = node.child_by_field_name("body");
                let mut parts = Vec::new();
                for part in children(node) {
                    if Some(part) == body {
                        parts.push(lowerer.single(part));
                    } else {
                        lowerer.statement(part, &mut parts);
                    }
                }
                ir::Node::new(Kind::Loop, at).with(parts)
            }),
            "foreach_statement" => self.scoped(|lowerer| {
                let mut parts: Vec<ir::Node> =
                    lowerer.field_expr(node, "right").into_iter().collect();
                if let Some(left) = node.child_by_field_name("left") {
                    parts.push(match node.child_by_field_name("type") {
                        Some(ty) => {
                            let ty = lowerer.declared(ty);
                            let name = lowerer.name(left);
                            lowerer.local(name, at, ty, None)
                        }
                        None => lowerer.expr(left),
                    });
                }
                parts.extend(
                    node.child_by_field_name("body")
                        .map(|body| lowerer.single(body)),
                );
                tree(Kind::Loop, at, "foreach", parts)
            }),
            "return_statement" => {
                let returns = self.returns.clone();
                let mut value: Vec<ir::Node> = children(node)
                    .into_iter()
                    .map(|value| self.typed(value, returns.as_ref()))
                    .collect();
                if value.len() > 1 {
                    value = vec![ir::Node::ungroup(at, value)];
                }
                ir::Node::new(Kind::Return, at).with(value)
            }
            "throw_statement" | "yield_statement" | "goto_statement" => {
                let parts = self.all(node);
                tree(Kind::Op, at, kind.trim_end_matches("_statement"), parts)
            }
            "break_statement" | "continue_statement" => tree(
                Kind::Other,
                at,
                kind.trim_end_matches("_statement"),
                Vec::new(),
            ),
            "using_statement" | "lock_statement" | "fixed_statement" => self.scoped(|lowerer| {
                let mut parts = Vec::new();
                for part in children(node) {
                    lowerer.statement(part, &mut parts);
                }
                tree(Kind::Op, at, kind.trim_end_matches("_statement"), parts)
            }),
            "labeled_statement" => {
                let parts = children(node)
                    .into_iter()
                    .filter(|part| part.kind() != "identifier")
                    .map(|part| self.single(part))
                    .collect();
                tree(Kind::Other, at, "label", parts)
            }
            "try_statement" => self.attempt(node),
            "switch_statement" => {
                let mut parts: Vec<ir::Node> = self.field_expr(node, "value").into_iter().collect();
                let subject = parts.first().cloned();
                for section in node
                    .child_by_field_name("body")
                    .map(children)
                    .unwrap_or_default()
                {
                    parts.push(self.arm(section, subject.as_ref()));
                }
                ir::Node::new(Kind::Branch, at).with(parts)
            }
            "local_function_statement" => {
                let Some(name) = self.field_name(node, "name") else {
                    return;
                };
                let generics = self.generics.len();
                self.type_parameters(node);
                let ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
                let returns = std::mem::replace(&mut self.returns, ty.clone());
                let mut closure = self.closure(node, node.child_by_field_name("parameters"));
                closure.ty = ty;
                self.returns = returns;
                self.generics.truncate(generics);
                tree(Kind::Let, at, name, vec![closure])
            }
            _ => self.expr(node),
        };
        out.push(lowered);
    }

    /// A function written in place: a `let` for each parameter, then its body.
    fn closure(&mut self, node: Node<'_>, parameters: Option<Node<'_>>) -> ir::Node {
        let at = line(node);
        self.scoped(|lowerer| {
            let mut parts = Vec::new();
            if let Some(list) = parameters {
                if list.kind() == "parameter_list" {
                    for param in lowerer.parameters(list).0 {
                        let mut binding = ir::Node::named(Kind::Let, at, param.name);
                        binding.ty = param.ty;
                        parts.push(binding);
                    }
                } else {
                    let name = lowerer.name(list);
                    parts.push(lowerer.local(name, at, None, None));
                }
            }
            let body = node
                .child_by_field_name("body")
                .or_else(|| child_of_kind(node, "block"));
            parts.push(match body {
                Some(body) if body.kind() == "block" => lowerer.block(body),
                Some(body) if body.kind() == "arrow_expression_clause" => lowerer.arrow(body, true),
                Some(body) => lowerer.expr(body),
                None => ir::Node::new(Kind::Block, at),
            });
            ir::Node::new(Kind::Closure, at).with(parts)
        })
    }

    /// `try { } catch (E e) when (f) { } finally { }`: an `op` named `try` of
    /// its block, a `catch` for each handler, and `finally`.
    fn attempt(&mut self, node: Node<'_>) -> ir::Node {
        let mut parts = Vec::new();
        for clause in children(node) {
            let at = line(clause);
            parts.push(match clause.kind() {
                "catch_clause" => self.scoped(|lowerer| {
                    let mut inner = Vec::new();
                    for part in children(clause) {
                        match part.kind() {
                            "catch_declaration" => {
                                let ty = part.child_by_field_name("type").map(|ty| lowerer.ty(ty));
                                inner.push(match lowerer.field_name(part, "name") {
                                    Some(name) => lowerer.local(name, at, ty, None),
                                    None => tested(at, ty, Vec::new()),
                                });
                            }
                            "block" => inner.push(lowerer.block(part)),
                            _ => inner.extend(lowerer.all(part)),
                        }
                    }
                    tree(Kind::Other, at, "catch", inner)
                }),
                "finally_clause" => {
                    let inner = self.all(clause);
                    tree(Kind::Other, at, "finally", inner)
                }
                _ => self.expr(clause),
            });
        }
        tree(Kind::Op, line(node), "try", parts)
    }

    /// An arm of a `switch`: an `other` named `case` or `default`, holding the
    /// patterns it takes, its guard, and what it runs or gives.
    fn arm(&mut self, node: Node<'_>, subject: Option<&ir::Node>) -> ir::Node {
        self.scoped(|lowerer| {
            let mut inner = Vec::new();
            let mut default = true;
            for part in children(node) {
                if is_pattern(part) {
                    default &= part.kind() == "discard";
                    lowerer.pattern(part, subject, &mut inner);
                } else if part.kind() == "when_clause" {
                    inner.extend(lowerer.all(part));
                } else {
                    lowerer.statement(part, &mut inner);
                }
            }
            let name = if default { "default" } else { "case" };
            tree(Kind::Other, line(node), name, inner)
        })
    }

    /// What a pattern tests and binds, `subject` being the value it takes
    /// apart: a `let` for each name, of the type it tests for, and a `field`
    /// for each member it reads.
    fn pattern(&mut self, node: Node<'_>, subject: Option<&ir::Node>, out: &mut Vec<ir::Node>) {
        let at = line(node);
        match node.kind() {
            "discard" => {}
            "constant_pattern" | "relational_pattern" => out.extend(self.all(node)),
            "type_pattern" | "declaration_pattern" | "var_pattern" | "recursive_pattern" => {
                let ty = node
                    .child_by_field_name("type")
                    .and_then(|ty| self.declared(ty));
                // A member is one of the type tested for, or of the value.
                let of = match &ty {
                    Some(ty) if ty.symbol.is_some() => Some(made(ty, at)),
                    _ => subject.cloned(),
                };
                let name = node.child_by_field_name("name");
                let mut inside = Vec::new();
                for part in children(node) {
                    if part.kind().ends_with("_pattern_clause") {
                        for sub in children(part) {
                            self.subpattern(sub, of.as_ref(), &mut inside);
                        }
                    } else if part.kind() == "parenthesized_variable_designation" {
                        self.designation(part, None, &mut inside);
                    }
                }
                match name.map(|name| self.name(name)) {
                    Some(name) => {
                        out.push(self.local(name, at, ty, None));
                        out.append(&mut inside);
                    }
                    None if ty.is_none() => out.append(&mut inside),
                    None => out.push(tested(at, ty, inside)),
                }
            }
            "list_pattern" => {
                for part in children(node) {
                    if part.kind() == "identifier" {
                        let name = self.name(part);
                        out.push(self.local(name, at, None, None));
                    } else {
                        self.pattern(part, None, out);
                    }
                }
            }
            "slice_pattern" => {
                for part in children(node) {
                    self.pattern(part, None, out);
                }
            }
            "parenthesized_variable_designation" => self.designation(node, None, out),
            // `and`, `or`, `not` and parentheses test the same value.
            _ if is_pattern(node) => {
                for part in children(node) {
                    self.pattern(part, subject, out);
                }
            }
            _ => out.push(self.expr(node)),
        }
    }

    /// `Owner.Name: "x"` in a pattern: the member read, then its own pattern.
    fn subpattern(&mut self, node: Node<'_>, of: Option<&ir::Node>, out: &mut Vec<ir::Node>) {
        let parts = children(node);
        let (member, pattern) = match parts.as_slice() {
            [member, pattern] => (*member, *pattern),
            [pattern] => return self.pattern(*pattern, None, out),
            _ => return,
        };
        let read = self.member_of(member, of);
        out.push(read.clone());
        self.pattern(pattern, Some(&read), out);
    }

    /// The member a property pattern names, of the value `of`.
    fn member_of(&mut self, member: Node<'_>, of: Option<&ir::Node>) -> ir::Node {
        let at = line(member);
        if member.kind() == "member_access_expression"
            && let (Some(base), Some(name)) = (
                member.child_by_field_name("expression"),
                self.field_name(member, "name"),
            )
        {
            let base = self.member_of(base, of);
            return asking(Kind::Field, at, name, vec![base]);
        }
        let of = of
            .cloned()
            .unwrap_or_else(|| tree(Kind::Other, at, "is", Vec::new()));
        asking(Kind::Field, at, self.name(member), vec![of])
    }

    /// `(a, (b, _))` after a type or `var`: a `let` for each name.
    fn designation(&mut self, node: Node<'_>, ty: Option<&ir::Type>, out: &mut Vec<ir::Node>) {
        for part in children(node) {
            let at = line(part);
            match part.kind() {
                "identifier" => {
                    let name = self.name(part);
                    out.push(self.local(name, at, ty.cloned(), None));
                }
                "parenthesized_variable_designation" => {
                    let mut inside = Vec::new();
                    self.designation(part, ty, &mut inside);
                    out.push(ir::Node::new(Kind::Group, at).with(inside));
                }
                // The place it takes says which value the others are.
                _ => out.push(ir::Node::named(Kind::Other, at, "_")),
            }
        }
    }

    /// The arguments of a call.
    pub(super) fn arguments(&mut self, list: Node<'_>) -> Vec<ir::Node> {
        children(list)
            .into_iter()
            .map(|argument| self.argument(argument))
            .collect()
    }

    /// An argument, its name left out: `ref x` and `out x` hand over the place
    /// itself, and `out var x` declares one.
    fn argument(&mut self, node: Node<'_>) -> ir::Node {
        if node.kind() != "argument" {
            return self.expr(node);
        }
        let at = line(node);
        let name = node.child_by_field_name("name");
        let Some(value) = children(node).into_iter().rfind(|part| Some(*part) != name) else {
            return tree(Kind::Other, at, "argument", Vec::new());
        };
        let declares = value.kind() == "declaration_expression";
        let value = self.expr(value);
        if declares {
            value
        } else if child_of_kind(node, "ref").is_some() || child_of_kind(node, "out").is_some() {
            ir::Node::new(Kind::Address, at).with(vec![value])
        } else if child_of_kind(node, "in").is_some() {
            tree(Kind::Ref, at, "&", vec![value])
        } else {
            value
        }
    }

    /// An expression.
    pub(super) fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        let kind = node.kind();
        match kind {
            "identifier" => {
                let name = self.name(node);
                if self.locals.contains(&name) {
                    ir::Node::named(Kind::Local, at, name)
                } else if name == "_" {
                    ir::Node::named(Kind::Other, at, name)
                } else {
                    asking(Kind::Name, at, name, Vec::new())
                }
            }
            "this" | "base" => ir::Node::named(Kind::Local, at, kind),
            "generic_name" | "qualified_name" | "alias_qualified_name" => {
                let (name, args) = self.path(node);
                let mut name = asking(Kind::Name, at, &name, Vec::new());
                name.ty = arguments(args, at);
                name
            }
            "predefined_type" => ir::Node::named(Kind::Name, at, self.text(node)),
            "block" => self.block(node),
            // `x!` only quiets the compiler.
            "postfix_unary_expression" if child_of_kind(node, "!").is_some() => {
                let parts = self.all(node);
                ir::Node::ungroup(at, parts)
            }
            "parenthesized_expression" | "checked_expression" | "unsafe_expression" => {
                let parts = self.all(node);
                ir::Node::ungroup(at, parts)
            }
            "boolean_literal"
            | "character_literal"
            | "integer_literal"
            | "null_literal"
            | "raw_string_literal"
            | "real_literal"
            | "string_literal"
            | "verbatim_string_literal" => ir::Node::named(Kind::Lit, at, self.text(node)),
            "interpolated_string_expression" => {
                let filled: Vec<ir::Node> = children(node)
                    .into_iter()
                    .filter(|part| part.kind() == "interpolation")
                    .flat_map(children)
                    .filter(|part| {
                        !matches!(
                            part.kind(),
                            "interpolation_brace" | "interpolation_format_clause"
                        )
                    })
                    .map(|part| match part.kind() {
                        "interpolation_alignment_clause" => {
                            let parts = self.all(part);
                            ir::Node::ungroup(at, parts)
                        }
                        _ => self.expr(part),
                    })
                    .collect();
                if filled.is_empty() {
                    ir::Node::named(Kind::Lit, at, self.text(node))
                } else {
                    tree(Kind::Lit, at, "str", filled)
                }
            }
            "member_access_expression" | "member_binding_expression" => {
                let base = match node.child_by_field_name("expression") {
                    Some(base) => self.expr(base),
                    // `.b` of `a?.b`, reached through `a`.
                    None => match self.bound.pop() {
                        Some(base) => base,
                        None => tree(Kind::Other, at, "?.", Vec::new()),
                    },
                };
                let (name, args) = node
                    .child_by_field_name("name")
                    .map(|name| self.path(name))
                    .unwrap_or_default();
                let mut field = asking(Kind::Field, at, &name, vec![base]);
                field.ty = arguments(args, at);
                field
            }
            "conditional_access_expression" => {
                let parts = children(node);
                let condition = node.child_by_field_name("condition");
                let (Some(condition), Some(rest)) = (
                    condition,
                    parts.into_iter().rfind(|part| Some(*part) != condition),
                ) else {
                    return tree(Kind::Other, at, "?.", Vec::new());
                };
                let base = self.expr(condition);
                let around = self.bound.len();
                self.bound.push(base);
                let value = self.expr(rest);
                self.bound.truncate(around);
                value
            }
            "invocation_expression" => {
                let mut callee = match node.child_by_field_name("function") {
                    Some(function) => self.expr(function),
                    None => tree(Kind::Other, at, "", Vec::new()),
                };
                if callee.kind == Kind::Name && callee.name() == "nameof" {
                    callee.symbol = None;
                }
                let ty = callee
                    .ty
                    .take_if(|_| matches!(callee.kind, Kind::Name | Kind::Field));
                let mut parts = vec![callee];
                parts.extend(
                    node.child_by_field_name("arguments")
                        .map(|list| self.arguments(list))
                        .unwrap_or_default(),
                );
                let mut call = ir::Node::new(Kind::Call, at).with(parts);
                call.ty = ty;
                call
            }
            "object_creation_expression" => {
                let ty = node
                    .child_by_field_name("type")
                    .map(|ty| self.type_name(ty));
                self.creation(node, ty)
            }
            "implicit_object_creation_expression" => self.creation(node, None),
            "with_expression" => {
                let mut parts = Vec::new();
                for part in children(node) {
                    if part.kind() == "with_initializer" {
                        for [member, value] in children(part).as_chunks::<2>().0 {
                            let value = self.expr(*value);
                            let name = self.name(*member);
                            parts.push(asking(Kind::Init, line(*member), name, vec![value]));
                        }
                    } else {
                        parts.push(self.expr(part));
                    }
                }
                tree(Kind::Other, at, "with", parts)
            }
            "anonymous_object_creation_expression" => {
                let parts = self.anonymous(node);
                tree(Kind::Other, at, "{}", parts)
            }
            "array_creation_expression" | "stackalloc_expression" => {
                let ty = node.child_by_field_name("type");
                let mut parts = Vec::new();
                let rank = ty.and_then(|ty| ty.child_by_field_name("rank"));
                for part in [rank, child_of_kind(node, "initializer_expression")] {
                    parts.extend(part.map(|part| self.all(part)).unwrap_or_default());
                }
                let mut made = tree(Kind::Other, at, "new[]", parts);
                made.ty = ty.map(|ty| self.ty(ty));
                made
            }
            "implicit_array_creation_expression" | "implicit_stackalloc_expression" => {
                let parts = children(node)
                    .into_iter()
                    .flat_map(|list| self.all(list))
                    .collect();
                tree(Kind::Other, at, "new[]", parts)
            }
            "initializer_expression" => {
                let parts = self.written(node);
                tree(Kind::Other, at, "{}", parts)
            }
            "collection_expression" => {
                let parts = children(node)
                    .into_iter()
                    .flat_map(children)
                    .map(|element| {
                        let parts = self.all(element);
                        let value = ir::Node::ungroup(line(element), parts);
                        if element.kind() == "spread_element" {
                            ir::Node::new(Kind::Spread, line(element)).with(vec![value])
                        } else {
                            value
                        }
                    })
                    .collect();
                tree(Kind::Other, at, "[]", parts)
            }
            "element_access_expression" | "element_binding_expression" => {
                let mut parts = match node.child_by_field_name("expression") {
                    Some(base) => vec![self.expr(base)],
                    None => self.bound.pop().into_iter().collect(),
                };
                parts.extend(match node.child_by_field_name("subscript") {
                    Some(list) => self.arguments(list),
                    None => self.arguments(node),
                });
                if (2..=4).contains(&parts.len()) {
                    ir::Node::new(Kind::Index, at).with(parts)
                } else {
                    tree(Kind::Other, at, "[]", parts)
                }
            }
            "range_expression" => {
                let parts = self.all(node);
                tree(Kind::Other, at, ":", parts)
            }
            "assignment_expression" => self.assignment(node),
            "postfix_unary_expression" | "prefix_unary_expression" => {
                let mut cursor = node.walk();
                let operator = node
                    .children(&mut cursor)
                    .find(|part| !part.is_named() && !matches!(part.kind(), "this" | "base"))
                    .map_or("", |part| self.text(part));
                let mut parts = self.all(node);
                match operator {
                    "++" | "--" => {
                        parts.push(ir::Node::named(Kind::Op, at, operator));
                        ir::Node::new(Kind::Assign, at).with(parts)
                    }
                    "&" if parts.len() == 1 => ir::Node::new(Kind::Address, at).with(parts),
                    "*" if parts.len() == 1 => ir::Node::new(Kind::Deref, at).with(parts),
                    _ => tree(Kind::Op, at, operator, parts),
                }
            }
            "ref_expression" => {
                let value = self.all(node);
                ir::Node::new(Kind::Address, at).with(vec![ir::Node::ungroup(at, value)])
            }
            "binary_expression" => self.binary(node),
            "conditional_expression" => {
                let parts = ["condition", "consequence", "alternative"]
                    .iter()
                    .filter_map(|field| self.field_expr(node, field))
                    .collect();
                ir::Node::new(Kind::Branch, at).with(parts)
            }
            "switch_expression" => {
                let mut parts = Vec::new();
                for part in children(node) {
                    if part.kind() == "switch_expression_arm" {
                        let subject = parts.first().cloned();
                        parts.push(self.arm(part, subject.as_ref()));
                    } else {
                        parts.push(self.expr(part));
                    }
                }
                ir::Node::new(Kind::Branch, at).with(parts)
            }
            "cast_expression" | "as_expression" => {
                let (value, ty) = match kind {
                    "cast_expression" => ("value", "type"),
                    _ => ("left", "right"),
                };
                let value = self.field_expr(node, value).into_iter().collect();
                let ty = node.child_by_field_name(ty).map(|ty| self.ty(ty));
                let mut view =
                    ir::Node::new(Kind::View, at).with(vec![ir::Node::ungroup(at, value)]);
                view.name = Some("as".to_owned());
                view.ty = ty;
                view
            }
            "is_expression" => {
                let mut parts: Vec<ir::Node> = self.field_expr(node, "left").into_iter().collect();
                let ty = node.child_by_field_name("right").map(|ty| self.ty(ty));
                parts.push(tested(at, ty, Vec::new()));
                tree(Kind::Op, at, "is", parts)
            }
            "is_pattern_expression" => {
                let mut parts: Vec<ir::Node> =
                    self.field_expr(node, "expression").into_iter().collect();
                let subject = parts.first().cloned();
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.pattern(pattern, subject.as_ref(), &mut parts);
                }
                tree(Kind::Op, at, "is", parts)
            }
            "lambda_expression" | "anonymous_method_expression" => {
                let mut cursor = node.walk();
                let parameters = node
                    .children_by_field_name("parameters", &mut cursor)
                    .find(|part| matches!(part.kind(), "parameter_list" | "implicit_parameter"));
                let returns = self.returns.take();
                let mut closure = self.closure(node, parameters);
                closure.ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
                self.returns = returns;
                closure
            }
            "await_expression" => {
                let value = self.all(node);
                ir::Node::new(Kind::Await, at).with(vec![ir::Node::ungroup(at, value)])
            }
            "throw_expression" => {
                let parts = self.all(node);
                tree(Kind::Op, at, "throw", parts)
            }
            "tuple_expression" => {
                let parts = self.arguments(node);
                ir::Node::new(Kind::Group, at).with(parts)
            }
            // `out var x`, `var (a, b)`.
            "declaration_expression" => {
                let ty = node
                    .child_by_field_name("type")
                    .and_then(|ty| self.declared(ty));
                match child_of_kind(node, "parenthesized_variable_designation") {
                    Some(names) => {
                        let mut pattern = Vec::new();
                        self.designation(names, ty.as_ref(), &mut pattern);
                        ir::Node::binding(at, pattern, Vec::new())
                    }
                    None => match self.field_name(node, "name") {
                        Some("_") | None => tree(Kind::Other, at, "_", Vec::new()),
                        Some(name) => self.local(name, at, ty, None),
                    },
                }
            }
            "typeof_expression" | "sizeof_expression" | "default_expression" => {
                let name = kind.trim_end_matches("_expression");
                let mut lowered = ir::Node::named(Kind::Other, at, name);
                lowered.ty = node.child_by_field_name("type").map(|ty| self.ty(ty));
                lowered
            }
            "query_expression" => self.scoped(|lowerer| {
                let mut parts = Vec::new();
                for clause in children(node) {
                    lowerer.clause(clause, &mut parts);
                }
                tree(Kind::Loop, at, "query", parts)
            }),
            "local_function_statement" => {
                let mut parts = Vec::new();
                self.statement(node, &mut parts);
                ir::Node::ungroup(at, parts)
            }
            _ => {
                let parts = self.all(node);
                tree(Kind::Other, at, kind, parts)
            }
        }
    }

    /// A clause of a query: what it runs over before the name it gives each
    /// element, a `let` of `let`'s value, or what it works out.
    fn clause(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let at = line(node);
        let name = node.child_by_field_name("name");
        let ty = node.child_by_field_name("type");
        let mut values = Vec::new();
        let mut into = None;
        for part in children(node) {
            if part.kind() == "join_into_clause" {
                into = self.field_name(part, "name");
            } else if Some(part) != name && Some(part) != ty {
                values.push(part);
            }
        }
        let ty = ty.and_then(|ty| self.declared(ty));
        let mut values = values.into_iter();
        if let Some(name) = name {
            let value = values.next().map(|value| self.expr(value));
            let name = self.name(name);
            if node.kind() == "let_clause" {
                out.push(self.local(name, at, ty, value));
            } else {
                out.extend(value);
                out.push(self.local(name, at, ty, None));
            }
        }
        for value in values {
            out.push(self.expr(value));
        }
        if let Some(name) = into {
            out.push(self.local(name, at, None, None));
        }
    }

    /// `new { Id = queue.Id, queue.Name }`: an `other` for each value named.
    fn anonymous(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let mut cursor = node.walk();
        let all: Vec<Node<'_>> = node.children(&mut cursor).collect();
        let mut parts = Vec::new();
        for (at, part) in all.iter().enumerate() {
            let next = all.get(at + 1).map(|next| next.kind());
            if next == Some("=") || !(part.is_named() || part.kind() == "this") {
                continue;
            }
            if part.kind() == "comment" || part.kind().starts_with("preproc_") {
                continue;
            }
            let value = self.expr(*part);
            let named = at
                .checked_sub(2)
                .filter(|&name| all[name + 1].kind() == "=")
                .map(|name| self.name(all[name]));
            parts.push(match named {
                Some(name) => tree(Kind::Other, line(*part), name, vec![value]),
                None => value,
            });
        }
        parts
    }

    fn assignment(&mut self, node: Node<'_>) -> ir::Node {
        let at = line(node);
        let operator = node
            .child_by_field_name("operator")
            .map_or("=", |operator| self.text(operator));
        // What the names declared are bound to is read before they are.
        let deconstructed = node
            .child_by_field_name("left")
            .filter(|left| matches!(left.kind(), "declaration_expression" | "tuple_expression"));
        if let Some(left) = deconstructed {
            let value: Vec<ir::Node> = self.field_expr(node, "right").into_iter().collect();
            let mut target = self.expr(left);
            if target.kind == Kind::Bind {
                let pattern = target
                    .children
                    .pop()
                    .map_or_else(Vec::new, |group| group.children);
                return ir::Node::binding(at, pattern, value);
            }
            let declares = |part: &ir::Node| {
                part.kind == Kind::Let || (part.kind == Kind::Other && part.name() == "_")
            };
            if target.kind == Kind::Group && target.children.iter().all(declares) {
                return ir::Node::binding(at, target.children, value);
            }
            let mut parts = vec![target];
            parts.extend(value);
            return ir::Node::new(Kind::Assign, at).with(parts);
        }
        let mut parts: Vec<ir::Node> = self.field_expr(node, "left").into_iter().collect();
        let value = self.field_expr(node, "right");
        if operator == "=" {
            parts.extend(value);
        } else {
            parts.push(tree(Kind::Op, at, operator, value.into_iter().collect()));
        }
        ir::Node::new(Kind::Assign, at).with(parts)
    }

    /// Unwind left-nested binary expressions iteratively, so a long chain of
    /// `+` or `&&` stays O(1) in lowering's stack.
    fn binary(&mut self, mut node: Node<'_>) -> ir::Node {
        let mut chain = Vec::new();
        while node.kind() == "binary_expression" {
            let operator = node
                .child_by_field_name("operator")
                .map_or("", |operator| self.text(operator));
            chain.push((line(node), operator, node.child_by_field_name("right")));
            let Some(left) = node.child_by_field_name("left") else {
                break;
            };
            node = left;
        }
        let mut value = match node.kind() {
            "binary_expression" => None,
            _ => Some(self.expr(node)),
        };
        for (at, operator, right) in chain.into_iter().rev() {
            let mut parts: Vec<ir::Node> = value.into_iter().collect();
            parts.extend(right.map(|right| self.expr(right)));
            value = Some(tree(Kind::Op, at, operator, parts));
        }
        value.unwrap_or_else(|| ir::Node::new(Kind::Other, line(node)))
    }
}
