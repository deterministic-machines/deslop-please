//! What a Rust body runs, in the order it is written, and on which places.
//! Rust says what may change: a name without `mut` keeps its value, and a
//! write needs a `mut` name or a `&mut`. So two runs had the same input when
//! both name one place and nothing between them writes it.

use std::collections::HashMap;
use std::ops::Range;

use super::names;
use crate::analysis::items::Index;
use crate::analysis::{ItemId, Route, lang};
use crate::ir::{Def, DefKind, Form, Kind, Node, Param, Passing, Type};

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
    /// The function in between may leave it undone.
    sometimes: bool,
    /// Whoever asked for the result changes it or keeps it, so needs one of
    /// its own, from before this run on.
    kept: Option<usize>,
}

/// A call of a function of the workspace.
struct Run<'w> {
    target: ItemId,
    line: u32,
    types: Vec<(&'w str, usize)>,
    /// What it is given, where that is a place.
    inputs: Vec<Option<Place<'w>>>,
    /// As [`Way::kept`].
    kept: Option<usize>,
    /// The body can return before it.
    skipped: bool,
    /// The first run of the arm, loop or closure it is in.
    arm: usize,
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
    /// The run that gave it, or what holds it.
    result: Option<usize>,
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
    fn place(&self) -> Option<&Place<'w>> {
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
    /// The body can have returned by now.
    left: bool,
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
            left: false,
        };
        for param in &def.params {
            let shared = param
                .ty
                .as_ref()
                .is_some_and(|ty| ty.form == Some(Form::Reference));
            flow.bind(&param.name, !shared, &Value::Other);
        }
        if let Some(body) = &def.body {
            flow.take(body);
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
                sometimes: false,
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
                    sometimes: inner.skipped || inner.shares.end < usize::MAX,
                    kept: inner.kept.map(|_| at),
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
        // What had the first done may be what keeps the other from it.
        !(first.sometimes && (again.sometimes || first.run < after.arm))
            // Given away after the other run, it was there to use for both.
            && first.kept.is_none_or(|by| by > again.run && again.kept.is_none())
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

    /// Binds `name` to `value`, or to a part of it.
    fn bind(&mut self, name: &'w str, changeable: bool, value: &Value<'w>) -> &mut Binding<'w> {
        let at = self.bindings.len();
        self.scope.push(at);
        self.bindings.push(Binding {
            name,
            changeable,
            alias: None,
            within: None,
            result: self.result(value),
        });
        &mut self.bindings[at]
    }

    /// The run that gave `value`.
    fn result(&self, value: &Value<'w>) -> Option<usize> {
        match value {
            Value::Result(run) => Some(*run),
            Value::Place(place) | Value::Within(place) => match place.root {
                Root::Bound(at) => self.bindings[at].result,
                Root::Constant(_) => None,
            },
            Value::Other => None,
        }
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
                Kind::Field | Kind::Name => self.type_of(node).is_some_and(holds_mutable),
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

    /// Visits `node`, whose value goes where it may be changed or kept.
    fn take(&mut self, node: &'w Node) {
        let value = self.visit(node);
        self.keep(&value);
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
            run.arm = run.arm.max(start);
        }
    }

    fn arm(&mut self, arm: &'w Node, tested: &'w Node, value: &Value<'w>) {
        let start = self.runs.len();
        self.region(|flow| {
            let parts = arm.children.as_slice();
            match parts.split_last() {
                Some((body, pattern)) if arm.kind == Kind::Other && arm.name() == "arm" => {
                    for part in pattern {
                        flow.pattern(part, Some(tested), value);
                    }
                    flow.take(body);
                }
                _ => flow.take(arm),
            }
        });
        // What tells of a failure is worked out again rather than on every run.
        if gives_up(arm) {
            self.runs.truncate(start);
        }
    }

    /// Binds the names of a pattern that takes `source` apart.
    fn pattern(&mut self, node: &'w Node, source: Option<&'w Node>, value: &Value<'w>) {
        match node.kind {
            Kind::Let => {
                let changeable = node.mutable || source.is_none_or(|it| self.lends_to_write(it));
                if node.mutable {
                    self.keep(value);
                }
                self.bind(node.name(), changeable, value).within = value.place().cloned();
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

    /// Whoever gets `value` may change it or keep it.
    fn keep(&mut self, value: &Value<'w>) {
        if let Some(run) = self.result(value) {
            let now = self.runs.len();
            self.runs[run].kept.get_or_insert(now);
        }
    }

    /// `node` is handed to code that may write what it is lent to write.
    fn hand(&mut self, node: &Node, value: &Value<'w>) {
        if node.kind != Kind::Ref
            && let Some(place) = value.place()
            && self.is_changeable(place)
        {
            self.write(place.clone());
        }
    }

    /// What a macro is given, which it reads, or writes where it can.
    fn expand(&mut self, nodes: &'w [Node]) {
        for node in nodes {
            if matches!(node.kind, Kind::Other | Kind::Group) {
                self.expand(&node.children);
            } else {
                let value = self.visit(node);
                self.hand(node, &value);
            }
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
            (Kind::Block, [statements @ .., last]) => {
                self.scoped(|flow| {
                    flow.all(statements);
                    flow.take(last);
                });
                Value::Other
            }
            (Kind::Let, _) => {
                let source = children.first();
                let value = source.map_or(Value::Other, |source| self.visit(source));
                let lent = source.is_none_or(|source| self.lends_to_write(source));
                if node.mutable {
                    self.keep(&value);
                }
                let since = self.writes.len();
                let binding = self.bind(node.name(), node.mutable || lent, &value);
                if let Value::Place(place) = value
                    && !node.mutable
                {
                    binding.alias = Some((place, since));
                }
                Value::Other
            }
            (Kind::Bind, [source @ .., pattern]) => {
                let source = source.first();
                let value = source.map_or(Value::Other, |source| self.visit(source));
                self.pattern(pattern, source, &value);
                Value::Other
            }
            (Kind::Branch, [tested, arms @ ..]) => {
                let bound = self.bindings.len();
                let value = self.visit(tested);
                for arm in arms {
                    self.arm(arm, tested, &value);
                }
                // A `let` with an `else` binds for the code after it, and an
                // `if let`, which reads the same here, does not.
                for binding in &mut self.bindings[bound..] {
                    binding.changeable = true;
                }
                Value::Other
            }
            (Kind::Loop, [over, names, body]) => {
                let value = self.visit(over);
                self.turns(|flow| {
                    flow.pattern(names, Some(over), &value);
                    flow.visit(body);
                });
                Value::Other
            }
            (Kind::Loop, _) => {
                self.turns(|flow| flow.all(children));
                Value::Other
            }
            (Kind::Closure, [parameters @ .., body]) => {
                let left = self.left;
                self.region(|flow| {
                    for parameter in parameters {
                        flow.pattern(parameter, None, &Value::Other);
                    }
                    flow.take(body);
                });
                self.left = left;
                Value::Other
            }
            (Kind::Call, [callee, arguments @ ..]) => self.call(node.line, callee, arguments),
            (Kind::Assign, [place, value @ ..]) => {
                for value in value {
                    self.take(value);
                }
                if let Some(place) = self.visit(place).place() {
                    self.write(place.clone());
                }
                Value::Other
            }
            (Kind::Ref | Kind::Deref | Kind::Propagate | Kind::Await, [value]) => {
                let value = self.visit(value);
                if node.name() == "&mut"
                    && let Some(place) = value.place()
                {
                    self.write(place.clone());
                }
                self.left |= node.kind == Kind::Propagate;
                value
            }
            (Kind::Field, [holder]) => match self.visit(holder) {
                Value::Place(mut place) => {
                    place.fields.push(node.name());
                    Value::Place(place)
                }
                Value::Result(_) if self.type_of(node).is_some_and(|ty| self.is_shared(ty)) => {
                    Value::Other
                }
                value => value,
            },
            (Kind::Index, [holder, bounds @ ..]) => {
                let holder = self.visit(holder);
                self.all(bounds);
                holder.place().cloned().map_or(Value::Other, Value::Within)
            }
            // A check that a release leaves out costs it nothing.
            (Kind::Op, _) if node.name().starts_with("debug_assert") => Value::Other,
            (Kind::Op, _) if node.name().ends_with('!') && node.name() != "!" => {
                self.expand(children);
                Value::Other
            }
            (Kind::Op, [first, rest @ ..]) if node.name() == "||" => {
                self.visit(first);
                self.region(|flow| flow.all(rest));
                Value::Other
            }
            (Kind::Op, _) if names::compares(node.name()) => {
                self.all(children);
                Value::Other
            }
            _ => {
                for child in children {
                    self.take(child);
                }
                self.left |= node.kind == Kind::Return;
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
        let inputs: Vec<&'w Node> = receiver.into_iter().chain(arguments).collect();
        let given: Vec<Value<'w>> = inputs.iter().map(|input| self.visit(input)).collect();
        let before = self.writes.len();
        let target = self.index.item(callee.symbol.as_deref());
        let def = target.map(|target| self.index.def(target));
        let params = def.map_or(&[][..], |def| &def.params);
        for (at, (node, value)) in inputs.iter().zip(&given).enumerate() {
            match params.get(at) {
                Some(param) if is_lent_to_read(param) => {}
                Some(param) if param.ty.as_ref().is_some_and(|ty| self.is_shared(ty)) => {}
                None if at == 0 && receiver.is_some() => {
                    if !names::only_reads(callee.name()) {
                        self.hand(node, value);
                    }
                }
                _ => {
                    self.hand(node, value);
                    if node.kind != Kind::Ref {
                        self.keep(value);
                    }
                }
            }
        }
        let (Some(target), Some(def)) = (target, def) else {
            return match given.into_iter().next() {
                // What it gives may hold the result, as `unwrap` does.
                Some(Value::Result(run))
                    if receiver.is_some() && !names::only_reads(callee.name()) =>
                {
                    Value::Result(run)
                }
                _ => Value::Other,
            };
        };
        let mut types = Vec::new();
        for ty in written {
            lang::walk(ty, &mut |ty, _| types.push((ty.name(), ty.children.len())));
        }
        let is_settled =
            !types.is_empty() && types.iter().all(|(name, _)| *name != "_") || self.settles(def);
        if def.kind != DefKind::Function || given.len() != params.len() || !is_settled {
            return Value::Other;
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
            kept: None,
            skipped: self.left,
            arm: 0,
            writes: before,
            shares: 0..usize::MAX,
        });
        if def.ty.as_ref().is_some_and(|ty| self.is_shared(ty)) {
            return Value::Other;
        }
        Value::Result(self.runs.len() - 1)
    }

    /// The type of what `node` names, if the workspace declares it.
    fn type_of(&self, node: &Node) -> Option<&'w Type> {
        let item = self.index.item(node.symbol.as_deref())?;
        self.index.def(item).ty.as_ref()
    }

    /// Whether any number of holders can have one `ty`, as they can a number.
    fn is_shared(&self, ty: &Type) -> bool {
        match ty.form {
            Some(Form::Reference) => true,
            Some(Form::Tuple) => ty.args.iter().all(|part| self.is_shared(part)),
            Some(_) => false,
            None if ty.name == "Option" => ty.args.iter().all(|held| self.is_shared(held)),
            None => match self.index.item(ty.symbol.as_deref()) {
                Some(item) => is_copied(self.index.def(item)),
                None => names::is_fixed(&ty.name),
            },
        }
    }

    /// Whether what `def` is given settles every type it is for. Two calls of
    /// `parse` on one text can ask for different ones.
    fn settles(&self, def: &Def) -> bool {
        let named = |ty: &Type| ty.symbol.is_none() && ty.form.is_none();
        let given = def.params.iter().filter_map(|param| param.ty.as_ref());
        let given: Vec<&Type> = given.flat_map(Type::walk).collect();
        let asked: Vec<&Type> = def.ty.iter().flat_map(Type::walk).collect();
        let holds = |all: &[&Type], ty: &Type| all.iter().any(|held| held.name == ty.name);
        let holder = self.index.item(def.of.as_deref());
        let bare = |holder: ItemId| !self.index.def(holder).bounds.iter().any(named);
        def.bounds
            .iter()
            .all(|ty| !named(ty) || !holds(&asked, ty) || holds(&given, ty))
            && (def.params.iter().any(|param| param.receiver) || holder.is_none_or(bare))
    }
}

fn is_copied(def: &Def) -> bool {
    let mut copied = false;
    for annotation in &def.annotations {
        lang::walk(annotation, &mut |node, _| copied |= node.name() == "Copy");
    }
    copied
}

/// Whether a call only lends what it gives `param`, to be read.
fn is_lent_to_read(param: &Param) -> bool {
    param.passing == Some(Passing::SharedBorrow)
        || param
            .ty
            .as_ref()
            .is_some_and(|ty| ty.form == Some(Form::Reference))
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
