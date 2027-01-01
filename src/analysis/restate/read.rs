//! Every expression of a function, with what it says.

use std::collections::{HashMap, HashSet};

use super::say::{Binding, Class, Gives, Name, Said, Sayings};
use super::stands::{Changes, Writers};
use super::words;
use crate::analysis::items::Index;
use crate::analysis::lang::last;
use crate::analysis::{ItemId, Language};
use crate::ir::{Def, DefKind, Form, Kind, Node, Type};

/// An expression, or a part of a block.
pub(super) struct Place<'w> {
    pub function: ItemId,
    pub node: &'w Node,
    /// The smallest other place that holds it, by where it is among all.
    pub within: Option<usize>,
    /// What it says.
    pub class: Class,
    /// What it says of the part of a local that is all it reads.
    pub of_part: Option<Class>,
    /// What a function that says it takes: its locals, but for those bound
    /// in it.
    pub inputs: usize,
    /// The locals from before it that it gives another value, which code
    /// after it may read.
    pub assigns: Vec<Binding>,
    /// A function of its own could say it, as an expression.
    pub stands_alone: bool,
    /// It is all that its function says.
    pub whole: bool,
    /// What it gives is what its function returns.
    pub last: bool,
    /// It reads no local that stands for something else, so its text is
    /// what it says.
    pub as_written: bool,
}

/// The parts of a block, in order.
pub(super) struct Block {
    pub parts: Vec<Part>,
    /// It is the body of its function.
    pub whole: bool,
    /// What a local is bound to may borrow from what an earlier one is.
    pub may_borrow: bool,
}

pub(super) struct Part {
    /// Where it is among all places.
    pub place: usize,
    pub says: Said,
    /// The locals it binds for the parts after it are from this one on, up to
    /// the next part's.
    pub binds_from: Binding,
}

/// What is read of the functions of one language so far.
pub(super) struct Reading<'a, 'w> {
    index: &'a Index<'w>,
    pub language: Option<Language>,
    /// The names of the workspace's functions and fields.
    members: HashSet<&'w str>,
    writers: Writers<'a, 'w>,
    pub sayings: Sayings<'w>,
    pub places: Vec<Place<'w>>,
    pub blocks: Vec<Block>,
}

/// Where a node is in its function.
#[derive(Clone, Copy)]
struct At {
    /// The smallest place that holds it.
    within: Option<usize>,
    /// It is all that its function says.
    whole: bool,
    /// What it gives is what its function returns.
    last: bool,
    /// It is where a value goes, and not a value.
    written: bool,
    /// It is in what a value is compared to as a pattern.
    pattern: bool,
}

impl At {
    /// Where a part of it is that its function does more with.
    fn inside(self) -> At {
        At {
            whole: false,
            last: false,
            written: false,
            ..self
        }
    }
}

impl<'a, 'w> Reading<'a, 'w> {
    pub fn new(index: &'a Index<'w>, language: Option<Language>) -> Self {
        let members = index
            .defs
            .iter()
            .filter(|def| matches!(def.kind, DefKind::Function | DefKind::Field) && !def.test)
            .map(|def| last(&def.name))
            .collect();
        Reading {
            index,
            language,
            members,
            writers: Writers::new(index),
            sayings: Sayings::new(language != Some(Language::Rust)),
            places: Vec::new(),
            blocks: Vec::new(),
        }
    }

    pub fn function(&mut self, function: ItemId, def: &'w Def) {
        let Some(body) = &def.body else { return };
        let mut reader = Reader {
            reading: self,
            function,
            scope: Vec::new(),
            outside: HashMap::new(),
            bound: 0,
            unread: 0,
            replaced: 0,
            assigned: Vec::new(),
        };
        for param in &def.params {
            reader.bind(&param.name);
        }
        let at = At {
            within: None,
            whole: true,
            last: true,
            written: false,
            pattern: false,
        };
        reader.read(body, at);
    }
}

/// What a name in scope says: a local of its own, or what it stands for.
struct Known<'w> {
    name: &'w str,
    says: Said,
    stands_in: bool,
}

