//! What an expression says, however it is written: two that say the same are
//! of one class. What a local is called plays no part, nor does a borrow,
//! nor which side of `==` an operand is on, nor whether a comparison is
//! turned around. A local that only stands for a part of another value says
//! what that value does: after `let start = page.start`, `start` and
//! `page.start` are one.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::words;
use crate::ir::Kind;

/// All that says the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Class(usize);

/// A local, or a value that is not read into. One bound in an expression is
/// greater than every one bound before it.
pub(super) type Binding = i32;

/// What one expression says, and of which locals: each once, in the order it
/// reads them.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Said {
    pub class: Class,
    pub locals: Vec<Binding>,
}

/// What a node names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) struct Name<'w> {
    pub text: &'w str,
    /// The workspace declares it.
    pub ours: bool,
    /// It is a constant, a variant or a literal.
    pub constant: bool,
    /// It is a method that may change what it is called on.
    pub writes: bool,
    /// It is a function that gives this.
    pub gives: Option<Gives>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Gives {
    Borrow,
    /// A value that holds a borrow.
    Holder,
    /// One that lends what it borrows only while it lives, as that of a lock.
    Guard,
    Value,
}

/// What a class says, by what each part says and which of the locals of the
/// whole the part's are.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Saying<'w> {
    kind: Kind,
    name: Name<'w>,
    parts: Vec<(Class, Vec<usize>)>,
}

/// How much an expression says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Weight {
    /// What a reader takes in: each local, member, constant, operator, call
    /// and choice.
    pub words: usize,
    /// The words that only say of locals of their own what others of them
    /// say of theirs.
    again: usize,
    /// What it works out: each operator, test, choice and call.
    pub steps: usize,
    /// It has an operator, so it does more than hand its inputs on.
    pub computes: bool,
    /// It changes something, or does several things one after another.
    pub acts: bool,
    /// It reads or calls what the workspace declares: it says something of
    /// this program, and not only in this language.
    uses_ours: bool,
    /// It names a constant of the workspace, or a text.
    names_ours: bool,
    /// Code elsewhere cannot do it for its function: it leaves a loop around
    /// it, or compares a value to what the same place held before.
    stays: bool,
    /// It returns from its function with something other than a failure, so
    /// that code elsewhere can do it only as the last thing its function does.
    returns: bool,
    /// It gives a value that only it holds.
    makes: bool,
    /// That value holds a borrow.
    holds: bool,
    /// It gives what such a guard lends, or a part of that.
    guarded: bool,
    /// It gives a borrow of a value that only it holds, which no function
    /// can return.
    dangles: bool,
}

/// More words than any idiom has.
const LONG: usize = 15;

impl Weight {
    /// Whether it says something of this program when it has `inputs`: a
    /// constant of ours in a formula of as many values as it has steps says
    /// as little as the formula.
    pub fn is_ours(&self, inputs: usize) -> bool {
        self.uses_ours || self.names_ours && inputs < self.steps || self.is_long()
    }

    pub fn is_long(&self) -> bool {
        self.words - self.again >= LONG
    }

    /// Whether code elsewhere can do it for a function, `last` if what it
    /// gives is what that function returns.
    pub fn can_move(&self, last: bool) -> bool {
        !self.stays && !self.dangles && (last || !self.returns)
    }

    fn add(&mut self, part: Weight) {
        self.words += part.words;
        self.steps += part.steps;
        self.computes |= part.computes;
        self.acts |= part.acts;
        self.uses_ours |= part.uses_ours;
        self.names_ours |= part.names_ours;
        self.stays |= part.stays;
        self.returns |= part.returns;
    }

    /// As a part of what has locals when it has none: one constant more.
    fn constant(self) -> Weight {
        Weight {
            words: self.words.min(1),
            steps: 0,
            uses_ours: false,
            names_ours: self.uses_ours || self.names_ours,
            ..self
        }
    }
}

pub(super) struct Sayings<'w> {
    /// In their language, `+` may join texts.
    joins: bool,
    classes: Vec<(Saying<'w>, Weight)>,
    known: HashMap<Saying<'w>, Class>,
    /// What [`Self::of_part`] gave.
    of_part: HashMap<Class, Option<OfPart>>,
}

/// What a class says of a part of its one local.
#[derive(Debug, Clone, Copy)]
struct OfPart {
    says: Class,
    /// The part that it reads, if it reads any.
    part: Option<Class>,
}

