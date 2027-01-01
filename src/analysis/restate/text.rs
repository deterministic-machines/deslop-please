//! An expression as its language writes it, on one line.

use std::collections::HashMap;

use super::read::is_guard;
use super::words;
use crate::ir::{Form, Kind, Node, Type};

/// What `nodes` say one after another, with the locals their code names.
pub fn as_written(nodes: &[&Node]) -> String {
    Text::default().run(nodes)
}

/// The same with a letter for each local, in the order they come.
pub fn lettered(nodes: &[&Node]) -> String {
    let mut text = Text {
        letters: Some(HashMap::new()),
    };
    text.run(nodes)
}

#[derive(Default)]
struct Text<'w> {
    /// What stands for each local, when that is not its own name.
    letters: Option<HashMap<&'w str, String>>,
}

impl<'w> Text<'w> {
    fn run(&mut self, nodes: &[&'w Node]) -> String {
        let parts: Vec<String> = nodes.iter().map(|node| self.of(node)).collect();
        let text = parts.join("; ");
        // A text can hold the ends of lines.
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn local(&mut self, name: &'w str) -> String {
        let Some(letters) = self.letters.as_mut().filter(|_| name != "self") else {
            return name.to_owned();
        };
        let next = letters.len();
        letters
            .entry(name)
            .or_insert_with(|| {
                let letter = char::from(b'a' + (next % 26) as u8);
                match next / 26 {
                    0 => letter.to_string(),
                    round => format!("{letter}{round}"),
                }
            })
            .clone()
    }

    fn all(&mut self, nodes: &'w [Node]) -> Vec<String> {
        nodes.iter().map(|node| self.of(node)).collect()
    }

    fn list(&mut self, nodes: &'w [Node]) -> String {
        self.all(nodes).join(", ")
    }

    /// `node` where an operator around it would take it apart.
    fn operand(&mut self, node: &'w Node) -> String {
        let text = self.of(node);
        let parts = node.kind == Kind::Op && node.children.len() > 1 && !is_macro(node);
        let cast = node.kind == Kind::Other && matches!(node.name(), "as" | "&&" | ".." | "..=");
        if parts || cast || matches!(node.kind, Kind::Closure | Kind::Branch) {
            format!("({text})")
        } else {
            text
        }
    }

    fn of(&mut self, node: &'w Node) -> String {
        let name = node.name();
        match (node.kind, &node.children[..]) {
            (Kind::Local, _) => self.local(name),
            (Kind::Field, [of]) => format!("{}.{name}", self.operand(of)),
            (Kind::Index, [of, at @ ..]) => format!("{}[{}]", self.operand(of), self.list(at)),
            (Kind::Call, [callee, arguments @ ..]) => {
                let types = node.ty.as_ref().map(ty).unwrap_or_default();
                format!("{}{types}({})", self.operand(callee), self.list(arguments))
            }
            (Kind::New, fields) => {
                let named = |field: &&Node| field.kind == Kind::Name && field.name() == name;
                let fields = &fields[usize::from(fields.first().is_some_and(|it| named(&it)))..];
                let fields = fields.iter().map(|field| match &field.children[..] {
                    [rest] if field.name() == ".." => format!("..{}", self.of(rest)),
                    _ => self.of(field),
                });
                let fields: Vec<String> = fields.collect();
                braced(name, &fields.join(", "))
            }
            (Kind::Init, [value]) => format!("{name}: {}", self.of(value)),
            (Kind::Assign, [place, value]) => match (value.kind, &value.children[..]) {
                (Kind::Op, [by]) if value.name().ends_with('=') => {
                    format!("{} {} {}", self.of(place), value.name(), self.of(by))
                }
                _ => format!("{} = {}", self.of(place), self.of(value)),
            },
            (Kind::Ref, [of]) => {
                let space = if name == "&mut" { " " } else { "" };
                format!("{name}{space}{}", self.operand(of))
            }
            (Kind::Address | Kind::Deref | Kind::Spread, [of]) => {
                format!("{name}{}", self.operand(of))
            }
            (Kind::Propagate, [of]) => format!("{}{name}", self.operand(of)),
            (Kind::Await, [of]) => format!("{}.await", self.operand(of)),
            (Kind::View, [of, ..]) => match &node.ty {
                Some(held) => format!("({} {name} {})", self.operand(of), ty(held)),
                None => self.of(of),
            },
            (Kind::Let, value) => {
                let mutable = if node.mutable { "mut " } else { "" };
                let held = node.ty.as_ref().map(|held| format!(": {}", ty(held)));
                let held = held.unwrap_or_default();
                let local = format!("{mutable}{}{held}", self.local(name));
                match value {
                    [value] => format!("let {local} = {}", self.of(value)),
                    _ => local,
                }
            }
            (Kind::Bind, [pattern]) => self.pattern(pattern),
            (Kind::Bind, [value, pattern]) => {
                let pattern = self.pattern(pattern);
                format!("let {pattern} = {}", self.of(value))
            }
            (Kind::Return, []) => "return".to_owned(),
            (Kind::Return, values) => format!("return {}", self.list(values)),
            (Kind::Block, [block]) if block.kind == Kind::Block => self.of(block),
            (Kind::Block, parts) => braced("", &self.all(parts).join("; ")),
            (Kind::Branch, [tested, arms @ ..]) => self.branch(node, tested, arms),
            (Kind::Loop, [body]) => format!("loop {}", self.of(body)),
            (Kind::Loop, [over, names @ .., body]) => {
                let over = self.operand(over);
                let names: Vec<String> = names.iter().map(|name| self.pattern(name)).collect();
                let body = self.of(body);
                match &names[..] {
                    [] => format!("while {over} {body}"),
                    _ => format!("for {} in {over} {body}", names.join(", ")),
                }
            }
            (Kind::Closure, [parameters @ .., body]) => {
                let parameters: Vec<String> =
                    parameters.iter().map(|it| self.pattern(it)).collect();
                format!("|{}| {}", parameters.join(", "), self.of(body))
            }
            (Kind::Op, [given]) if is_macro(node) && given.name() == "tuple" => {
                format!("{name}({})", self.list(&given.children))
            }
            (Kind::Op, parts) if is_macro(node) => format!("{name}({})", self.list(parts)),
            (Kind::Op, [of]) => match &node.ty {
                Some(held) => format!("{} {name} {}", self.operand(of), ty(held)),
                None => format!("{name}{}", self.operand(of)),
            },
            (Kind::Op, [left, right]) => {
                let binds = |side: &Node| words::binds(side.name()).unwrap_or(0);
                let around = words::binds(name).unwrap_or(u8::MAX);
                let is_plain = |side: &Node, least: u8| {
                    side.kind == Kind::Op && side.children.len() == 2 && binds(side) >= least
                };
                let same = left.kind == Kind::Op && left.name() == name;
                let left = match same || is_plain(left, around) {
                    true => self.of(left),
                    false => self.operand(left),
                };
                let right = match is_plain(right, around.saturating_add(1)) {
                    true => self.of(right),
                    false => self.operand(right),
                };
                format!("{left} {name} {right}")
            }
            (Kind::Name, _) => name.to_owned(),
            (Kind::Lit, holes) => {
                let mut text = name.to_owned();
                for hole in holes {
                    let value = format!("{{{}}}", self.of(hole));
                    text = text.replacen("{}", &value, 1);
                }
                text
            }
            (Kind::Other, parts) => match &node.ty {
                Some(held) if parts.is_empty() && name != "is" => format!("{}{name}", ty(held)),
                Some(held) if parts.is_empty() => ty(held),
                Some(held) => format!("{}({})", ty(held), self.list(parts)),
                None => self.other(name, parts),
            },
            (_, []) => name.to_owned(),
            (_, parts) => format!("{name}({})", self.list(parts)),
        }
    }

    fn branch(&mut self, node: &'w Node, tested: &'w Node, arms: &'w [Node]) -> String {
        if let (true, [arm]) = (words::tests_pattern(node.name()), arms)
            && let Some((pattern, _)) = arm.as_arm()
        {
            let tested = self.of(tested);
            return format!("{}({tested}, {})", node.name(), self.taken(pattern));
        }
        if arms.iter().any(|arm| arm.as_arm().is_some()) {
            let tested = self.of(tested);
            let arms: Vec<String> = arms
                .iter()
                .map(|arm| match arm.as_arm() {
                    Some((pattern, body)) => {
                        format!("{} => {}", self.taken(pattern), self.of(body))
                    }
                    None => self.of(arm),
                })
                .collect();
            return format!("match {tested} {{ {} }}", arms.join(", "));
        }
        let tested = self.of(tested);
        match (node.name(), &*self.all(arms)) {
            ("let", [otherwise]) => format!("{tested} else {otherwise}"),
            (_, [then, otherwise]) if arms[0].kind != Kind::Block => {
                format!("{tested} ? {then} : {otherwise}")
            }
            (_, [then, otherwise]) => format!("if {tested} {then} else {otherwise}"),
            (_, arms) => format!("if {tested} {}", arms.join(" ")),
        }
    }

    /// What is bound together: one pattern, or several names.
    fn pattern(&mut self, node: &'w Node) -> String {
        match (node.kind, &node.children[..]) {
            (Kind::Group, [pattern]) => self.of(pattern),
            (Kind::Group, names) => format!("({})", self.list(names)),
            _ => self.of(node),
        }
    }

    /// What an arm takes: `Some(id) if id > 0`.
    fn taken(&mut self, parts: &'w [Node]) -> String {
        let (tests, patterns): (Vec<&Node>, Vec<&Node>) =
            parts.iter().partition(|part| is_guard(part));
        let patterns: Vec<String> = patterns.into_iter().map(|part| self.of(part)).collect();
        let mut taken = match &patterns[..] {
            [] => "_".to_owned(),
            _ => patterns.join(", "),
        };
        for test in tests {
            taken = format!("{taken} if {}", self.of(test));
        }
        taken
    }

    /// `Name { field, other: pattern, .. }`: a pattern follows the borrow of
    /// each field it takes.
    fn fields(&mut self, parts: &'w [Node]) -> String {
        let (name, parts) = match parts {
            [name, parts @ ..] if name.kind == Kind::Name => (name.name(), parts),
            [taken, ..] => {
                let field = taken.children.first();
                let owner = field.and_then(|field| field.children.first());
                let ty = owner.filter(|owner| owner.kind == Kind::Name);
                (ty.map_or("", Node::name), parts)
            }
            [] => ("", parts),
        };
        let mut held = Vec::new();
        let mut field = None;
        for part in parts {
            if let (Kind::Ref, [of]) = (part.kind, &part.children[..]) {
                field = Some(of.name());
                continue;
            }
            let pattern = self.of(part);
            held.push(match field.take() {
                Some(field) if field != pattern => format!("{field}: {pattern}"),
                _ => pattern,
            });
        }
        braced(name, &held.join(", "))
    }

    fn other(&mut self, name: &str, parts: &'w [Node]) -> String {
        match (name, parts) {
            ("as", [value, ty]) => format!("{} as {}", self.operand(value), self.of(ty)),
            (".." | "..=", []) => name.to_owned(),
            ("..", [from]) => format!("{}..", self.operand(from)),
            (".." | "..=", [from, to]) if from.name() == "_" => {
                format!("{name}{}", self.operand(to))
            }
            ("typeof" | "void" | "new", [of]) => format!("{name} {}", self.operand(of)),
            (":", [key, value]) => {
                let key = self.of(key);
                let value = match (value.kind, &value.children[..]) {
                    (Kind::Let, [default]) => {
                        format!("{} = {}", self.local(value.name()), self.of(default))
                    }
                    _ => self.of(value),
                };
                match value.strip_prefix(&key) {
                    Some(rest) if rest.is_empty() || rest.starts_with(" = ") => value,
                    _ => format!("{key}: {value}"),
                }
            }
            ("object", parts) => braced("", &self.list(parts)),
            ("jsx_element", [tag, held @ ..]) => {
                format!("{}{}</>", self.of(tag), self.all(held).concat())
            }
            ("jsx_opening_element" | "jsx_self_closing_element", parts) => {
                let close = if name == "jsx_opening_element" {
                    ">"
                } else {
                    " />"
                };
                format!("<{}{close}", self.all(parts).join(" "))
            }
            ("jsx_attribute", [name, value]) => format!("{}={}", self.of(name), self.of(value)),
            ("jsx_expression", [value]) => format!("{{{}}}", self.of(value)),
            (".." | "..=", [from, to]) => {
                format!("{}{name}{}", self.operand(from), self.operand(to))
            }
            ("&&", parts) => self.all(parts).join(" && "),
            ("tuple", [one]) => format!("({},)", self.of(one)),
            ("tuple", parts) => format!("({})", self.list(parts)),
            ("_", _) => "_".to_owned(),
            ("...", [of]) => format!("...{}", self.of(of)),
            ("=", [pattern, default]) => format!("{} = {}", self.of(pattern), self.of(default)),
            ("|", parts) => self.all(parts).join(" | "),
            ("@", [name, pattern]) => format!("{} @ {}", self.of(name), self.of(pattern)),
            ("()", [of, parts @ ..]) => format!("{}({})", self.of(of), self.list(parts)),
            ("{}", parts) => self.fields(parts),
            ("array", parts) => format!("[{}]", self.list(parts)),
            ("::<>", [of, types @ ..]) => format!("{}::<{}>", self.of(of), self.list(types)),
            ("break_expression" | "continue_expression", parts) => {
                let word = name.trim_end_matches("_expression");
                let parts = self.all(parts);
                [&[word.to_owned()], &parts[..]].concat().join(" ")
            }
            ("[;]", [value, count]) => format!("[{}; {}]", self.of(value), self.of(count)),
            (_, [one]) => self.of(one),
            (_, parts) => self.list(parts),
        }
    }
}

/// A type: `Map<String, &[u8]>`.
fn ty(of: &Type) -> String {
    let args: Vec<String> = of.held().map(ty).collect();
    let args = args.join(", ");
    match (of.form, &of.name[..]) {
        (_, "<>") => format!("<{args}>"),
        (_, "&mut") => format!("&mut {args}"),
        (Some(Form::Reference | Form::Pointer), name) => format!("{name}{args}"),
        (Some(Form::Slice | Form::Array), "[]") => format!("[{args}]"),
        (_, "()") => format!("({args})"),
        (_, name) if args.is_empty() => name.to_owned(),
        (_, name) => format!("{name}<{args}>"),
    }
}

/// `name { held }`
fn braced(name: &str, held: &str) -> String {
    let space = if name.is_empty() { "" } else { " " };
    match held {
        "" => format!("{name}{space}{{}}"),
        _ => format!("{name}{space}{{ {held} }}"),
    }
}

fn is_macro(node: &Node) -> bool {
    node.name().len() > 1 && node.name().ends_with('!')
}