struct Reader<'r, 'a, 'w> {
    reading: &'r mut Reading<'a, 'w>,
    function: ItemId,
    scope: Vec<Known<'w>>,
    /// The locals that are bound outside the function.
    outside: HashMap<&'w str, Binding>,
    /// How many locals the function has bound so far.
    bound: Binding,
    /// How many values come from outside it or are not read into.
    unread: Binding,
    /// How many times it has read a local that stands for something else.
    replaced: usize,
    /// The locals it has given another value, each time.
    assigned: Vec<Binding>,
}

impl<'w> Reader<'_, '_, 'w> {
    fn bind(&mut self, name: &'w str) -> Said {
        let says = self.reading.sayings.local(self.bound);
        self.bound += 1;
        self.scope.push(Known {
            name,
            says: says.clone(),
            stands_in: false,
        });
        says
    }

    /// A value from before the function runs, or one that is not read into.
    fn unread(&mut self) -> Binding {
        self.unread -= 1;
        self.unread
    }

    fn knows(&self, name: &str) -> bool {
        self.scope.iter().any(|known| known.name == name)
    }

    fn local(&mut self, name: &'w str, at: At) -> Said {
        if let Some(known) = self.scope.iter().rev().find(|known| known.name == name) {
            self.replaced += usize::from(known.stands_in);
            return known.says.clone();
        }
        // Nor can a constant in a pattern, which is no binding of it.
        if at.pattern {
            let name = Name {
                text: name,
                constant: true,
                ..Name::default()
            };
            return self.reading.sayings.say(Kind::Name, name, Vec::new());
        }
        let binding = match self.outside.get(name) {
            Some(&binding) => binding,
            None => {
                let binding = self.unread();
                self.outside.insert(name, binding);
                binding
            }
        };
        self.reading.sayings.local(binding)
    }

    fn read(&mut self, node: &'w Node, at: At) -> Said {
        if let Some(inner) = self.same_as(node) {
            return self.read(inner, at);
        }
        match node.kind {
            Kind::Local => self.local(node.name(), at),
            Kind::Other if words::is_unread(node.name()) => self.reading.sayings.unlike(),
            // What a pattern holds can't be handed to a function.
            Kind::Op if words::is_opaque_macro(node.name()) && at.pattern => {
                self.reading.sayings.unlike()
            }
            Kind::Op if words::is_opaque_macro(node.name()) => {
                let binding = self.unread();
                self.reading.sayings.local(binding)
            }
            Kind::Index if at.written => self.scoped(node, at),
            _ if stands_alone(node) && !at.pattern => self.place(node, at, true).1,
            _ => self.scoped(node, at),
        }
    }

    /// Reads `node` as a place of its own.
    fn place(&mut self, node: &'w Node, at: At, stands_alone: bool) -> (usize, Said) {
        let (start, assigned, replaced) = (self.bound, self.assigned.len(), self.replaced);
        let place = self.reading.places.len();
        // What it says is known once its parts are read.
        let nothing = self.reading.sayings.nothing();
        self.reading.places.push(Place {
            function: self.function,
            node,
            within: at.within,
            class: nothing.class,
            of_part: None,
            inputs: 0,
            assigns: Vec::new(),
            stands_alone,
            whole: at.whole,
            last: at.last,
            as_written: true,
        });
        let at = At {
            within: Some(place),
            ..at
        };
        let said = if stands_alone {
            self.scoped(node, at)
        } else {
            self.read(node, at)
        };
        let of_part = match said.locals[..] {
            [_] => self.reading.sayings.of_part(said.class),
            _ => None,
        };
        let read = &mut self.reading.places[place];
        read.class = said.class;
        read.of_part = of_part;
        read.inputs = said.locals.iter().filter(|&&local| local < start).count();
        read.as_written = self.replaced == replaced;
        for &local in &self.assigned[assigned..] {
            if !read.last && local < start && !read.assigns.contains(&local) {
                read.assigns.push(local);
            }
        }
        (place, said)
    }