impl<'w> Sayings<'w> {
    pub fn new(joins: bool) -> Self {
        Sayings {
            joins,
            classes: Vec::new(),
            known: HashMap::new(),
            of_part: HashMap::new(),
        }
    }

    pub fn weight(&self, class: Class) -> Weight {
        self.classes[class.0].1
    }

    pub fn local(&mut self, binding: Binding) -> Said {
        let class = self.class(Saying {
            kind: Kind::Local,
            name: Name::default(),
            parts: Vec::new(),
        });
        Said {
            class,
            locals: vec![binding],
        }
    }

    /// What nothing else says, so that what holds it is like nothing else.
    pub fn unlike(&mut self) -> Said {
        let class = Class(self.classes.len());
        let saying = Saying {
            kind: Kind::Other,
            name: Name::default(),
            parts: Vec::new(),
        };
        self.classes.push((saying, Weight::default()));
        Said {
            class,
            locals: Vec::new(),
        }
    }

    /// What no part at all says.
    pub fn nothing(&mut self) -> Said {
        self.block(Vec::new())
    }

    /// What `parts` say one after another.
    pub fn block(&mut self, parts: Vec<Said>) -> Said {
        self.say(Kind::Block, Name::default(), parts)
    }

    /// What `operator` on `operands` says, and what it says the other way
    /// round or under a `!`.
    pub fn operation(&mut self, operator: &'w str, mut operands: Vec<Said>) -> Said {
        let mut operator = operator;
        if operator == "!"
            && let [operand] = &operands[..]
            && let (
                Saying {
                    kind: Kind::Op,
                    name,
                    ..
                },
                _,
            ) = &self.classes[operand.class.0]
            && let Some(opposite) = words::opposite(name.text)
        {
            operator = opposite;
            operands = self.parts(operand);
        }
        if let Some(turned) = words::turned(operator)
            && operands.len() == 2
        {
            operator = turned;
            operands.reverse();
        }
        if words::commutes(operator) {
            operands = self.chained(operator, operands);
            if !(self.joins && operator == "+") {
                operands.sort_by(|a, b| self.order(a.class, b.class));
            }
        }
        let name = Name {
            text: operator,
            ..Name::default()
        };
        self.say(Kind::Op, name, operands)
    }

    /// The operands of a whole chain of one operator: `a`, `b` and `c` for
    /// `a && b` and `c`.
    fn chained(&self, operator: &str, operands: Vec<Said>) -> Vec<Said> {
        let is_link = |operand: &Said| {
            let (Saying { kind, name, .. }, _) = &self.classes[operand.class.0];
            *kind == Kind::Op && name.text == operator && words::chains(operator)
        };
        let mut all = Vec::new();
        for operand in operands {
            if is_link(&operand) {
                all.extend(self.parts(&operand));
            } else {
                all.push(operand);
            }
        }
        all
    }

    /// What a node of `kind` says with `parts`.
    pub fn say(&mut self, kind: Kind, name: Name<'w>, parts: Vec<Said>) -> Said {
        let mut locals: Vec<Binding> = Vec::new();
        let parts = parts
            .into_iter()
            .map(|part| {
                let its = part.locals.iter().map(|local| {
                    locals
                        .iter()
                        .position(|known| known == local)
                        .unwrap_or_else(|| {
                            locals.push(*local);
                            locals.len() - 1
                        })
                });
                (part.class, its.collect())
            })
            .collect();
        let class = self.class(Saying { kind, name, parts });
        Said { class, locals }
    }

    fn class(&mut self, saying: Saying<'w>) -> Class {
        if let Some(&class) = self.known.get(&saying) {
            return class;
        }
        let class = Class(self.classes.len());
        let mut weight = self.weigh(&saying);
        weight.again = self.said_again(&saying);
        self.classes.push((saying.clone(), weight));
        self.known.insert(saying, class);
        class
    }

    fn said_again(&self, Saying { kind, parts, .. }: &Saying) -> usize {
        let mut reads: HashMap<usize, usize> = HashMap::new();
        for local in parts.iter().flat_map(|(_, locals)| locals) {
            *reads.entry(*local).or_default() += 1;
        }
        let mut said = HashSet::new();
        let again = parts.iter().map(|(class, locals)| {
            let Weight { words, again, .. } = self.weight(*class);
            let apart = words > 1 && locals.iter().all(|local| reads[local] == 1);
            match apart && !said.insert(class) {
                true => words + usize::from(*kind == Kind::Op),
                false => again,
            }
        });
        again.sum()
    }

