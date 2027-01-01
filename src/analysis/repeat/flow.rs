//! What a Rust body runs, in the order it is written, and on which places.
//! Rust says what may change: a name without `mut` keeps its value, and a
//! write needs a `mut` name or a `&mut`. So two runs had the same input when
//! both name one place and nothing between them writes it.

use std::collections::HashMap;
use std::ops::Range;

use super::names;
use crate::analysis::items::Index;
use crate::analysis::{ItemId, Route, lang};
use crate::ir::{Def, DefKind, Form, Kind, Node, Passing, Type};

/// A name, and the fields from it: `self.queue.head`.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Place<'w> {
    root: Root<'w>,
    fields: Vec<&'w str>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Root<'w> {
    /// A name of the body, by where [`Flow::bindings`] has it.
    Bound(usize),
    Constant(&'w str),
}

impl Place<'_> {
    /// Whether a write to one can change the other: one holds the other.
    fn meets(&self, other: &Self) -> bool {
        self.root == other.root && self.fields.iter().zip(&other.fields).all(|(a, b)| a == b)
    }

    pub fn is_constant(&self) -> bool {
        matches!(self.root, Root::Constant(_))
    }
}

/// What a body has done: the same task twice has the same result.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Task<'w> {
    pub work: ItemId,
    pub inputs: Vec<Place<'w>>,
    /// The types written in the calls, by name, each with how many it holds.
    types: Vec<(&'w str, usize)>,
}

/// A way a body comes to have a task done: it runs the function that does it,
/// or one that does.
pub(super) struct Way<'w> {
    pub task: Task<'w>,
    pub route: Route,
    /// Where the flow has the run.
    run: usize,
    /// The run always does it.
    always: bool,
    /// Whoever asked for the result changes it or keeps it, so needs one of
    /// its own.
    kept: bool,
}

/// A call of a function of the workspace.
struct Run<'w> {
    target: ItemId,
    line: u32,
    types: Vec<(&'w str, usize)>,
    /// What it is given, where that is a place.
    inputs: Vec<Option<Place<'w>>>,
    kept: bool,
    /// How many writes come before it.
    writes: usize,
    /// The runs it can share a result with: those in the loops that write
    /// what it is given, up to the end of the arm, loop or closure it is in.
    shares: Range<usize>,
}

struct Binding<'w> {
    name: &'w str,
    /// Code can write it by calling a method on it.
    changeable: bool,
    /// The place it stands for, and how many writes came before it did.
    alias: Option<(Place<'w>, usize)>,
    /// The place a pattern took it out of, which a write through it writes.
    within: Option<Place<'w>>,
}

/// What a node is worth to the code around it.
enum Value<'w> {
    Place(Place<'w>),
    /// Something in this place, such as an element.
    Within(Place<'w>),
    /// What this run gave.
    Result(usize),
    Other,
}

impl<'w> Value<'w> {
    fn place(self) -> Option<Place<'w>> {
        match self {
            Value::Place(place) | Value::Within(place) => Some(place),
            Value::Result(_) | Value::Other => None,
        }
    }
}

pub(super) struct Flow<'a, 'w> {
    index: &'a Index<'w>,
    runs: Vec<Run<'w>>,
    /// Parameters first, in order.
    bindings: Vec<Binding<'w>>,
    parameters: usize,
    writes: Vec<Place<'w>>,
    /// The bindings that names mean now.
    scope: Vec<usize>,
}

impl<'a, 'w> Flow<'a, 'w> {
    pub fn of(index: &'a Index<'w>, def: &'w Def) -> Self {
        let mut flow = Flow {
            index,
            runs: Vec::new(),
            bindings: Vec::new(),
            parameters: def.params.len(),
            writes: Vec::new(),
            scope: Vec::new(),
        };
        for param in &def.params {
            let shared = param
                .ty
                .as_ref()
                .is_some_and(|ty| ty.form == Some(Form::Reference));
            flow.bind(&param.name, !shared, None, None);
        }
        if let Some(body) = &def.body {
            flow.visit(body);
        }
        flow
    }