    /// What `node` says, with what it binds out of scope again after it.
    fn scoped(&mut self, node: &'w Node, at: At) -> Said {
        let (start, depth) = (self.bound, self.scope.len());
        let mut said = self.say(node, at);
        if opens_scope(node) {
            self.scope.truncate(depth);
            said.locals.retain(|&local| local < start);
        }
        said
    }

    fn say(&mut self, node: &'w Node, at: At) -> Said {
        let inside = at.inside();
        let mut parts: Vec<Said> = match node.kind {
            Kind::Block => return self.block(node, at),
            Kind::Let => {
                let values = self.read_all(&node.children, inside);
                let local = self.bind(node.name());
                std::iter::once(local).chain(values).collect()
            }
            Kind::Assign => {
                let (to, value) = node.children.split_first().expect("it assigns to a place");
                // Python binds a local so.
                if to.kind == Kind::Local && !self.knows(to.name()) {
                    let value = self.read_all(value, inside);
                    let local = self.bind(to.name());
                    std::iter::once(local).chain(value).collect()
                } else {
                    let to = self.read(
                        to,
                        At {
                            written: true,
                            ..inside
                        },
                    );
                    if self.reading.sayings.is_bare(to.class) {
                        self.assigned.extend(&to.locals);
                    }
                    let value = self.read_all(value, inside);
                    std::iter::once(to).chain(value).collect()
                }
            }
            Kind::Field | Kind::Index | Kind::Ref if !node.children.is_empty() => {
                let written = at.written || node.kind == Kind::Ref;
                let (of, others) = node.children.split_first().expect("it is of something");
                let of = self.read(of, At { written, ..inside });
                let others = self.read_all(others, inside);
                std::iter::once(of).chain(others).collect()
            }
            Kind::Call => {
                let (callee, arguments) = node.children.split_first().expect("a call has a callee");
                let callee = self.callee(callee, inside);
                let arguments = self.read_all(arguments, inside);
                std::iter::once(callee).chain(arguments).collect()
            }
            Kind::Branch => {
                let arm = At {
                    last: at.last,
                    ..inside
                };
                let (tested, arms) = node.children.split_first().expect("a branch has a test");
                let tested = self.read(tested, inside);
                let arms = self.read_all(arms, arm);
                std::iter::once(tested).chain(arms).collect()
            }
            // Another type for what a closure takes is no other calculation.
            Kind::Closure => {
                let mut parts = Vec::with_capacity(node.children.len());
                for part in &node.children {
                    parts.push(match part.kind {
                        Kind::Let if part.children.is_empty() => self.bind(part.name()),
                        _ => self.read(part, inside),
                    });
                }
                parts
            }
            Kind::Return => {
                let value = At {
                    whole: at.whole && node.children.len() == 1,
                    ..inside
                };
                self.read_all(&node.children, value)
            }
            Kind::Other if node.name() == "arm" => {
                let arm = At {
                    last: at.last,
                    ..inside
                };
                let (body, pattern) = node.children.split_last().expect("an arm has a body");
                let pattern = pattern.iter().map(|part| {
                    let pattern = !is_guard(part);
                    self.read(part, At { pattern, ..inside })
                });
                let mut parts: Vec<Said> = pattern.collect();
                parts.push(self.read(body, arm));
                parts
            }
            // What a pattern says by `..` it says by the fields that it takes.
            Kind::Other if node.name() == "{}" => {
                let fields = node.children.iter().filter(|part| part.name() != "..");
                fields.map(|part| self.read(part, inside)).collect()
            }
            Kind::Other if node.name() == "()" => {
                let parts = node.children.iter().enumerate();
                let at = |index| At {
                    pattern: at.pattern && index > 0,
                    ..inside
                };
                parts
                    .map(|(index, part)| self.read(part, at(index)))
                    .collect()
            }
            Kind::Op if words::joins_tests(node.name()) => {
                let first = self.reading.places.len();
                let parts = self.read_all(&node.children, inside);
                // Some cases of a longer list are no test of their own.
                let goes_on = node.children[0].name() == node.name();
                if goes_on && self.reading.sayings.lists_cases(node.name(), &parts) {
                    self.reading.places[first].stands_alone = false;
                }
                parts
            }
            _ => self.read_all(&node.children, inside),
        };
        if let Some(ty) = self.asked_type(node) {
            parts.push(self.ty(ty));
        }
        let mut name = self.name(node, false);
        // A case that holds nothing, like `None`, is a word too.
        name.constant |= at.pattern && node.kind == Kind::Name;
        let sayings = &mut self.reading.sayings;
        match node.kind {
            Kind::Op => sayings.operation(node.name(), parts),
            _ if is_let_chain(node) => sayings.say(Kind::Op, name, parts),
            kind => sayings.say(kind, name, parts),
        }
    }