    fn weigh(&self, saying: &Saying<'w>) -> Weight {
        let Saying { kind, name, parts } = saying;
        let open = parts.iter().any(|(_, locals)| !locals.is_empty());
        let part = |(class, locals): &(Class, Vec<usize>)| {
            let (Saying { kind, .. }, weight) = &self.classes[class.0];
            let value = matches!(
                kind,
                Kind::Op | Kind::Call | Kind::Name | Kind::Lit | Kind::New
            );
            if open && value && locals.is_empty() {
                weight.constant()
            } else {
                *weight
            }
        };
        let mut weight = Weight::default();
        match kind {
            Kind::Local => weight.words = 1,
            // Its one arm gives the `true` that it reads as.
            Kind::Branch if words::tests_pattern(name.text) => {
                weight.steps = 1;
                weight.computes = true;
            }
            Kind::Branch | Kind::Loop => {
                weight.words = 1;
                weight.steps = 1;
            }
            Kind::Op => {
                // A chain has an operator between each two operands.
                let operators = parts.len().saturating_sub(1).max(1);
                weight.words = operators;
                weight.computes = true;
                if name.text != "!" && !self.only_tests_bits(name.text, parts) {
                    weight.steps = operators;
                }
                if words::joins_tests(name.text) {
                    let tests = parts.iter().filter(|(class, _)| !self.is_operation(*class));
                    weight.steps += tests.count();
                }
            }
            Kind::Field => {
                weight.words = 1;
                weight.uses_ours = name.ours;
            }
            Kind::Name if words::is_ordering(name.text) => {}
            Kind::Name | Kind::Lit if name.constant => {
                weight.words = 1;
                weight.names_ours = name.ours;
            }
            // Each other way for a pattern to take a value is another test.
            Kind::Other if name.text == "|" => {
                weight.words = parts.len().saturating_sub(1);
                weight.steps = weight.words;
            }
            Kind::Call => return self.weigh_call(parts, part),
            _ => {}
        }
        parts.iter().for_each(|it| weight.add(part(it)));
        match kind {
            Kind::Return => {
                weight.names_ours = false;
                weight.returns = !matches!(&parts[..], [(value, _)] if self.is_failure(*value));
            }
            Kind::Closure => {
                (weight.stays, weight.returns) = (false, false);
                if self.hands_on(parts) {
                    weight.steps -= 1;
                    weight.words -= 1;
                } else if self.picks_by_key(parts) {
                    weight.steps -= 1;
                }
            }
            Kind::Field | Kind::Propagate | Kind::Index => {
                let of = parts.first().map(|(of, _)| self.weight(*of));
                let of = of.unwrap_or_default();
                (weight.dangles, weight.guarded) = (of.dangles, of.guarded);
            }
            Kind::Loop => weight.stays = false,
            Kind::Assign | Kind::Block => weight.acts = true,
            Kind::Other if words::leaves_loop(name.text) => weight.stays = true,
            Kind::Op => {
                // What kind of value it is, is for the language to say.
                weight.names_ours &= !parts.iter().any(|(class, _)| self.is_typeof(*class));
                weight.stays |=
                    words::tells_apart(name.text) && matches!(&parts[..], [a, b] if a == b);
            }
            _ => {}
        }
        weight
    }

    /// What a class that only reads one part of one local says of that part:
    /// `registers.rip - registers.rip % PAGE` says of `registers.rip` what
    /// `at - at % PAGE` says of `at`.
    pub fn of_part(&mut self, class: Class) -> Option<Class> {
        let OfPart { says, part } = self.lift(class)?;
        part.map(|_| says)
    }

    fn lift(&mut self, class: Class) -> Option<OfPart> {
        if let Some(&known) = self.of_part.get(&class) {
            return known;
        }
        let lifted = if self.is_part(class) {
            Some(OfPart {
                says: self.local(0).class,
                part: Some(class),
            })
        } else {
            self.lift_parts(class)
        };
        self.of_part.insert(class, lifted);
        lifted
    }