    /// The tasks the body has done, in order, by its own runs and by those of
    /// the functions it runs, which `flows` has.
    pub fn ways(&self, flows: &HashMap<ItemId, Flow<'_, 'w>>) -> Vec<Way<'w>> {
        let mut ways = Vec::new();
        for (at, run) in self.runs.iter().enumerate() {
            let way = |work, inputs, types, through| Way {
                task: Task {
                    work,
                    inputs,
                    types,
                },
                route: Route {
                    line: run.line,
                    through,
                },
                run: at,
                always: true,
                kept: run.kept,
            };
            let inputs: Option<Vec<_>> = run.inputs.iter().cloned().collect();
            ways.extend(inputs.map(|inputs| way(run.target, inputs, run.types.clone(), None)));
            let Some(between) = flows.get(&run.target) else {
                continue;
            };
            for inner in &between.runs {
                // What calls itself is one piece of work.
                if inner.target == run.target {
                    continue;
                }
                let inputs = between.inputs_through(run, inner);
                let types = [&inner.types[..], &run.types].concat();
                let through = Some((run.target, inner.line));
                ways.extend(inputs.map(|inputs| Way {
                    always: inner.shares.end == usize::MAX,
                    kept: inner.kept,
                    ..way(inner.target, inputs, types, through)
                }));
            }
        }
        ways
    }

    /// Whether the result of `first` would do for `again`, a later way to the
    /// same task.
    pub fn repeats(&self, first: &Way<'w>, again: &Way<'w>) -> bool {
        let (before, after) = (&self.runs[first.run], &self.runs[again.run]);
        let written = |input| self.writes(input, before.writes..after.writes);
        // Two runs that each do it only sometimes may never both do it.
        (first.always || again.always)
            && !first.kept
            && again.run != first.run
            && again.run < before.shares.end
            && first.run >= after.shares.start
            && !again.task.inputs.iter().any(written)
    }

    /// The function that both ways go through, on the same input.
    pub fn both_through(&self, first: &Way<'w>, again: &Way<'w>) -> Option<ItemId> {
        let (before, after) = (&self.runs[first.run], &self.runs[again.run]);
        let same = before.target == after.target && before.inputs == after.inputs;
        (same && again.route.through.is_some()).then_some(after.target)
    }

    /// What `outer`, a run of this function, gives `inner`, a run in it, as
    /// places of the caller.
    fn inputs_through(&self, outer: &Run<'w>, inner: &Run<'w>) -> Option<Vec<Place<'w>>> {
        let translate = |input: &Option<Place<'w>>| {
            let input = input.as_ref()?;
            let Root::Bound(at) = input.root else {
                return Some(input.clone());
            };
            if at >= self.parameters || self.writes(input, 0..inner.writes) {
                return None;
            }
            let mut place = outer.inputs[at].clone()?;
            place.fields.extend(&input.fields);
            Some(place)
        };
        inner.inputs.iter().map(translate).collect()
    }

    pub fn display(&self, place: &Place<'w>) -> String {
        let root = match place.root {
            Root::Bound(at) => self.bindings[at].name,
            Root::Constant(text) => text,
        };
        let fields = place.fields.iter().copied();
        std::iter::once(root)
            .chain(fields)
            .collect::<Vec<_>>()
            .join(".")
    }

    fn writes(&self, place: &Place<'w>, during: Range<usize>) -> bool {
        self.writes[during].iter().any(|write| write.meets(place))
    }

    fn write(&mut self, place: Place<'w>) {
        if let Root::Bound(at) = place.root
            && let Some(holder) = self.bindings[at].within.clone()
        {
            self.write(holder);
        }
        self.writes.push(place);
    }

    fn bind(
        &mut self,
        name: &'w str,
        changeable: bool,
        alias: Option<Place<'w>>,
        within: Option<Place<'w>>,
    ) {
        self.scope.push(self.bindings.len());
        self.bindings.push(Binding {
            name,
            changeable,
            alias: alias.map(|place| (place, self.writes.len())),
            within,
        });
    }

    fn local(&self, name: &str) -> Option<Place<'w>> {
        let bound = |&&at: &&usize| self.bindings[at].name == name;
        let &at = self.scope.iter().rev().find(bound)?;
        match &self.bindings[at].alias {
            Some((place, since)) if !self.writes(place, *since..self.writes.len()) => {
                Some(place.clone())
            }
            _ => Some(Place {
                root: Root::Bound(at),
                fields: Vec::new(),
            }),
        }
    }

    fn is_changeable(&self, place: &Place<'w>) -> bool {
        matches!(place.root, Root::Bound(at) if self.bindings[at].changeable)
    }

    /// Whether what `node` gives may be a `&mut`.
    fn lends_to_write(&self, node: &'w Node) -> bool {
        let mut lends = false;
        lang::walk(node, &mut |node, _| {
            lends |= match node.kind {
                Kind::Ref => node.name() == "&mut",
                Kind::Local => self
                    .local(node.name())
                    .is_some_and(|place| self.is_changeable(&place)),
                Kind::Field | Kind::Name => self
                    .index
                    .item(node.symbol.as_deref())
                    .and_then(|item| self.index.def(item).ty.as_ref())
                    .is_some_and(holds_mutable),
                _ => false,
            };
        });
        lends
    }

    fn all(&mut self, nodes: &'w [Node]) {
        for node in nodes {
            self.visit(node);
        }
    }

    /// Runs `visit` on code with names of its own.
    fn scoped(&mut self, visit: impl FnOnce(&mut Self)) {
        let depth = self.scope.len();
        visit(self);
        self.scope.truncate(depth);
    }

    /// Runs `visit` on code that may not run, whose runs then tell nothing
    /// of the code after it.
    fn region(&mut self, visit: impl FnOnce(&mut Self)) {
        let start = self.runs.len();
        self.scoped(visit);
        let end = self.runs.len();
        for run in &mut self.runs[start..] {
            run.shares.end = run.shares.end.min(end);
        }
    }

    fn arm(&mut self, arm: &'w Node, tested: &'w Node, value: Option<&Place<'w>>) {
        let start = self.runs.len();
        self.region(|flow| {
            let parts = arm.children.as_slice();
            match parts.split_last() {
                Some((body, pattern)) if arm.kind == Kind::Other && arm.name() == "arm" => {
                    for part in pattern {
                        flow.pattern(part, Some(tested), value);
                    }
                    flow.visit(body);
                }
                _ => {
                    flow.visit(arm);
                }
            }
        });
        // What tells of a failure is worked out again rather than on every run.
        if gives_up(arm) {
            self.runs.truncate(start);
        }
    }

    /// Binds the names of a pattern that takes `source` apart.
    fn pattern(&mut self, node: &'w Node, source: Option<&'w Node>, value: Option<&Place<'w>>) {
        match node.kind {
            Kind::Let => {
                let changeable = node.mutable || source.is_none_or(|it| self.lends_to_write(it));
                self.bind(node.name(), changeable, None, value.cloned());
            }
            Kind::Bind | Kind::Group | Kind::Other | Kind::Ref | Kind::Name => {
                for child in &node.children {
                    self.pattern(child, source, value);
                }
            }
            _ => {
                self.visit(node);
            }
        }
    }

    /// The caller changes or keeps what `value` is.
    fn keep(&mut self, value: &Value<'w>) {
        if let Value::Result(run) = value {
            self.runs[*run].kept = true;
        }
    }

    fn visit(&mut self, node: &'w Node) -> Value<'w> {
        let children = node.children.as_slice();
        match (node.kind, children) {
            (Kind::Local, _) => match self.local(node.name()) {
                Some(place) => Value::Place(place),
                None => Value::Other,
            },
            (Kind::Lit, []) => constant(node.name()),
            (Kind::Name, []) => constant(node.symbol.as_deref().unwrap_or(node.name())),
            (Kind::Block, _) => {
                self.scoped(|flow| flow.all(children));
                Value::Other
            }
            (Kind::Let, _) => {
                let source = children.first();
                let value = source.map_or(Value::Other, |source| self.visit(source));
                let lent = source.is_none_or(|source| self.lends_to_write(source));
                if node.mutable {
                    self.keep(&value);
                }
                let alias = match value {
                    Value::Place(place) if !node.mutable => Some(place),
                    _ => None,
                };
                self.bind(node.name(), node.mutable || lent, alias, None);
                Value::Other
            }
            (Kind::Bind, [source @ .., pattern]) => {
                let source = source.first();
                let value = source.map_or(Value::Other, |source| self.visit(source));
                if pattern.children.iter().any(|part| part.mutable) {
                    self.keep(&value);
                }
                self.pattern(pattern, source, value.place().as_ref());
                Value::Other
            }
            (Kind::Branch, [tested, arms @ ..]) => {
                let bound = self.bindings.len();
                let value = self.visit(tested).place();
                for arm in arms {
                    self.arm(arm, tested, value.as_ref());
                }
                // A `let` with an `else` binds for the code after it, and an
                // `if let`, which reads the same here, does not.
                for binding in &mut self.bindings[bound..] {
                    binding.changeable = true;
                }
                Value::Other
            }
            (Kind::Loop, [over, names, body]) => {
                let value = self.visit(over).place();
                self.turns(|flow| {
                    flow.pattern(names, Some(over), value.as_ref());
                    flow.visit(body);
                });
                Value::Other
            }
            (Kind::Loop, _) => {
                self.turns(|flow| flow.all(children));
                Value::Other
            }
            (Kind::Closure, [parameters @ .., body]) => {
                self.region(|flow| {
                    for parameter in parameters {
                        flow.pattern(parameter, None, None);
                    }
                    flow.visit(body);
                });
                Value::Other
            }
            (Kind::Call, [callee, arguments @ ..]) => self.call(node.line, callee, arguments),
            (Kind::Assign, [place, value @ ..]) => {
                for value in value {
                    let value = self.visit(value);
                    self.keep(&value);
                }
                if let Some(place) = self.visit(place).place() {
                    self.write(place);
                }
                Value::Other
            }
            (Kind::Init, [value]) => {
                let value = self.visit(value);
                self.keep(&value);
                Value::Other
            }
            (Kind::Ref | Kind::Deref | Kind::Propagate | Kind::Await, [value]) => {
                let value = self.visit(value);
                if node.name() == "&mut"
                    && let Value::Place(place) | Value::Within(place) = &value
                {
                    self.write(place.clone());
                }
                value
            }
            (Kind::Field, [holder]) => match self.visit(holder) {
                Value::Place(mut place) => {
                    place.fields.push(node.name());
                    Value::Place(place)
                }
                Value::Within(place) => Value::Within(place),
                Value::Result(_) | Value::Other => Value::Other,
            },
            (Kind::Index, [holder, bounds @ ..]) => {
                let holder = self.visit(holder).place();
                self.all(bounds);
                holder.map_or(Value::Other, Value::Within)
            }
            // A check that a release leaves out costs it nothing.
            (Kind::Op, _) if node.name().starts_with("debug_assert") => Value::Other,
            (Kind::Op, _) if matches!(node.name(), "write!" | "writeln!") => {
                self.all(children);
                let arguments = children.first().map_or(children, |all| &all.children);
                let to = arguments.first().filter(|to| to.kind == Kind::Local);
                if let Some(place) = to.and_then(|to| self.local(to.name())) {
                    self.write(place);
                }
                Value::Other
            }
            (Kind::Op, [first, rest @ ..]) if node.name() == "||" => {
                self.visit(first);
                self.region(|flow| flow.all(rest));
                Value::Other
            }
            _ => {
                self.all(children);
                Value::Other
            }
        }
    }

    /// Runs `visit` on what a loop runs each turn.
    fn turns(&mut self, visit: impl FnOnce(&mut Self)) {
        let (start, writes) = (self.runs.len(), self.writes.len());
        self.region(visit);
        for at in start..self.runs.len() {
            let mut inputs = self.runs[at].inputs.iter().flatten();
            if inputs.any(|input| self.writes(input, writes..self.writes.len())) {
                let shares = &mut self.runs[at].shares;
                shares.start = shares.start.max(start);
            }
        }
    }

    fn call(&mut self, line: u32, callee: &'w Node, arguments: &'w [Node]) -> Value<'w> {
        // The types given to a method are written around it.
        let (callee, written) = match (callee.kind, callee.children.as_slice()) {
            (Kind::Other, [method, types @ ..]) if callee.name() == "::<>" => (method, types),
            (Kind::Name, types) => (callee, types),
            _ => (callee, &[][..]),
        };
        let receiver = match callee.kind {
            Kind::Field => callee.children.first(),
            Kind::Name => None,
            _ => {
                self.visit(callee);
                None
            }
        };
        let given: Vec<Value<'w>> = receiver
            .into_iter()
            .chain(arguments)
            .map(|input| self.visit(input))
            .collect();
        let Some(target) = self.index.item(callee.symbol.as_deref()) else {
            return match given.into_iter().next().filter(|_| receiver.is_some()) {
                // What it gives may hold the result: `unwrap`.
                Some(Value::Result(run)) => Value::Result(run),
                Some(Value::Place(place) | Value::Within(place)) if self.is_changeable(&place) => {
                    self.write(place);
                    Value::Other
                }
                _ => Value::Other,
            };
        };
        let def = self.index.def(target);
        if def.kind != DefKind::Function {
            for value in &given {
                self.keep(value);
            }
            return Value::Other;
        }
        let before = self.writes.len();
        for (value, param) in given.iter().zip(&def.params) {
            let lent = param.passing == Some(Passing::MutableBorrow)
                || param.ty.as_ref().is_some_and(holds_mutable);
            if lent && let Value::Place(place) | Value::Within(place) = value {
                self.write(place.clone());
            }
        }
        if given.len() != def.params.len() {
            return Value::Other;
        }
        let mut types = Vec::new();
        for ty in written {
            lang::walk(ty, &mut |ty, _| types.push((ty.name(), ty.children.len())));
        }
        let inputs = given.into_iter().map(|value| match value {
            Value::Place(place) => Some(place),
            _ => None,
        });
        self.runs.push(Run {
            target,
            line,
            types,
            inputs: inputs.collect(),
            kept: false,
            writes: before,
            shares: 0..usize::MAX,
        });
        Value::Result(self.runs.len() - 1)
    }
}

fn constant(text: &str) -> Value<'_> {
    Value::Place(Place {
        root: Root::Constant(text),
        fields: Vec::new(),
    })
}

fn holds_mutable(ty: &Type) -> bool {
    ty.walk()
        .iter()
        .any(|ty| ty.form == Some(Form::MutableReference))
}

/// Whether `node` ends in a failure.
fn gives_up(node: &Node) -> bool {
    match (node.kind, node.children.as_slice()) {
        (Kind::Block, [.., last]) => gives_up(last),
        (Kind::Other, [.., body]) if node.name() == "arm" => gives_up(body),
        (Kind::Return, [value]) => value
            .children
            .first()
            .is_some_and(|callee| callee.name() == "Err"),
        (Kind::Op, _) => names::gives_up(node.name()),
        _ => false,
    }
}