    /// What `node` only borrows, groups or asserts something of.
    fn same_as(&self, node: &'w Node) -> Option<&'w Node> {
        let same = match node.kind {
            Kind::Ref => node.name() != "&mut",
            Kind::Deref => true,
            Kind::View => self.asked_type(node).is_none(),
            Kind::Group => node.children.len() == 1,
            _ => false,
        };
        node.children.first().filter(|_| same)
    }

    /// The type that `node` asks for, when it would do something else with
    /// another: in a call, a test, a cast or what a value is made into.
    fn asked_type(&self, node: &'w Node) -> Option<&'w Type> {
        let erases = matches!(
            self.reading.language,
            Some(Language::TypeScript | Language::Python)
        );
        let asks = !erases && node.kind != Kind::Closure;
        node.ty.as_ref().filter(|_| asks)
    }

    fn ty(&mut self, ty: &'w Type) -> Said {
        let args = ty.held().map(|arg| self.ty(arg)).collect();
        let name = Name {
            text: ty.symbol.as_deref().unwrap_or(&ty.name),
            ..Name::default()
        };
        self.reading.sayings.say(Kind::Name, name, args)
    }

    fn read_all(&mut self, nodes: &'w [Node], at: At) -> Vec<Said> {
        nodes.iter().map(|node| self.read(node, at)).collect()
    }

    /// What the parts of a block say, but for a local that only stands for a
    /// part of another value: what reads it says that.
    fn block(&mut self, block: &'w Node, at: At) -> Said {
        let changes = Changes::of(&self.reading.writers, block);
        let spoken = |(index, part): &(usize, &'w Node)| {
            changes.stood_for(*index, part).is_none() && !says_nothing(part)
        };
        let count = block.children.iter().enumerate().filter(spoken).count();
        let mut parts = Vec::new();
        for (index, part) in block.children.iter().enumerate() {
            if let Some(value) = changes.stood_for(index, part) {
                let says = self.read(value, at.inside());
                self.scope.push(Known {
                    name: part.name(),
                    says,
                    stands_in: true,
                });
            } else if !says_nothing(part) {
                let binds_from = self.bound;
                let at = At {
                    whole: at.whole && count == 1,
                    last: at.last && index + 1 == block.children.len(),
                    ..at
                };
                let (place, says) = self.place(part, at, false);
                parts.push(Part {
                    place,
                    says,
                    binds_from,
                });
            }
        }
        // Braces around one part say nothing.
        if let [part] = &parts[..] {
            return part.says.clone();
        }
        let says = parts.iter().map(|part| part.says.clone()).collect();
        let said = self.reading.sayings.block(says);
        self.reading.blocks.push(Block {
            parts,
            whole: at.whole,
            may_borrow: self.reading.language == Some(Language::Rust),
        });
        said
    }

    fn callee(&mut self, callee: &'w Node, at: At) -> Said {
        let (callee, types) = match &callee.children[..] {
            [member, types @ ..] if callee.name() == "::<>" => (member, types),
            _ => (self.same_as(callee).unwrap_or(callee), &[][..]),
        };
        if callee.kind != Kind::Field {
            return self.read(callee, at);
        }
        let mut parts = self.read_all(&callee.children, at);
        parts.extend(self.read_all(types, at));
        let name = self.name(callee, true);
        self.reading.sayings.say(Kind::Field, name, parts)
    }

    fn name(&self, node: &'w Node, called: bool) -> Name<'w> {
        let text = node.symbol.as_deref().unwrap_or(node.name());
        let index = self.reading.index;
        let item = index.item(node.symbol.as_deref());
        let common = words::is_common(node.name());
        let declared = item.is_some() || self.reading.members.contains(text);
        let named = |ours, constant| Name {
            text,
            ours,
            constant,
            writes: called && self.reading.writers.writes(node),
            gives: item.and_then(|item| gives(index.def(item))),
        };
        match node.kind {
            Kind::Lit => named(words::is_text(text), true),
            Kind::Name => {
                let constant = match item.map(|item| index.def(item).kind) {
                    Some(kind) => matches!(kind, DefKind::Constant | DefKind::Variant),
                    None => words::names_constant(text),
                };
                // A path that its producer can't follow is a library's.
                named(item.is_some(), constant)
            }
            Kind::Field => {
                // These two do not declare every member of a type.
                let undeclared = matches!(
                    self.reading.language,
                    Some(Language::TypeScript | Language::Python)
                );
                // A call of `len` says no more when the method is ours.
                let ours = match called {
                    true => declared && !common,
                    false => item.is_some() || !common && (declared || undeclared),
                };
                named(ours, false)
            }
            // What a local is called plays no part.
            Kind::Let => Name::default(),
            _ => named(false, false),
        }
    }
}

/// What a call of a Rust function gives.
fn gives(def: &Def) -> Option<Gives> {
    let ty = def.ty.as_ref().filter(|_| def.kind == DefKind::Function)?;
    let types = ty.walk();
    let is_static = |ty: &Type| ty.args.iter().any(|arg| arg.name == "'static");
    let borrows = |ty: &&Type| {
        matches!(ty.form, Some(Form::Reference | Form::MutableReference)) && !is_static(ty)
    };
    let holds = |ty: &&Type| ty.form == Some(Form::Lifetime) && ty.name != "'static";
    Some(if types.iter().any(borrows) {
        Gives::Borrow
    } else if types.iter().any(holds) {
        match words::is_guard(last(&ty.name)) {
            true => Gives::Guard,
            false => Gives::Holder,
        }
    } else {
        Gives::Value
    })
}

/// Whether a function of its own could say `node`, as an expression.
fn stands_alone(node: &Node) -> bool {
    match node.kind {
        Kind::Op => !words::is_assertion(node.name()),
        Kind::Await
        | Kind::Branch
        | Kind::Call
        | Kind::Closure
        | Kind::Index
        | Kind::Loop
        | Kind::New
        | Kind::Propagate => true,
        _ => false,
    }
}

/// Whether a part of an arm before its body is the test after its pattern.
pub(super) fn is_guard(node: &Node) -> bool {
    match node.kind {
        Kind::Op => node.name() != "|",
        Kind::Branch | Kind::Call => true,
        _ => is_let_chain(node),
    }
}

fn says_nothing(node: &Node) -> bool {
    node.kind == Kind::Other && node.children.is_empty() && node.name() == "empty_statement"
}

/// Whether what is bound in `node` is out of scope after it.
fn opens_scope(node: &Node) -> bool {
    match node.kind {
        Kind::Branch => !matches!(node.name(), "let" | "guard"),
        Kind::Block | Kind::Closure | Kind::Loop => true,
        Kind::Other => !is_let_chain(node) && !takes_apart(node),
        _ => false,
    }
}

/// Whether it is a pattern of several parts, which binds for what follows
/// it, or a value written the same way.
fn takes_apart(node: &Node) -> bool {
    matches!(
        node.name(),
        "tuple" | "array" | "object" | "()" | "{}" | "|" | "@" | ":" | "=" | "..."
    )
}

/// Tests of which one binds what the next ones read.
fn is_let_chain(node: &Node) -> bool {
    node.kind == Kind::Other && node.name() == "&&"
}