    fn lift_parts(&mut self, class: Class) -> Option<OfPart> {
        let Saying { kind, name, parts } = self.classes[class.0].0.clone();
        let tests = kind == Kind::Branch && words::tests_pattern(name.text);
        let reads = matches!(
            kind,
            Kind::Call | Kind::Field | Kind::Index | Kind::Lit | Kind::Name | Kind::Op
        );
        if !reads && !tests {
            return None;
        }
        let mut read = None;
        let mut said = Vec::new();
        for (at, (of, locals)) in parts.into_iter().enumerate() {
            // The case reads nothing of what is around it.
            if tests && at > 0 && locals.is_empty() {
                said.push(Said {
                    class: of,
                    locals: Vec::new(),
                });
                continue;
            }
            // A method is no part of what it is called on.
            let method = kind == Kind::Call && at == 0;
            let OfPart { says, part } = match method {
                true => self.lift_parts(of)?,
                false => self.lift(of)?,
            };
            if read.is_some() && part.is_some() && read != part {
                return None;
            }
            read = read.or(part);
            said.push(Said {
                class: says,
                locals: locals.iter().map(|_| 0).take(1).collect(),
            });
        }
        let said = match kind {
            Kind::Op => self.operation(name.text, said),
            _ => self.say(kind, name, said),
        };
        Some(OfPart {
            says: said.class,
            part: read,
        })
    }

    /// Whether it is a member of a local, or of one of its members, or what
    /// a method that changes nothing gives for one.
    fn is_part(&self, class: Class) -> bool {
        let (Saying { kind, parts, .. }, _) = &self.classes[class.0];
        let [(of, _)] = &parts[..] else { return false };
        let (
            Saying {
                kind: inner, name, ..
            },
            _,
        ) = &self.classes[of.0];
        match kind {
            Kind::Field => self.is_bare(*of) || self.is_part(*of),
            Kind::Call => *inner == Kind::Field && !name.writes && self.is_part(*of),
            _ => false,
        }
    }

    /// Whether it is what `?` returns: `None`, or an `Err`.
    fn is_failure(&self, class: Class) -> bool {
        let (Saying { kind, name, parts }, _) = &self.classes[class.0];
        match kind {
            Kind::Name => matches!(name.text, "None" | "Err"),
            Kind::Call => parts
                .first()
                .is_some_and(|(callee, _)| self.is_failure(*callee)),
            _ => false,
        }
    }

    /// A call says what it is called on and with, and that it is made,
    /// unless what it calls adds nothing.
    fn weigh_call(
        &self,
        parts: &[(Class, Vec<usize>)],
        part: impl Fn(&(Class, Vec<usize>)) -> Weight,
    ) -> Weight {
        let mut weight = Weight::default();
        let Some((callee, arguments)) = parts.split_first() else {
            return weight;
        };
        let (Saying { kind, name, parts }, _) = &self.classes[callee.0.0];
        let named = matches!(kind, Kind::Name | Kind::Field);
        if !(named && words::adds_nothing(name.text)) {
            weight.words = 1;
            weight.steps = usize::from(*kind == Kind::Name || !arguments.is_empty());
            weight.uses_ours = named && name.ours;
        }
        match kind {
            Kind::Name => {}
            Kind::Field => {
                parts.iter().for_each(|it| weight.add(part(it)));
                let on = parts.first().map(|(of, _)| self.weight(*of));
                let on = on.unwrap_or_default();
                weight.dangles = match name.gives {
                    Some(Gives::Borrow) => on.makes || on.dangles,
                    Some(_) => false,
                    None if on.dangles => !words::copies(name.text),
                    None if on.guarded => words::lends(name.text),
                    // A method that a type does not declare is one of what
                    // it holds.
                    None => on.holds && !words::is_common(name.text),
                };
            }
            _ => weight.add(part(callee)),
        }
        arguments.iter().for_each(|it| weight.add(part(it)));
        let gives = name.gives.filter(|_| named);
        weight.guarded = gives == Some(Gives::Guard);
        weight.holds = weight.guarded || gives == Some(Gives::Holder);
        weight.makes = weight.holds || gives == Some(Gives::Value);
        weight
    }

    /// Whether a closure only hands what it is given on to one call, as the
    /// function's own name would.
    fn hands_on(&self, parts: &[(Class, Vec<usize>)]) -> bool {
        let Some(((body, given), parameters)) = parts.split_last() else {
            return false;
        };
        let (Saying { kind, parts, .. }, _) = &self.classes[body.0];
        let (Kind::Call, [(callee, _), arguments @ ..]) = (kind, &parts[..]) else {
            return false;
        };
        let on = self.classes[callee.0].0.parts.first();
        !parameters.is_empty()
            && !given.is_empty()
            && self.weight(*body).steps == 1
            && arguments
                .iter()
                .chain(on)
                .all(|(given, _)| self.is_bare(*given))
    }

