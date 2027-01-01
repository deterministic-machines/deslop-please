//! Code, as nodes. Rust's syntax lowers as `docs/ir.md` says, and as this:
//!
//! - `self` is a `local`; a path is a `name` written with `::`.
//! - `*x` is an `other` named `*`, `x?` one named `?`, `x.await` one named
//!   `.await`, `(x)` one named `()`; `!x` and `-x` are `op`s of one part.
//! - A macro is an `op` named with its `!`, holding its arguments where they
//!   parse as code; `vec!` only builds a value and is an `other`.
//! - `x.m::<T>()` calls an `other` named `::<>`, holding the `field` and the
//!   types.
//! - A `let` whose pattern is more than a name, `if let`, and a pattern of a
//!   `for` or a closure, are an `other` named `let`: the value, if any, then
//!   a `let` for each name the pattern binds and a `name` for each path it
//!   names. A match arm is an `other` named `arm`: its pattern's parts, its
//!   guard, its value.
//! - An item or a `use` written in a block is its own def or import, and an
//!   `other` named by its syntax in the block.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lowered::ask;
use crate::treesitter::syntax::{self, child_of, has_child, named_children};

use super::{Lowerer, def_kind, names_path};

impl Lowerer<'_> {
    /// What `node` has as its `field`, as code.
    pub(super) fn expr_at(&mut self, node: Node<'_>, field: &str) -> Option<ir::Node> {
        let value = node.child_by_field_name(field)?;
        Some(self.expr(value))
    }

    /// `node`, as code.
    pub(super) fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let named = |kind: Kind, name: &str| ir::Node::named(kind, line, name);
        match node.kind() {
            "identifier" => self.identifier(node),
            "self" => named(Kind::Local, "self"),
            "super" | "crate" | "metavariable" => named(Kind::Name, self.text(node)),
            "scoped_identifier" | "generic_function" => {
                self.path_name(node, !self.path_handled_elsewhere(node))
            }
            "scoped_type_identifier_in_expression_position" => self.path_name(node, false),
            "type_identifier"
            | "primitive_type"
            | "scoped_type_identifier"
            | "generic_type"
            | "generic_type_with_turbofish"
            | "reference_type"
            | "pointer_type"
            | "array_type"
            | "tuple_type"
            | "unit_type"
            | "never_type"
            | "function_type"
            | "abstract_type"
            | "dynamic_type"
            | "bounded_type"
            | "qualified_type"
            | "bracketed_type" => self.type_node(node),
            "integer_literal" | "float_literal" | "string_literal" | "raw_string_literal"
            | "char_literal" | "boolean_literal" => named(Kind::Lit, self.text(node)),
            "field_expression" => self.field(node),
            "call_expression" => self.call(node),
            "struct_expression" => self.struct_expression(node),
            "assignment_expression" => {
                let parts = self.fields_of(node, &["left", "right"]);
                ir::Node::new(Kind::Assign, line).with(parts)
            }
            "compound_assignment_expr" => {
                let left = self.fields_of(node, &["left"]);
                let right = self.fields_of(node, &["right"]);
                let operator = self.operator(node);
                let op = named(Kind::Op, &operator).with(right);
                ir::Node::new(Kind::Assign, line).with(left.into_iter().chain([op]).collect())
            }
            "binary_expression" => {
                let parts = self.fields_of(node, &["left", "right"]);
                named(Kind::Op, &self.operator(node)).with(parts)
            }
            "unary_expression" => {
                let operator = self.operator(node);
                let parts = self.parts(node);
                let kind = if operator == "*" {
                    Kind::Deref
                } else {
                    Kind::Op
                };
                named(kind, &operator).with(parts)
            }
            "reference_expression" => {
                let mutable = has_child(node, "mutable_specifier");
                let value = self.fields_of(node, &["value"]);
                named(Kind::Ref, if mutable { "&mut" } else { "&" }).with(value)
            }
            "index_expression" => {
                // A macro's arguments can read as one with other than two parts.
                let parts = self.parts(node);
                let kind = if parts.len() == 2 {
                    Kind::Index
                } else {
                    Kind::Other
                };
                ir::Node::new(kind, line).with(parts)
            }
            "parenthesized_expression" => ir::Node::ungroup(line, self.parts(node)),
            "tuple_expression" | "unit_expression" => {
                named(Kind::Other, "tuple").with(self.parts(node))
            }
            "array_expression" => {
                let filled = node.child_by_field_name("length").is_some();
                let name = if filled { "[;]" } else { "array" };
                named(Kind::Other, name).with(self.parts(node))
            }
            "break_expression" | "continue_expression" => {
                let parts = self.children(node).into_iter().map(|part| self.expr(part));
                let parts = parts.collect();
                named(Kind::Other, node.kind()).with(parts)
            }
            "type_cast_expression" => {
                let mut parts = self.fields_of(node, &["value"]);
                parts.extend(
                    node.child_by_field_name("type")
                        .map(|ty| self.type_node(ty)),
                );
                named(Kind::Other, "as").with(parts)
            }
            "range_expression" | "range_pattern" => {
                let operator = self.operator(node);
                let mut parts = self.parts(node);
                let from = node.child(0).filter(Node::is_named);
                if from.is_none() && !parts.is_empty() {
                    parts.insert(0, ir::Node::left_out(line));
                }
                named(Kind::Other, &operator).with(parts)
            }
            "negative_literal" => named(Kind::Lit, self.text(node)),
            "try_expression" => named(Kind::Propagate, "?").with(self.parts(node)),
            "await_expression" => named(Kind::Await, ".await").with(self.parts(node)),
            "block" | "unsafe_block" => self.block(node),
            "expression_statement" | "else_clause" => match self.children(node).first() {
                Some(&inner) => self.expr(inner),
                None => named(Kind::Other, node.kind()),
            },
            "if_expression" => {
                let mut parts = self.fields_of(node, &["condition", "consequence"]);
                parts.extend(self.expr_at(node, "alternative"));
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "let_condition" => {
                let value = self.fields_of(node, &["value"]);
                let pattern = node
                    .child_by_field_name("pattern")
                    .map(|pattern| self.pattern_of(pattern, value.first()))
                    .unwrap_or_default();
                ir::Node::binding(line, pattern, value)
            }
            "let_chain" => named(Kind::Other, "&&").with(self.parts(node)),
            "match_expression" => {
                let mut parts = self.fields_of(node, &["value"]);
                let value = parts.first().cloned();
                if let Some(arms) = node.child_by_field_name("body") {
                    for arm in self.children(arms) {
                        parts.push(self.arm(arm, value.as_ref()));
                    }
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "while_expression" => {
                let parts = self.fields_of(node, &["condition", "body"]);
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "loop_expression" => {
                let parts = self.fields_of(node, &["body"]);
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "for_expression" => {
                let mut parts = self.fields_of(node, &["value"]);
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    parts.push(self.binding(pattern, None, Vec::new(), line));
                }
                parts.extend(self.fields_of(node, &["body"]));
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "closure_expression" => self.closure(node),
            "return_expression" => ir::Node::new(Kind::Return, line).with(self.parts(node)),
            "macro_invocation" => self.macro_call(node),
            "let_declaration" => self.let_declaration(node),
            "label" | "lifetime" => named(Kind::Other, self.text(node)),
            kind => named(Kind::Other, kind).with(self.parts(node)),
        }
    }

    /// Each named part of `node` that is code, as code.
    fn parts(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        self.children(node)
            .into_iter()
            .filter(|child| !matches!(child.kind(), "label" | "lifetime"))
            .map(|child| self.expr(child))
            .collect()
    }

    /// The parts of `node` in the fields named, those it has.
    fn fields_of(&mut self, node: Node<'_>, fields: &[&str]) -> Vec<ir::Node> {
        fields
            .iter()
            .filter_map(|field| node.child_by_field_name(field))
            .map(|child| self.expr(child))
            .collect()
    }

    /// The operator `node` is written with: its field, or its first token
    /// that is no part of it.
    fn operator(&self, node: Node<'_>) -> String {
        if let Some(operator) = node.child_by_field_name("operator") {
            return self.text(operator).to_owned();
        }
        let mut cursor = node.walk();
        let token = node.children(&mut cursor).find(|child| !child.is_named());
        token
            .map(|token| self.text(token).to_owned())
            .unwrap_or_default()
    }

    /// An identifier read as code: a local when the def binds its name, and
    /// otherwise a `name`, which asks to be bound where Rust reads it as a
    /// value.
    fn identifier(&self, node: Node<'_>) -> ir::Node {
        let name = self.text(node);
        let line = self.line(node);
        if self.locals.contains(name) {
            return ir::Node::named(Kind::Local, line, name);
        }
        let mut node_ = ir::Node::named(Kind::Name, line, name);
        if self.identifier_is_use(node) {
            node_.symbol = ask();
        }
        node_
    }

    /// Whether an identifier is read where an expression goes, rather than
    /// named by syntax that declares it or reads it otherwise.
    fn identifier_is_use(&self, node: Node<'_>) -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        match parent.kind() {
            "let_declaration" | "for_expression" | "let_condition" => {
                parent.child_by_field_name("pattern") != Some(node)
            }
            "field_expression"
            | "arguments"
            | "block"
            | "binary_expression"
            | "unary_expression"
            | "reference_expression"
            | "assignment_expression"
            | "compound_assignment_expr"
            | "index_expression"
            | "array_expression"
            | "tuple_expression"
            | "if_expression"
            | "match_expression"
            | "while_expression"
            | "loop_expression"
            | "return_expression"
            | "break_expression"
            | "expression_statement"
            | "try_expression"
            | "await_expression"
            | "type_cast_expression"
            | "range_expression"
            | "field_initializer"
            | "unsafe_block"
            | "struct_expression"
            | "parenthesized_expression" => true,
            _ => false,
        }
    }

    /// `value.field`, asking for the member it names.
    fn field(&mut self, node: Node<'_>) -> ir::Node {
        let member = node
            .child_by_field_name("field")
            .map(|field| self.text(field).to_owned())
            .unwrap_or_default();
        let mut field = ir::Node::named(Kind::Field, self.line(node), member);
        field.symbol = ask();
        field.children = self.fields_of(node, &["value"]);
        field
    }

    fn call(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let callee = match node.child_by_field_name("function") {
            Some(function) => self.callee(function),
            None => ir::Node::named(Kind::Other, line, "callee"),
        };
        let mut parts = vec![callee];
        if let Some(arguments) = node.child_by_field_name("arguments") {
            parts.extend(self.parts(arguments));
        }
        ir::Node::new(Kind::Call, line).with(parts)
    }

    /// What a call calls: a method's `field`, or a path's `name`, each
    /// asking for what it names.
    fn callee(&mut self, function: Node<'_>) -> ir::Node {
        match function.kind() {
            "field_expression" => self.field(function),
            // A parameter or a local that is called is still a local.
            "identifier" if self.locals.contains(self.text(function)) => self.identifier(function),
            "identifier"
            | "scoped_identifier"
            | "scoped_type_identifier_in_expression_position" => self.path_name(function, true),
            "generic_function" => match function.child_by_field_name("function") {
                Some(method) if method.kind() == "field_expression" => {
                    let mut parts = vec![self.field(method)];
                    parts.extend(self.path_types(function));
                    ir::Node::named(Kind::Other, self.line(function), "::<>").with(parts)
                }
                _ => self.path_name(function, true),
            },
            _ => self.expr(function),
        }
    }

    /// `Path { field: value, ..rest }`: a `new` asking for the type, an
    /// `init` asking for each field.
    fn struct_expression(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let Some(name) = node.child_by_field_name("name") else {
            return ir::Node::named(Kind::Other, line, "struct_expression").with(self.parts(node));
        };
        let path = self.expr_path(name);
        let mut new = ir::Node::named(Kind::New, self.line(name), path.join("::"));
        if !path.is_empty() {
            new.symbol = ask();
        }
        // A path written with `::` is named a second time, as a type.
        if name.kind() == "scoped_type_identifier" {
            new.children
                .push(self.path_name(name, !self.in_use_declaration(name)));
        } else {
            new.children.extend(self.path_types(name));
        }
        if let Some(body) = node.child_by_field_name("body") {
            for initializer in self.children(body) {
                let (field, value) = match initializer.kind() {
                    "field_initializer" => (
                        initializer.child_by_field_name("field"),
                        initializer.child_by_field_name("value"),
                    ),
                    "shorthand_field_initializer" => {
                        let field = initializer.named_child(0);
                        (field, field)
                    }
                    _ => {
                        let rest = self.parts(initializer);
                        new.children.push(
                            ir::Node::named(Kind::Other, self.line(initializer), "..").with(rest),
                        );
                        continue;
                    }
                };
                let Some(field) = field else { continue };
                let mut init = ir::Node::named(Kind::Init, self.line(field), self.text(field));
                init.symbol = ask();
                init.children.extend(value.map(|value| self.expr(value)));
                new.children.push(init);
            }
        }
        new
    }

    /// A block's statements, in order. An item written in it is a def of
    /// its own and a `use` an import of its module; each leaves an `other`.
    pub(super) fn block(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        for child in self.children(node) {
            let kind = child.kind();
            let item = def_kind(kind).is_some() || matches!(kind, "mod_item" | "use_declaration");
            if item && !self.in_macro {
                if !self.dry {
                    match kind {
                        "mod_item" => self.module(child),
                        "use_declaration" => self.import(child),
                        _ => {
                            self.decl(child, None);
                        }
                    }
                }
                let name = match kind {
                    "use_declaration" => self.text(child),
                    _ => kind,
                };
                parts.push(ir::Node::named(Kind::Other, self.line(child), name));
            } else {
                parts.push(self.expr(child));
            }
        }
        ir::Node::block(line, parts)
    }

    fn let_declaration(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let ty = self.ty_at(node, "type");
        let value: Vec<ir::Node> = self.fields_of(node, &["value"]);
        let mut parts = Vec::new();
        if let Some(pattern) = node.child_by_field_name("pattern") {
            parts = self.pattern_of(pattern, value.first());
        }
        let otherwise = self.fields_of(node, &["alternative"]);
        if let [single] = parts.as_slice()
            && single.kind == Kind::Let
            && otherwise.is_empty()
        {
            let mut binding = ir::Node::named(Kind::Let, line, single.name()).with(value);
            binding.ty = ty;
            binding.mutable = has_child(node, "mutable_specifier");
            return binding;
        }
        let mut binding = ir::Node::binding(line, parts, value);
        if !otherwise.is_empty() {
            binding = ir::Node::named(Kind::Branch, line, "let")
                .with(std::iter::once(binding).chain(otherwise).collect());
        }
        binding.ty = ty;
        binding
    }

    /// What a pattern binds, as one `let` when it binds a name and is no
    /// more, and as a `bind` of its parts otherwise.
    fn binding(
        &mut self,
        pattern: Node<'_>,
        ty: Option<ir::Type>,
        value: Vec<ir::Node>,
        line: u32,
    ) -> ir::Node {
        let parts = self.pattern(pattern);
        if let [single] = parts.as_slice()
            && single.kind == Kind::Let
        {
            let mut binding = ir::Node::named(Kind::Let, line, single.name()).with(value);
            binding.ty = ty;
            binding.mutable = single.mutable;
            return binding;
        }
        let mut binding = ir::Node::binding(line, parts, value);
        binding.ty = ty;
        binding
    }

    /// A pattern that takes a value apart by place: `parts`, and then what
    /// each of its own does, which may be to leave something out.
    fn taken_apart(&mut self, name: &str, node: Node<'_>, mut parts: Vec<ir::Node>) -> ir::Node {
        let ty = node.child_by_field_name("type");
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            let is_part = child.is_named() && self.is_code(child) && Some(child) != ty;
            if is_part || child.kind() == "_" {
                parts.extend(self.pattern_part(child));
            }
        }
        ir::Node::named(Kind::Other, self.line(node), name).with(parts)
    }

    /// The parts of a pattern, in order: a `let` for each name it binds, a
    /// `name` for each path it names, and what else it holds as code.
    fn pattern(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        let line = self.line(node);
        match node.kind() {
            "identifier" if names_path(self.text(node)) => vec![self.path_name(node, true)],
            "identifier" => vec![ir::Node::named(Kind::Let, line, self.text(node))],
            "_" => vec![ir::Node::left_out(line)],
            "remaining_field_pattern" => vec![ir::Node::named(Kind::Other, line, "..")],
            "tuple_pattern" => vec![self.taken_apart("tuple", node, Vec::new())],
            "slice_pattern" => vec![self.taken_apart("array", node, Vec::new())],
            "or_pattern" => vec![self.taken_apart("|", node, Vec::new())],
            "mut_pattern" | "ref_pattern" | "reference_pattern" | "match_pattern"
            | "field_pattern" => {
                let mut parts: Vec<ir::Node> = self
                    .children(node)
                    .into_iter()
                    .flat_map(|child| self.pattern_part(child))
                    .collect();
                // `&mut x` takes a reference apart and declares nothing.
                if node.kind() != "reference_pattern"
                    && has_child(node, "mutable_specifier")
                    && let [name] = parts.as_mut_slice()
                {
                    name.mutable = true;
                }
                parts
            }
            "captured_pattern" => vec![self.taken_apart("@", node, Vec::new())],
            "struct_pattern" => self.struct_pattern(node, None),
            "tuple_struct_pattern" => {
                let ty = self.expr_at(node, "type");
                vec![self.taken_apart("()", node, ty.into_iter().collect())]
            }
            "shorthand_field_identifier" => {
                vec![ir::Node::named(Kind::Let, line, self.text(node))]
            }
            _ => vec![self.expr(node)],
        }
    }

    /// What the struct patterns written as parameters of a function take
    /// apart, as bindings that run before its body.
    pub(super) fn parameter_patterns(&mut self, function: Node<'_>) -> Vec<ir::Node> {
        let Some(parameters) = function.child_by_field_name("parameters") else {
            return Vec::new();
        };
        let mut taken = Vec::new();
        for parameter in self.children(parameters) {
            let Some(pattern) = parameter.child_by_field_name("pattern").filter(|pattern| {
                parameter.kind() == "parameter" && pattern.kind() == "struct_pattern"
            }) else {
                continue;
            };
            let ty = self.ty_at(parameter, "type");
            let line = self.line(parameter);
            taken.push(self.binding(pattern, ty, Vec::new(), line));
        }
        taken
    }

    /// The parts of a pattern that takes `value` apart. A struct pattern
    /// written for a variable, such as `self` or `*q`, takes its fields from
    /// it, so `let Self { items, .. } = self` reads `self.items`. Any other
    /// value is not written twice; the fields are those of the type the
    /// pattern names.
    fn pattern_of(&mut self, node: Node<'_>, value: Option<&ir::Node>) -> Vec<ir::Node> {
        match value.filter(|value| is_place(value)) {
            Some(place) if node.kind() == "struct_pattern" => {
                self.struct_pattern(node, Some(place))
            }
            _ => self.pattern(node),
        }
    }

    /// `Path { field, name: pattern, ref mut other, .. }`: the path named,
    /// then each field it takes as a borrow of that field of `place`, or of
    /// the type when the place is not known, followed by what the field
    /// binds.
    fn struct_pattern(&mut self, node: Node<'_>, place: Option<&ir::Node>) -> Vec<ir::Node> {
        let ty = node.child_by_field_name("type");
        let named = ty.map(|ty| self.expr(ty));
        let mut parts = Vec::new();
        let mut takes = false;
        for child in self.children(node) {
            if Some(child) == ty {
                continue;
            }
            if child.kind() == "field_pattern"
                && let Some(field) = child.child_by_field_name("name")
                && let Some(owner) = place.or(named.as_ref())
            {
                let line = self.line(field);
                let mut member = ir::Node::named(Kind::Field, line, self.text(field));
                member.symbol = ask();
                member.children.push(owner.clone());
                let mode = if binds_by_mutable_reference(child) {
                    "&mut"
                } else {
                    "&"
                };
                parts.push(ir::Node::named(Kind::Ref, line, mode).with(vec![member]));
                takes = true;
            }
            parts.extend(self.pattern_part(child));
        }
        // A field of the type names the type itself.
        let named = named.filter(|_| place.is_some() || !takes);
        let parts = named.into_iter().chain(parts).collect();
        vec![ir::Node::named(Kind::Other, self.line(node), "{}").with(parts)]
    }

    /// A part of a pattern: a name a field pattern gives its field is no
    /// binding.
    fn pattern_part(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        match node.kind() {
            "field_identifier" | "mutable_specifier" => Vec::new(),
            _ => self.pattern(node),
        }
    }

    fn arm(&mut self, node: Node<'_>, value: Option<&ir::Node>) -> ir::Node {
        let line = self.line(node);
        if node.kind() != "match_arm" {
            return self.expr(node);
        }
        let case = node.child_by_field_name("pattern");
        let mut parts = case.map_or_else(Vec::new, |case| self.case(case, value));
        parts.extend(self.fields_of(node, &["value"]));
        ir::Node::named(Kind::Other, line, "arm").with(parts)
    }

    /// What an arm takes: the parts of its pattern, and then its condition.
    fn case(&mut self, node: Node<'_>, value: Option<&ir::Node>) -> Vec<ir::Node> {
        let condition = node.child_by_field_name("condition");
        let mut parts = Vec::new();
        for child in self.children(node) {
            if Some(child) == condition {
                parts.push(self.expr(child));
            } else {
                parts.extend(self.pattern_of(child, value));
            }
        }
        parts
    }

    fn closure(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in self.children(parameters) {
                let at = self.line(parameter);
                if parameter.kind() == "parameter" {
                    let ty = self.ty_at(parameter, "type");
                    match parameter.child_by_field_name("pattern") {
                        Some(pattern) => parts.push(self.binding(pattern, ty, Vec::new(), at)),
                        None => parts.push(ir::Node::named(Kind::Other, at, "let")),
                    }
                } else {
                    parts.push(self.binding(parameter, None, Vec::new(), at));
                }
            }
        }
        parts.extend(self.fields_of(node, &["body"]));
        ir::Node::new(Kind::Closure, line).with(parts)
    }

    /// A macro's call: an `op` named with its `!`, or an `other` for `vec!`,
    /// holding what its arguments are when read as code, or for `matches!`
    /// the `branch` that it is.
    pub(super) fn macro_call(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let path = node
            .child_by_field_name("macro")
            .map(|path| self.text(path).to_owned())
            .unwrap_or_default();
        let last = ir::last(&path);
        let name = format!("{last}!");
        if last == "matches"
            && let Some((mut parts, case)) = self.with_case(node, |lowerer, value, case| {
                let case = lowerer.case(case, value.first());
                (value, case)
            })
        {
            let mut arm = ir::Node::named(Kind::Other, line, "arm").with(case);
            arm.children.push(ir::Node::named(Kind::Lit, line, "true"));
            parts.push(arm);
            return ir::Node::named(Kind::Branch, line, name).with(parts);
        }
        let kind = if last == "vec" { Kind::Other } else { Kind::Op };
        let arguments = self.in_arguments(node, |lowerer, root| lowerer.parts(root));
        ir::Node::named(kind, line, format!("{path}!")).with(arguments.unwrap_or_default())
    }

    /// Reads a macro's arguments, parsed on their own at the place they are
    /// written: a token tree is a list of expressions when it parses as one.
    pub(super) fn in_arguments<R>(
        &mut self,
        node: Node<'_>,
        read: impl FnOnce(&mut Self, Node<'_>) -> R,
    ) -> Option<R> {
        let arguments = child_of(node, &["token_tree"])?;
        let at = arguments.start_byte();
        let text = format!("{};", self.written(at, arguments.end_byte())?);
        Some(self.reading(&text, at, arguments, read))
    }

    /// Reads the value of a call of `matches!`, and the pattern with the
    /// condition that it is told apart by as the `match_pattern` they are.
    pub(super) fn with_case<R>(
        &mut self,
        node: Node<'_>,
        read: impl FnOnce(&mut Self, Vec<ir::Node>, Node<'_>) -> R,
    ) -> Option<R> {
        // No longer than `matches!(`, which is written before a pattern too.
        const BEFORE: &str = "match 0 {";
        let arguments = child_of(node, &["token_tree"])?;
        let mut cursor = arguments.walk();
        let comma = arguments
            .children(&mut cursor)
            .find(|child| child.kind() == ",")?;
        let case = self.written(comma.end_byte(), arguments.end_byte() - 1)?;
        let case = case.trim_end().trim_end_matches(',');
        let case = format!("{BEFORE}{case} => 0}}");
        let value = self.written(arguments.start_byte(), comma.start_byte())?;
        let value = format!("{value});");
        let value = self.reading(&value, arguments.start_byte(), arguments, |it, root| {
            it.parts(root)
        });
        let at = comma.end_byte() - BEFORE.len();
        self.reading(&case, at, comma, |lowerer, root| {
            let whole = Some(root).filter(|root| !root.has_error());
            let arm = std::iter::successors(whole, |node| named_children(*node).last())
                .find(|node| node.kind() == "match_arm")?;
            Some(read(lowerer, value, arm.child_by_field_name("pattern")?))
        })
    }

    /// What is written from byte `from` to `to` of the text being read.
    fn written(&self, from: usize, to: usize) -> Option<&str> {
        self.source.get(self.offset + from..self.offset + to)
    }

    /// Reads the tree of `text`, which is written from byte `at` on, but for
    /// what makes it whole, and starts on the line that `first` does.
    fn reading<R>(
        &mut self,
        text: &str,
        at: usize,
        first: Node<'_>,
        read: impl FnOnce(&mut Self, Node<'_>) -> R,
    ) -> R {
        let tree = syntax::parse(tree_sitter_rust::LANGUAGE, text);
        let saved = (self.offset, self.line_offset, self.in_macro);
        self.offset += at;
        self.line_offset += first.start_position().row as u32;
        self.in_macro = true;
        let read = read(self, tree.root_node());
        (self.offset, self.line_offset, self.in_macro) = saved;
        read
    }
}

/// Types written where code goes: `Vec::<u32>::new`, `x as u64`.
impl Lowerer<'_> {
    /// A type written in code, as a `name` with what it is applied to.
    pub(super) fn type_node(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let other = |name: &str, children: Vec<ir::Node>| {
            ir::Node::named(Kind::Other, line, name).with(children)
        };
        match node.kind() {
            "type_identifier" => {
                let mut name = ir::Node::named(Kind::Name, line, self.text(node));
                if !self.type_name_is_definition(node) {
                    name.symbol = ask();
                }
                name
            }
            "primitive_type" | "metavariable" => ir::Node::named(Kind::Name, line, self.text(node)),
            "never_type" => ir::Node::named(Kind::Name, line, "!"),
            // What a constant parameter is given: `8` in `lanes::<8>`.
            kind if kind.ends_with("_literal") => self.expr(node),
            "scoped_type_identifier" => self.path_name(node, !self.in_use_declaration(node)),
            "scoped_identifier" | "generic_function" => {
                self.path_name(node, !self.path_handled_elsewhere(node))
            }
            "generic_type" | "generic_type_with_turbofish" => {
                let mut name = match node.child_by_field_name("type") {
                    Some(inner) => self.type_node(inner),
                    None => other(node.kind(), Vec::new()),
                };
                if let Some(arguments) = node.child_by_field_name("type_arguments") {
                    name.children.extend(
                        self.type_arguments(arguments)
                            .into_iter()
                            .map(|argument| self.type_node(argument)),
                    );
                }
                name
            }
            "reference_type" => {
                let mutable = has_child(node, "mutable_specifier");
                let inner = node
                    .child_by_field_name("type")
                    .map(|inner| self.type_node(inner));
                other(
                    if mutable { "&mut" } else { "&" },
                    inner.into_iter().collect(),
                )
            }
            "bracketed_type" | "parenthesized_type" => {
                let mut cursor = node.walk();
                let inner = node.named_children(&mut cursor).next();
                match inner {
                    Some(inner) => self.type_node(inner),
                    None => other(node.kind(), Vec::new()),
                }
            }
            "array_type" => {
                let mut children = Vec::new();
                children.extend(
                    node.child_by_field_name("element")
                        .map(|element| self.type_node(element)),
                );
                children.extend(self.expr_at(node, "length"));
                other("[]", children)
            }
            kind => {
                let name = match kind {
                    "pointer_type" if has_child(node, "mutable_specifier") => "*mut",
                    "pointer_type" => "*const",
                    "tuple_type" | "unit_type" => "()",
                    "function_type" => "fn",
                    "abstract_type" => "impl",
                    "dynamic_type" => "dyn",
                    "bounded_type" => "+",
                    "qualified_type" => "as",
                    "higher_ranked_trait_bound" => "for",
                    kind => kind,
                };
                let mut cursor = node.walk();
                let children: Vec<Node<'_>> = node
                    .named_children(&mut cursor)
                    .filter(|child| {
                        !matches!(
                            child.kind(),
                            "lifetime" | "mutable_specifier" | "line_comment" | "block_comment"
                        )
                    })
                    .collect();
                other(
                    name,
                    children
                        .into_iter()
                        .map(|child| self.type_node(child))
                        .collect(),
                )
            }
        }
    }

    /// A path written in code, as a `name`: asking for a symbol when `asks`,
    /// with the types written inside the path as its children.
    pub(super) fn path_name(&mut self, node: Node<'_>, asks: bool) -> ir::Node {
        let path = self.expr_path(node);
        let mut name = ir::Node::named(Kind::Name, self.line(node), path.join("::"));
        if asks && !path.is_empty() {
            name.symbol = ask();
        }
        name.children = self.path_types(node);
        name
    }

    /// The types written inside a path: `Task` in `Vec::<Task>::new`, `Queue`
    /// and `Iterator` in `<Queue as Iterator>::next`.
    pub(super) fn path_types(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        match node.kind() {
            "scoped_identifier"
            | "scoped_type_identifier"
            | "scoped_type_identifier_in_expression_position" => node
                .child_by_field_name("path")
                .map(|path| self.path_types(path))
                .unwrap_or_default(),
            "generic_function" => {
                let mut types = node
                    .child_by_field_name("function")
                    .map(|function| self.path_types(function))
                    .unwrap_or_default();
                if let Some(arguments) = node.child_by_field_name("type_arguments") {
                    types.extend(
                        self.type_arguments(arguments)
                            .into_iter()
                            .map(|argument| self.type_node(argument)),
                    );
                }
                types
            }
            "generic_type" | "generic_type_with_turbofish" => vec![self.type_node(node)],
            "bracketed_type" => {
                let mut cursor = node.walk();
                let inner = node.named_children(&mut cursor).next();
                match inner {
                    Some(inner) if inner.kind() == "qualified_type" => [
                        inner.child_by_field_name("type"),
                        inner.child_by_field_name("alias"),
                    ]
                    .into_iter()
                    .flatten()
                    .map(|ty| self.type_node(ty))
                    .collect(),
                    Some(inner) => vec![self.type_node(inner)],
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }
}

/// Whether `value` is a variable, borrowed or dereferenced: writing it again
/// as the owner of each field a pattern takes reads nothing more. A field
/// read or a call would be counted once for each field.
fn is_place(value: &ir::Node) -> bool {
    match value.kind {
        Kind::Local | Kind::Name => value.children.is_empty(),
        Kind::Ref | Kind::Deref => {
            matches!(value.children.as_slice(), [inner] if is_place(inner))
        }
        _ => false,
    }
}

/// Whether a field pattern binds its field with `ref mut`, written on the
/// field or on the pattern it gives it.
fn binds_by_mutable_reference(field_pattern: Node<'_>) -> bool {
    if has_child(field_pattern, "ref") && has_child(field_pattern, "mutable_specifier") {
        return true;
    }
    field_pattern
        .child_by_field_name("pattern")
        .is_some_and(|pattern| {
            pattern.kind() == "ref_pattern" && has_child(pattern, "mutable_specifier")
        })
}
