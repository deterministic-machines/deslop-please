//! Reference, local-binding, computation, macro, and wrapper body analysis
//! for the Rust Tree-sitter extractor.

use std::collections::HashSet;

use tree_sitter::Node;

use crate::treesitter::summary::{
    AccessMode, AccessorCandidate, AccessorFieldOp, CalleeExpr, ForwardingCandidate,
    FunctionBodySummary, InitExpr, LocalBinding, LocalDeclId, RawRef, RawRefKind, ReceiverExpr,
    TypeExpr,
};

use super::syntax::{
    OVERWRITES, PASSES, is_expression, return_lends_to_write, return_points, unwrap_argument,
};
use super::{Extractor, Nodes, RefSite, parse_rust};

/// Standard Rust collection, Option, Result, and Iterator combinators whose
/// single-argument closure receives the receiver's peeled inner/element type.
const CLOSURE_COMBINATORS: &[&str] = &[
    "all",
    "and_then",
    "any",
    "filter",
    "filter_map",
    "find",
    "find_map",
    "flat_map",
    "for_each",
    "inspect",
    "is_ok_and",
    "is_some_and",
    "map",
    "map_or",
    "map_or_else",
    "position",
    "retain",
    "retain_mut",
];

impl Extractor<'_> {
    // ----------------------------------------------------------- references

    pub(super) fn emit_refs(&mut self, sites: &[RefSite<'_>]) {
        let mut sites = sites.to_vec();
        sites.sort_by_key(|site| site.node().start_byte());
        for site in sites {
            match site {
                RefSite::Type(node) if !self.type_name_is_definition(node) => {
                    self.path_ref(node, vec![self.text(node).to_owned()]);
                }
                RefSite::TypePath(node) if !self.in_use_declaration(node) => {
                    self.path_ref(node, self.expr_path(node));
                }
                RefSite::Path(node) if !self.path_handled_elsewhere(node) => {
                    self.path_ref(node, self.expr_path(node));
                }
                RefSite::Struct(node) => self.struct_expression(node),
                RefSite::Call(node) => self.call_expression(node),
                RefSite::Field(node) => self.field_expression(node),
                RefSite::Identifier(node)
                    if self.identifier_is_use(node) && !self.is_local(node) =>
                {
                    self.path_ref(node, vec![self.text(node).to_owned()]);
                }
                _ => {}
            }
        }
    }

    /// A type name declared here rather than written here.
    fn type_name_is_definition(&self, node: Node<'_>) -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        match parent.kind() {
            "struct_item"
            | "union_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "associated_type"
            | "use_declaration"
            | "scoped_type_identifier"
            | "struct_expression" => true,
            "type_binding" => parent.child_by_field_name("name") == Some(node),
            _ => false,
        }
    }

    fn in_use_declaration(&self, node: Node<'_>) -> bool {
        let mut current = node.parent();
        while let Some(parent) = current {
            if parent.kind() == "use_declaration" {
                return true;
            }
            current = parent.parent();
        }
        false
    }

    fn path_handled_elsewhere(&self, node: Node<'_>) -> bool {
        let Some(parent) = node.parent() else {
            return false;
        };
        match parent.kind() {
            "call_expression" => parent.child_by_field_name("function") == Some(node),
            "macro_invocation"
            | "generic_function"
            | "scoped_identifier"
            | "scoped_type_identifier" => true,
            "struct_expression" => parent.child_by_field_name("name") == Some(node),
            _ => self.in_use_declaration(node),
        }
    }

    /// An identifier in expression position, not a name some syntax declares.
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

    fn is_local(&self, node: Node<'_>) -> bool {
        if node.kind() != "identifier" {
            return false;
        }
        let Some(holder) = self.scope.holder_at(node.start_byte() + self.offset) else {
            return false;
        };
        let name = self.text(node);
        self.params
            .get(&holder)
            .is_some_and(|params| params.contains(name))
            || self
                .local_names
                .get(&holder)
                .is_some_and(|names| names.contains(name))
    }

    fn struct_expression(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let path = self.expr_path(name);
        if !path.is_empty() {
            self.path_ref(name, path.clone());
        }
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let mut cursor = body.walk();
        let initializers: Vec<Node<'_>> = body.named_children(&mut cursor).collect();
        for initializer in initializers {
            let field = match initializer.kind() {
                "field_initializer" => initializer.child_by_field_name("field"),
                "shorthand_field_initializer" => initializer.named_child(0),
                _ => None,
            };
            if let Some(field) = field {
                let member = self.text(field).to_owned();
                self.member_ref(
                    field,
                    ReceiverExpr::Path(path.clone()),
                    member,
                    false,
                    AccessMode::CopyOrRead,
                );
            }
        }
    }

    fn field_expression(&mut self, node: Node<'_>) {
        let Some(parent) = node.parent() else {
            return;
        };
        // A method call names its member through its call.
        if parent.kind() == "call_expression"
            && parent.child_by_field_name("function") == Some(node)
        {
            return;
        }
        let (Some(receiver), Some(field)) = (
            node.child_by_field_name("value"),
            node.child_by_field_name("field"),
        ) else {
            return;
        };
        let member = self.text(field).to_owned();
        let receiver = self.receiver_expr(receiver);
        let mode = self.access_mode(node);
        self.member_ref(node, receiver.clone(), member.clone(), false, mode);
        if receiver == ReceiverExpr::SelfValue {
            self.field_op(node, &member);
        }
    }

    fn call_expression(&mut self, node: Node<'_>) {
        let Some(function) = node.child_by_field_name("function") else {
            return;
        };
        match function.kind() {
            "field_expression" => {
                let (Some(receiver), Some(field)) = (
                    function.child_by_field_name("value"),
                    function.child_by_field_name("field"),
                ) else {
                    return;
                };
                let member = self.text(field).to_owned();
                let mode = self.call_access_mode(node, true);
                let receiver_expr = self.receiver_expr(receiver);
                self.member_ref(function, receiver_expr.clone(), member.clone(), true, mode);
                if OVERWRITES.contains(&member.as_str()) {
                    self.mark_write_lend(node, &receiver_expr);
                }
                if !self.passes(&member, node) {
                    self.mark_compute(node);
                }
            }
            "identifier"
            | "scoped_identifier"
            | "generic_function"
            | "scoped_type_identifier_in_expression_position" => {
                let path = self.expr_path(function);
                if path.is_empty() {
                    return;
                }
                let name = path.last().cloned().unwrap_or_default();
                let mode = self.call_access_mode(node, false);
                self.path_ref_with_mode(function, path, mode);
                if self.is_param(node, &name) {
                    if let Some(holder) = self.scope.holder_at(node.start_byte() + self.offset) {
                        self.lends_to_write.insert(holder);
                    }
                } else if !PASSES.contains(&name.as_str()) {
                    self.mark_compute(node);
                }
            }
            _ => self.mark_compute(node),
        }
    }

    fn path_ref(&mut self, node: Node<'_>, path: Vec<String>) {
        self.path_ref_with_mode(node, path, AccessMode::CopyOrRead);
    }

    fn path_ref_with_mode(&mut self, node: Node<'_>, path: Vec<String>, access: AccessMode) {
        if path.is_empty() {
            return;
        }
        let at = node.start_byte() + self.offset;
        if self.scope.is_skipped_at(at) {
            return;
        }
        self.summary.refs.push(RawRef {
            receiver_binding: None,
            line: self.line(node),
            scope: self.scope.module_at(at),
            holder: self.scope.holder_at(at),
            kind: RawRefKind::Path(path),
            access,
            is_test: self.scope.is_test_at(at),
        });
    }

    fn member_ref(
        &mut self,
        node: Node<'_>,
        receiver: ReceiverExpr,
        member: String,
        is_call: bool,
        access: AccessMode,
    ) {
        let at = node.start_byte() + self.offset;
        if self.scope.is_skipped_at(at) {
            return;
        }
        self.summary.refs.push(RawRef {
            receiver_binding: None,
            line: self.line(node),
            scope: self.scope.module_at(at),
            holder: self.scope.holder_at(at),
            kind: RawRefKind::MemberAccess {
                receiver,
                member,
                is_call,
            },
            access,
            is_test: self.scope.is_test_at(at),
        });
    }

    /// Record how a method's body reaches one of its own fields.
    fn field_op(&mut self, node: Node<'_>, member: &str) {
        let Some(holder) = self.scope.holder_at(node.start_byte() + self.offset) else {
            return;
        };
        if !self.takes_self.get(&holder).copied().unwrap_or(false) {
            return;
        }
        let assigned = self.is_assigned(node);
        let mode = self.access_mode(node);
        let op = self
            .ops
            .entry(holder)
            .or_default()
            .entry(member.to_owned())
            .or_insert(AccessorFieldOp {
                field_name: member.to_owned(),
                is_lent_or_written: false,
                is_shared_borrow: false,
                is_write: false,
            });
        op.is_write |= assigned;
        match mode {
            AccessMode::CopyOrRead => {}
            AccessMode::SharedBorrow => op.is_shared_borrow = true,
            AccessMode::MethodCall | AccessMode::Work => op.is_lent_or_written = true,
        }
    }

    fn mark_write_lend(&mut self, node: Node<'_>, receiver: &ReceiverExpr) {
        let Some(holder) = self.scope.holder_at(node.start_byte() + self.offset) else {
            return;
        };
        self.lends_to_write.insert(holder);
        if !self.takes_self.get(&holder).copied().unwrap_or(false) {
            return;
        }
        if let ReceiverExpr::FieldChain { base, fields } = receiver
            && **base == ReceiverExpr::SelfValue
            && let Some(field) = fields.first()
        {
            let op = self
                .ops
                .entry(holder)
                .or_default()
                .entry(field.clone())
                .or_insert(AccessorFieldOp {
                    field_name: field.clone(),
                    is_lent_or_written: false,
                    is_shared_borrow: false,
                    is_write: false,
                });
            op.is_write = true;
            op.is_lent_or_written = true;
        }
    }

    // --------------------------------------------------------------- bodies

    pub(super) fn collect_locals(&mut self, locals: &[Node<'_>]) {
        let mut locals = locals.to_vec();
        locals.sort_by_key(|node| node.start_byte());
        for node in locals {
            let at = node.start_byte() + self.offset;
            if self.scope.is_skipped_at(at) {
                continue;
            }
            let Some(holder) = self.scope.holder_at(at) else {
                continue;
            };
            match node.kind() {
                "let_declaration" => {
                    let Some(pattern) = node.child_by_field_name("pattern") else {
                        continue;
                    };
                    let declared_type = node
                        .child_by_field_name("type")
                        .and_then(|ty| self.type_expr(ty));
                    let value = node.child_by_field_name("value");
                    self.bind_pattern(holder, pattern, declared_type, value);
                }
                "let_condition" => {
                    let Some(pattern) = node.child_by_field_name("pattern") else {
                        continue;
                    };
                    let value = node.child_by_field_name("value");
                    self.bind_pattern(holder, pattern, None, value);
                }
                "for_expression" => {
                    let Some(pattern) = node.child_by_field_name("pattern") else {
                        continue;
                    };
                    let value = node.child_by_field_name("value");
                    self.bind_pattern(holder, pattern, None, value);
                }
                "match_arm" => {
                    let Some(pattern) = node.child_by_field_name("pattern") else {
                        continue;
                    };
                    let match_value = node
                        .parent()
                        .and_then(|block| block.parent())
                        .filter(|expr| expr.kind() == "match_expression")
                        .and_then(|expr| expr.child_by_field_name("value"));
                    self.bind_match_pattern(holder, pattern, match_value);
                }
                "closure_parameters" => {
                    let combinator_receiver = self.closure_combinator_receiver(node);
                    let mut cursor = node.walk();
                    let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                    let single = children.len() == 1;
                    for child in children {
                        if child.kind() == "parameter" {
                            let Some(pattern) = child.child_by_field_name("pattern") else {
                                continue;
                            };
                            let declared_type = child
                                .child_by_field_name("type")
                                .and_then(|ty| self.type_expr(ty));
                            let value = declared_type
                                .is_none()
                                .then_some(combinator_receiver)
                                .flatten()
                                .filter(|_| single);
                            self.bind_pattern(holder, pattern, declared_type, value);
                        } else if single {
                            self.bind_pattern(holder, child, None, combinator_receiver);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// When `params` belongs to a closure passed directly to a standard
    /// collection/Option/Result/Iterator combinator (`v.retain_mut(|x| ..)`),
    /// returns the receiver expression (`v`) so `x` gets its peeled element type.
    fn closure_combinator_receiver<'t>(&self, params: Node<'t>) -> Option<Node<'t>> {
        let closure = params
            .parent()
            .filter(|n| n.kind() == "closure_expression")?;
        let arguments = closure.parent().filter(|n| n.kind() == "arguments")?;
        let call = arguments
            .parent()
            .filter(|n| n.kind() == "call_expression")?;
        let function = call
            .child_by_field_name("function")
            .filter(|n| n.kind() == "field_expression")?;
        let method = self.text(function.child_by_field_name("field")?);
        CLOSURE_COMBINATORS
            .contains(&method)
            .then(|| function.child_by_field_name("value"))
            .flatten()
    }

    fn bind_match_pattern(
        &mut self,
        holder: LocalDeclId,
        pattern: Node<'_>,
        match_value: Option<Node<'_>>,
    ) {
        let mut cursor = pattern.walk();
        let children: Vec<Node<'_>> = pattern.named_children(&mut cursor).collect();
        for child in children {
            if matches!(
                child.kind(),
                "tuple_struct_pattern" | "or_pattern" | "mut_pattern" | "ref_pattern"
            ) {
                self.bind_pattern(holder, child, None, match_value);
            }
        }
    }

    fn bind_pattern(
        &mut self,
        holder: LocalDeclId,
        pattern: Node<'_>,
        declared_type: Option<TypeExpr>,
        value: Option<Node<'_>>,
    ) {
        match pattern.kind() {
            "identifier" | "mut_pattern" | "ref_pattern" | "reference_pattern" => {
                let names = self.pattern_names(pattern);
                self.local_names
                    .entry(holder)
                    .or_default()
                    .extend(names.iter().cloned());
                if names.len() == 1 {
                    let init = value.and_then(|value| self.init_expr(value));
                    if declared_type.is_some() || init.is_some() {
                        self.locals.entry(holder).or_default().push(LocalBinding {
                            name: names[0].clone(),
                            declared_type,
                            init,
                        });
                    }
                }
            }
            "tuple_struct_pattern" => {
                let Some(type_node) = pattern
                    .child_by_field_name("type")
                    .or_else(|| pattern.named_child(0))
                else {
                    return;
                };
                let path = self.expr_path(type_node);
                let mut cursor = pattern.walk();
                let args: Vec<Node<'_>> = pattern
                    .named_children(&mut cursor)
                    .filter(|child| *child != type_node)
                    .collect();
                let is_wrapper = matches!(path.last().map(String::as_str), Some("Some" | "Ok"));
                for (index, arg) in args.into_iter().enumerate() {
                    let names = self.pattern_names(arg);
                    self.local_names
                        .entry(holder)
                        .or_default()
                        .extend(names.iter().cloned());
                    if names.len() != 1
                        || !matches!(
                            arg.kind(),
                            "identifier" | "mut_pattern" | "ref_pattern" | "reference_pattern"
                        )
                    {
                        continue;
                    }
                    let init = if is_wrapper && index == 0 {
                        value.and_then(|value| self.init_expr(value))
                    } else if !path.is_empty() {
                        Some(InitExpr::VariantPayload {
                            path: path.clone(),
                            index,
                        })
                    } else {
                        None
                    };
                    if init.is_some() {
                        self.locals.entry(holder).or_default().push(LocalBinding {
                            name: names[0].clone(),
                            declared_type: None,
                            init,
                        });
                    }
                }
            }
            "tuple_pattern" => {
                let mut cursor = pattern.walk();
                let elems: Vec<Node<'_>> = pattern.named_children(&mut cursor).collect();
                let callee = value
                    .and_then(|v| self.init_expr(v))
                    .and_then(|init| match init {
                        InitExpr::Call(callee) => Some(callee),
                        _ => None,
                    });
                for (index, elem) in elems.into_iter().enumerate() {
                    let names = self.pattern_names(elem);
                    self.local_names
                        .entry(holder)
                        .or_default()
                        .extend(names.iter().cloned());
                    if names.len() == 1
                        && matches!(
                            elem.kind(),
                            "identifier" | "mut_pattern" | "ref_pattern" | "reference_pattern"
                        )
                        && let Some(callee) = &callee
                    {
                        self.locals.entry(holder).or_default().push(LocalBinding {
                            name: names[0].clone(),
                            declared_type: None,
                            init: Some(InitExpr::TupleElement {
                                callee: callee.clone(),
                                index,
                            }),
                        });
                    }
                }
            }
            "or_pattern" => {
                let mut cursor = pattern.walk();
                let branches: Vec<Node<'_>> = pattern.named_children(&mut cursor).collect();
                for branch in branches {
                    self.bind_pattern(holder, branch, None, value);
                }
            }
            _ => {
                let names = self.pattern_names(pattern);
                self.local_names.entry(holder).or_default().extend(names);
            }
        }
    }

    fn pattern_names(&self, pattern: Node<'_>) -> Vec<String> {
        let mut names = Vec::new();
        let mut stack = vec![pattern];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "identifier" | "metavariable" => names.push(self.text(node).to_owned()),
                "mut_pattern" | "ref_pattern" | "captured_pattern" | "reference_pattern" => {
                    let mut cursor = node.walk();
                    let children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                    stack.extend(children);
                }
                _ => {}
            }
        }
        names
    }

    pub(super) fn emit_computes(&mut self, markers: &[Node<'_>]) {
        let mut markers = markers.to_vec();
        markers.sort_by_key(|node| node.start_byte());
        for node in markers {
            if self.scope.is_skipped_at(node.start_byte() + self.offset) {
                continue;
            }
            match node.kind() {
                "binary_expression"
                | "compound_assignment_expr"
                | "if_expression"
                | "match_expression"
                | "while_expression"
                | "for_expression"
                | "loop_expression" => {
                    self.mark_compute(node);
                }
                "unary_expression" => {
                    if matches!(self.text(node).chars().next(), Some('!' | '-')) {
                        self.mark_compute(node);
                    }
                }
                "macro_invocation" => {
                    if self.macro_name(node) != "vec" {
                        self.mark_compute(node);
                    }
                    self.macro_arguments(node);
                }
                _ => {}
            }
        }
    }

    fn macro_name(&self, node: Node<'_>) -> String {
        node.child_by_field_name("macro")
            .map(|name| {
                self.text(name)
                    .rsplit("::")
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
            .unwrap_or_default()
    }

    /// Read a macro's arguments with the same query: a token tree is a list of
    /// expressions once parsed on its own, at its own byte offsets.
    fn macro_arguments(&mut self, node: Node<'_>) {
        let source = self.source;
        let mut cursor = node.walk();
        let Some(arguments) = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "token_tree")
        else {
            return;
        };
        let range = arguments.byte_range();
        let Some(text) = source.get(range.clone()) else {
            return;
        };
        let Some(tree) = parse_rust(text) else {
            return;
        };
        let saved = (self.offset, self.line_offset);
        self.offset = range.start;
        self.line_offset = arguments.start_position().row as u32;
        let nodes = Nodes::collect(tree.root_node(), text.as_bytes());
        self.emit_refs(&nodes.refs);
        self.emit_computes(&nodes.computes);
        self.offset = saved.0;
        self.line_offset = saved.1;
    }

    fn mark_compute(&mut self, node: Node<'_>) {
        if let Some(holder) = self.scope.holder_at(node.start_byte() + self.offset) {
            self.computes.insert(holder);
        }
    }

    fn is_param(&self, node: Node<'_>, name: &str) -> bool {
        self.scope
            .holder_at(node.start_byte() + self.offset)
            .and_then(|holder| self.params.get(&holder))
            .is_some_and(|params| params.contains(name))
    }

    /// Whether a method call only passes its values on.
    fn passes(&self, name: &str, node: Node<'_>) -> bool {
        PASSES.contains(&name) || self.is_param(node, name)
    }

    pub(super) fn emit_bodies(&mut self, functions: &[(LocalDeclId, Node<'_>)]) {
        for &(id, node) in functions {
            // A trait's required method declares a signature and has no body.
            if node.child_by_field_name("body").is_none() {
                continue;
            }
            let takes_self = self.takes_self.get(&id).copied().unwrap_or(false);
            let takes_self_by_value = self.self_by_value.get(&id).copied().unwrap_or(false);
            let computes = self.computes.contains(&id);
            let ret_points = return_points(node, self.source, self.offset);
            let ret_write_lend = return_lends_to_write(node, self.source, self.offset);
            let lends_to_write = self.lends_to_write.contains(&id) || ret_write_lend;
            let ops: Vec<AccessorFieldOp> = self
                .ops
                .get(&id)
                .map(|ops| ops.values().cloned().collect())
                .unwrap_or_default();
            let any_write = ops.iter().any(|op| op.is_write);
            let returns_copies = self.summary.decls[id.0 as usize].self_is_shared_ref
                && !ret_points
                && !any_write
                && !lends_to_write;
            let accessor =
                (takes_self && !computes && !ops.is_empty()).then_some(AccessorCandidate {
                    ops,
                    takes_self_by_value,
                    returns_copies,
                    lends_to_write,
                });
            let forwarding = node
                .child_by_field_name("body")
                .and_then(|body| self.forwarding(body, id, takes_self));
            let locals = self.locals.remove(&id).unwrap_or_default();
            self.summary.decls[id.0 as usize].body_summary = Some(FunctionBodySummary {
                locals,
                computes,
                forwarding_candidate: forwarding,
                accessor_candidate: accessor,
            });
        }
    }

    /// A body that is one call passing only its own parameters on.
    fn forwarding(
        &self,
        block: Node<'_>,
        id: LocalDeclId,
        takes_self: bool,
    ) -> Option<ForwardingCandidate> {
        let mut cursor = block.walk();
        let statements: Vec<Node<'_>> = block
            .named_children(&mut cursor)
            .filter(|node| {
                !matches!(
                    node.kind(),
                    "line_comment" | "block_comment" | "attribute_item"
                )
            })
            .collect();
        let expression = match statements.as_slice() {
            [only] if only.kind() == "expression_statement" => only.named_child(0)?,
            [only] if is_expression(*only) => *only,
            _ => return None,
        };
        // `return f(x);` and `f(x).await` forward as `f(x)` does.
        let mut expression = expression;
        while matches!(expression.kind(), "return_expression" | "await_expression") {
            expression = expression.named_child(0)?;
        }
        if expression.kind() != "call_expression" {
            return None;
        }
        let callee = expression.child_by_field_name("function")?;
        let arguments = expression.child_by_field_name("arguments")?;
        let params = self.params.get(&id);
        let mut cursor = arguments.walk();
        let arguments: Vec<Node<'_>> = arguments.named_children(&mut cursor).collect();
        for argument in arguments {
            let argument = unwrap_argument(argument);
            match argument.kind() {
                "identifier"
                    if params.is_some_and(|params| params.contains(self.text(argument))) => {}
                "self" if takes_self => {}
                _ => return None,
            }
        }
        if callee.kind() == "field_expression" {
            let method = callee.child_by_field_name("field")?;
            let receiver = callee.child_by_field_name("value")?;
            let (receiver, self_fields) = self.forwarding_receiver(receiver, params)?;
            return Some(ForwardingCandidate {
                callee: CalleeExpr::Method {
                    receiver,
                    method: self.text(method).to_owned(),
                },
                self_fields,
            });
        }
        let path = self.expr_path(callee);
        (!path.is_empty()).then(|| ForwardingCandidate {
            callee: CalleeExpr::Path(path),
            self_fields: Vec::new(),
        })
    }

    fn forwarding_receiver(
        &self,
        node: Node<'_>,
        params: Option<&HashSet<String>>,
    ) -> Option<(ReceiverExpr, Vec<String>)> {
        let node = unwrap_argument(node);
        match node.kind() {
            "self" => Some((ReceiverExpr::SelfValue, Vec::new())),
            "identifier" => {
                let name = self.text(node);
                let passed = params.is_some_and(|params| params.contains(name));
                passed.then(|| (ReceiverExpr::Local(name.to_owned()), Vec::new()))
            }
            "field_expression" => {
                let mut fields = Vec::new();
                let mut current = node;
                loop {
                    let field = current.child_by_field_name("field")?;
                    fields.push(self.text(field).to_owned());
                    let value = current.child_by_field_name("value")?;
                    match value.kind() {
                        "self" => {
                            fields.reverse();
                            return Some((
                                ReceiverExpr::FieldChain {
                                    base: Box::new(ReceiverExpr::SelfValue),
                                    fields: fields.clone(),
                                },
                                fields,
                            ));
                        }
                        "field_expression" => current = value,
                        _ => return None,
                    }
                }
            }
            _ => None,
        }
    }
}