    /// Whether a closure only says by which key to find a value or by which
    /// member to sort two: `|user| user.id == id`.
    fn picks_by_key(&self, parts: &[(Class, Vec<usize>)]) -> bool {
        let Some(((body, _), parameters)) = parts.split_last() else {
            return false;
        };
        let (Saying { kind, name, parts }, _) = &self.classes[body.0];
        let (Kind::Op, [a, b]) = (kind, &parts[..]) else {
            return false;
        };
        match parameters {
            [(_, its)] => {
                let given = |of: &Vec<usize>| !of.is_empty() && of != its;
                matches!(name.text, "==" | "===")
                    && (a.1 == *its && given(&b.1) || b.1 == *its && given(&a.1))
            }
            [_, _] => name.text == "-" && a.0 == b.0 && a.1 != b.1 && self.is_part(a.0),
            _ => false,
        }
    }

    fn is_typeof(&self, class: Class) -> bool {
        let (Saying { kind, name, .. }, _) = &self.classes[class.0];
        *kind == Kind::Other && name.text == "typeof"
    }

    /// Whether it only tests bits of a plain number: an operation on two
    /// operators that reads as one test. Which bits of a field of ours mean
    /// what is for its type to say.
    fn only_tests_bits(&self, operator: &str, parts: &[(Class, Vec<usize>)]) -> bool {
        let is_zero = |class: Class| {
            let (Saying { kind, name, .. }, _) = &self.classes[class.0];
            *kind == Kind::Lit && name.text == "0"
        };
        let masks = |class: Class| {
            let (Saying { kind, name, .. }, weight) = &self.classes[class.0];
            *kind == Kind::Op && name.text == "&" && !weight.uses_ours
        };
        words::compares(operator)
            && parts.iter().any(|(class, _)| is_zero(*class))
            && parts.iter().any(|(class, _)| masks(*class))
    }

    /// Whether `tests` are for the cases of one value: `it == A || it == B`.
    pub fn lists_cases(&self, operator: &str, tests: &[Said]) -> bool {
        let tests = self.chained(operator, tests.to_vec());
        let mut values = tests.iter().map(|test| self.compared(test));
        let first = values.next().flatten();
        first.is_some() && values.all(|value| value == first)
    }

    /// What `test` compares to a constant.
    fn compared(&self, test: &Said) -> Option<Said> {
        let (Saying { kind, name, .. }, _) = &self.classes[test.class.0];
        if *kind != Kind::Op || !words::compares(name.text) {
            return None;
        }
        let (mut values, constants): (Vec<_>, Vec<_>) = self
            .parts(test)
            .into_iter()
            .partition(|side| !side.locals.is_empty());
        values.pop().filter(|_| constants.len() == 1)
    }

    /// Whether it says nothing but a value that it does not read into.
    pub fn is_bare(&self, class: Class) -> bool {
        self.classes[class.0].0.kind == Kind::Local
    }

    /// Whether it is an operation, or the denial of one.
    fn is_operation(&self, class: Class) -> bool {
        let (Saying { kind, name, parts }, _) = &self.classes[class.0];
        match kind {
            Kind::Op if name.text == "!" => {
                parts.iter().all(|(class, _)| self.is_operation(*class))
            }
            Kind::Op => true,
            _ => words::tests_pattern(name.text),
        }
    }

    /// The parts of what was said.
    fn parts(&self, said: &Said) -> Vec<Said> {
        let (saying, _) = &self.classes[said.class.0];
        saying
            .parts
            .iter()
            .map(|(class, locals)| Said {
                class: *class,
                locals: locals.iter().map(|&at| said.locals[at]).collect(),
            })
            .collect()
    }

    /// An order that only what they say decides.
    fn order(&self, a: Class, b: Class) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let ((a, _), (b, _)) = (&self.classes[a.0], &self.classes[b.0]);
        let by_name = (a.kind.name(), a.name.text, a.parts.len());
        by_name
            .cmp(&(b.kind.name(), b.name.text, b.parts.len()))
            .then_with(|| {
                let pairs = a.parts.iter().zip(&b.parts);
                pairs.fold(Ordering::Equal, |order, ((a, _), (b, _))| {
                    order.then_with(|| self.order(*a, *b))
                })
            })
    }
}
