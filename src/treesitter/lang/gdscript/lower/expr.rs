//! GDScript code, lowered to the kinds in `docs/ir.md`. An identifier is a
//! local, a member of the class written without `self.`, or a name: a type,
//! a global, or a built-in function.

use tree_sitter::Node;

use crate::ir::{self, Kind};
use crate::treesitter::lowered::ask;

use super::{Lowerer, children};

/// The functions of `@GlobalScope` and `@GDScript` code calls by name alone.
const BUILT_IN: &[&str] = &[
    "abs",
    "absf",
    "absi",
    "angle_difference",
    "assert",
    "atan2",
    "bezier_interpolate",
    "ceil",
    "ceilf",
    "ceili",
    "char",
    "clamp",
    "clampf",
    "clampi",
    "convert",
    "cos",
    "cubic_interpolate",
    "db_to_linear",
    "deg_to_rad",
    "dict_to_inst",
    "ease",
    "error_string",
    "exp",
    "floor",
    "floorf",
    "floori",
    "fmod",
    "fposmod",
    "get_stack",
    "hash",
    "inst_to_dict",
    "instance_from_id",
    "inverse_lerp",
    "is_equal_approx",
    "is_finite",
    "is_inf",
    "is_instance_id_valid",
    "is_instance_of",
    "is_instance_valid",
    "is_nan",
    "is_same",
    "is_zero_approx",
    "len",
    "lerp",
    "lerp_angle",
    "lerpf",
    "linear_to_db",
    "load",
    "log",
    "max",
    "maxf",
    "maxi",
    "min",
    "minf",
    "mini",
    "move_toward",
    "nearest_po2",
    "ord",
    "posmod",
    "pow",
    "preload",
    "print",
    "print_debug",
    "print_rich",
    "print_stack",
    "printerr",
    "prints",
    "printt",
    "push_error",
    "push_warning",
    "rad_to_deg",
    "rand_from_seed",
    "randf",
    "randf_range",
    "randfn",
    "randi",
    "randi_range",
    "randomize",
    "range",
    "remap",
    "rotate_toward",
    "round",
    "roundf",
    "roundi",
    "seed",
    "sign",
    "signf",
    "signi",
    "sin",
    "smoothstep",
    "snapped",
    "snappedf",
    "snappedi",
    "sqrt",
    "str",
    "str_to_var",
    "tan",
    "tanh",
    "type_convert",
    "type_string",
    "typeof",
    "var_to_bytes",
    "var_to_str",
    "weakref",
    "wrap",
    "wrapf",
    "wrapi",
];

/// Where an identifier is written.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    /// A value code reads, or calls.
    Value,
    /// What a member is read from.
    Operand,
    /// A place being written.
    Target,
}

fn node_at(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    ir::Node::named(kind, line, name).with(children)
}

/// The member `name` of `value`, asking for its symbol.
fn member(name: &str, line: u32, value: ir::Node) -> ir::Node {
    let mut field = node_at(Kind::Field, line, name, vec![value]);
    field.symbol = ask();
    field
}

impl Lowerer<'_> {
    /// A body of statements.
    pub(super) fn block(&mut self, block: Node<'_>) -> ir::Node {
        let mut parts = Vec::new();
        for statement in children(block) {
            self.statement(statement, &mut parts);
        }
        ir::Node::new(Kind::Block, self.line(block)).with(parts)
    }

    /// A statement, added to `out`.
    fn statement(&mut self, node: Node<'_>, out: &mut Vec<ir::Node>) {
        let line = self.line(node);
        let lowered = match node.kind() {
            "expression_statement" => {
                for part in children(node) {
                    out.push(self.expr(part));
                }
                return;
            }
            "pass_statement"
            | "breakpoint_statement"
            | "annotation"
            | "region_start"
            | "region_end" => return,
            "variable_statement" | "const_statement" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |name| self.text(name));
                let mut lowered = node_at(
                    Kind::Let,
                    line,
                    name,
                    node.child_by_field_name("value")
                        .map(|value| self.expr(value))
                        .into_iter()
                        .collect(),
                );
                lowered.ty = node
                    .child_by_field_name("type")
                    .filter(|ty| ty.kind() == "type")
                    .map(|ty| self.annotation(ty));
                lowered
            }
            "return_statement" => ir::Node::new(Kind::Return, line).with(
                children(node)
                    .into_iter()
                    .take(1)
                    .map(|value| self.expr(value))
                    .collect(),
            ),
            "if_statement" | "elif_clause" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("condition").map(|c| self.expr(c)));
                parts.extend(node.child_by_field_name("body").map(|b| self.block(b)));
                let mut cursor = node.walk();
                let alternatives: Vec<Node<'_>> = node
                    .children_by_field_name("alternative", &mut cursor)
                    .collect();
                for alternative in alternatives {
                    self.statement(alternative, &mut parts);
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "else_clause" => match node.child_by_field_name("body") {
                Some(body) => self.block(body),
                None => return,
            },
            "for_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("right").map(|r| self.expr(r)));
                if let Some(left) = node.child_by_field_name("left") {
                    let mut binding = ir::Node::named(Kind::Let, self.line(left), self.text(left));
                    binding.ty = node
                        .child_by_field_name("type")
                        .map(|ty| self.annotation(ty));
                    parts.push(binding);
                }
                parts.extend(node.child_by_field_name("body").map(|b| self.block(b)));
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "while_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("condition").map(|c| self.expr(c)));
                parts.extend(node.child_by_field_name("body").map(|b| self.block(b)));
                ir::Node::new(Kind::Loop, line).with(parts)
            }
            "match_statement" => {
                let mut parts = Vec::new();
                parts.extend(node.child_by_field_name("value").map(|v| self.expr(v)));
                if let Some(body) = node.child_by_field_name("body") {
                    for section in children(body) {
                        if section.kind() == "pattern_section" {
                            parts.push(self.arm(section));
                        }
                    }
                }
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "break_statement" | "continue_statement" => {
                ir::Node::named(Kind::Other, line, node.kind())
            }
            _ => self.expr(node),
        };
        out.push(lowered);
    }

    /// An arm of a `match`: its patterns, its guard and its body.
    fn arm(&mut self, section: Node<'_>) -> ir::Node {
        let mut parts = Vec::new();
        for part in children(section) {
            match part.kind() {
                "body" => parts.push(self.block(part)),
                "pattern_binding" => {
                    for name in children(part) {
                        parts.push(ir::Node::named(Kind::Let, self.line(name), self.text(name)));
                    }
                }
                "pattern_guard" => {
                    parts.extend(children(part).into_iter().map(|guard| self.expr(guard)));
                }
                _ => parts.push(self.expr(part)),
            }
        }
        node_at(Kind::Other, self.line(section), "arm", parts)
    }

    /// An identifier, as `role` reads it.
    fn identifier(&mut self, node: Node<'_>, role: Role) -> ir::Node {
        let line = self.line(node);
        let name = self.text(node);
        if self.locals.contains(name) || name == "self" {
            return ir::Node::named(Kind::Local, line, name);
        }
        let Some(class) = &self.class else {
            return ir::Node::named(Kind::Name, line, name);
        };
        let global = self.imports.contains_key(name);
        let own = class.members.contains(name);
        // A name no local, member, global or built-in gives is a member the
        // class has from the script it extends.
        let inherited = class.inherits
            && !global
            && name.starts_with(|c: char| c.is_lowercase() || c == '_')
            && !BUILT_IN.contains(&name)
            && name != "super";
        if own || inherited {
            return member(name, line, ir::Node::named(Kind::Local, line, "self"));
        }
        let mut lowered = ir::Node::named(Kind::Name, line, name);
        if role != Role::Target && name != "super" {
            lowered.symbol = ask();
            if role == Role::Operand && global {
                lowered.qualifier = Some(ir::Qualifier::Import);
            }
        }
        lowered
    }

    /// The parts of `node` that are code, each lowered.
    fn all(&mut self, node: Node<'_>) -> Vec<ir::Node> {
        children(node)
            .into_iter()
            .map(|child| self.expr(child))
            .collect()
    }

    fn arguments(&mut self, node: Option<Node<'_>>) -> Vec<ir::Node> {
        node.map(|arguments| self.all(arguments))
            .unwrap_or_default()
    }

    /// `a.b.c(x)[i]`: a chain of members read, called and indexed. `T.new(x)`
    /// is a call of an `other` named `new` holding `T`.
    fn attribute(&mut self, node: Node<'_>) -> ir::Node {
        let parts = children(node);
        let Some((base, rest)) = parts.split_first() else {
            return ir::Node::new(Kind::Other, self.line(node));
        };
        let mut value = if base.kind() == "identifier" {
            self.identifier(*base, Role::Operand)
        } else {
            self.expr(*base)
        };
        for part in rest {
            let line = self.line(*part);
            value = match part.kind() {
                "identifier" => member(self.text(*part), line, value),
                "attribute_call" | "attribute_subscript" => {
                    let name = children(*part)
                        .into_iter()
                        .find(|child| child.kind() == "identifier")
                        .map_or("", |name| self.text(name));
                    let arguments = self.arguments(part.child_by_field_name("arguments"));
                    if part.kind() == "attribute_subscript" {
                        let mut index = vec![member(name, line, value)];
                        index.extend(arguments);
                        ir::Node::new(Kind::Index, line).with(index)
                    } else if name == "new" && matches!(value.kind, Kind::Name | Kind::Field) {
                        let mut call = vec![node_at(Kind::Other, line, "new", vec![value])];
                        call.extend(arguments);
                        ir::Node::new(Kind::Call, line).with(call)
                    } else {
                        let mut call = vec![member(name, line, value)];
                        call.extend(arguments);
                        ir::Node::new(Kind::Call, line).with(call)
                    }
                }
                kind => {
                    let lowered = self.expr(*part);
                    node_at(Kind::Other, line, kind, vec![value, lowered])
                }
            };
        }
        value
    }

    /// A place an assignment writes.
    fn target(&mut self, node: Node<'_>) -> ir::Node {
        match node.kind() {
            "identifier" => self.identifier(node, Role::Target),
            _ => self.expr(node),
        }
    }

    pub(super) fn expr(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        match node.kind() {
            "identifier" => self.identifier(node, Role::Value),
            "attribute" => self.attribute(node),
            "call" => {
                let parts = children(node);
                let callee = match parts.first() {
                    Some(callee) if callee.kind() == "identifier" => {
                        self.identifier(*callee, Role::Value)
                    }
                    Some(callee) => self.expr(*callee),
                    None => ir::Node::new(Kind::Other, line),
                };
                let mut call = vec![callee];
                call.extend(self.arguments(node.child_by_field_name("arguments")));
                ir::Node::new(Kind::Call, line).with(call)
            }
            "base_call" => {
                let arguments = self.arguments(node.child_by_field_name("arguments"));
                node_at(Kind::Other, line, "super", arguments)
            }
            "assignment" | "augmented_assignment" => {
                let target = node
                    .child_by_field_name("left")
                    .map(|left| self.target(left));
                let mut value = node
                    .child_by_field_name("right")
                    .map(|right| self.expr(right));
                if node.kind() == "augmented_assignment" {
                    let operator = node
                        .child_by_field_name("op")
                        .map_or("", |operator| self.text(operator));
                    value = Some(node_at(
                        Kind::Op,
                        line,
                        operator,
                        value.into_iter().collect(),
                    ));
                }
                ir::Node::new(Kind::Assign, line).with(target.into_iter().chain(value).collect())
            }
            "integer" | "float" | "string" | "string_name" | "node_path" | "true" | "false"
            | "null" => ir::Node::named(Kind::Lit, line, self.text(node)),
            "binary_operator" => {
                let operator = node
                    .child_by_field_name("op")
                    .map_or("", |operator| self.text(operator));
                let left = node.child_by_field_name("left").map(|left| self.expr(left));
                let right = node.child_by_field_name("right");
                if operator == "as" {
                    let mut view = node_at(Kind::View, line, "as", left.into_iter().collect());
                    view.ty = right.map(|right| self.annotation(right));
                    return view;
                }
                let right = right.map(|right| self.expr(right));
                node_at(
                    Kind::Op,
                    line,
                    operator,
                    left.into_iter().chain(right).collect(),
                )
            }
            "unary_operator" => {
                let operator = node
                    .child(0)
                    .filter(|first| !first.is_named())
                    .map_or("", |first| self.text(first));
                let operand = self.all(node);
                node_at(Kind::Op, line, operator, operand)
            }
            "conditional_expression" => {
                let parts = ["condition", "left", "right"]
                    .into_iter()
                    .filter_map(|field| node.child_by_field_name(field))
                    .map(|part| self.expr(part))
                    .collect();
                ir::Node::new(Kind::Branch, line).with(parts)
            }
            "parenthesized_expression" => {
                let parts = self.all(node);
                ir::Node::ungroup(line, parts)
            }
            "subscript" => {
                let parts = children(node);
                let mut index: Vec<ir::Node> = parts
                    .first()
                    .map(|value| self.expr(*value))
                    .into_iter()
                    .collect();
                index.extend(self.arguments(node.child_by_field_name("arguments")));
                ir::Node::new(Kind::Index, line).with(index)
            }
            "pair" => {
                let key = node.child_by_field_name("left").map(|key| {
                    if key.kind() == "identifier" {
                        ir::Node::named(Kind::Lit, self.line(key), self.text(key))
                    } else {
                        self.expr(key)
                    }
                });
                let value = node
                    .child_by_field_name("value")
                    .map(|value| self.expr(value));
                node_at(
                    Kind::Other,
                    line,
                    "pair",
                    key.into_iter().chain(value).collect(),
                )
            }
            "await_expression" => {
                let parts = self.all(node);
                node_at(Kind::Await, line, "await", parts)
            }
            "lambda" => self.lambda(node),
            "get_node" => ir::Node::named(Kind::Other, line, "$"),
            kind => {
                let parts = self.all(node);
                node_at(Kind::Other, line, kind, parts)
            }
        }
    }

    /// A lambda: a `let` for each parameter, then its body.
    fn lambda(&mut self, node: Node<'_>) -> ir::Node {
        let line = self.line(node);
        let mut parts = Vec::new();
        if let Some(parameters) = node.child_by_field_name("parameters") {
            for parameter in children(parameters) {
                let name = if parameter.kind() == "identifier" {
                    Some(parameter)
                } else {
                    children(parameter)
                        .into_iter()
                        .find(|child| child.kind() == "identifier")
                };
                if let Some(name) = name {
                    let mut binding = ir::Node::named(Kind::Let, self.line(name), self.text(name));
                    binding.ty = parameter
                        .child_by_field_name("type")
                        .filter(|ty| ty.kind() == "type")
                        .map(|ty| self.annotation(ty));
                    parts.push(binding);
                }
            }
        }
        parts.extend(
            node.child_by_field_name("body")
                .map(|body| self.block(body)),
        );
        let mut closure = ir::Node::new(Kind::Closure, line).with(parts);
        closure.ty = node
            .child_by_field_name("return_type")
            .map(|ty| self.annotation(ty));
        closure
    }
}
