//! Overloads: Java, Kotlin and C# functions of one name, written in one class,
//! or at the top of one package for one receiver. A name finds one of them;
//! a call then names the one that takes as many arguments as it gives, with
//! no regard to their types. When the count leaves more than one, or none,
//! or the name is used but not called (`Key::of`), it names none of them:
//! the types would choose, and a guess would be a wrong edge. The receiver
//! is still named, so what the code depends on is kept.

use std::collections::HashMap;

use crate::ir::DefKind;
use crate::language::Language;
use crate::tree::NodeId;
use crate::treesitter::lowered::{Decl, Lowered};

use super::Binder;

/// A function of a set of overloads, and how many arguments a call may
/// give it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Overload {
    entry: usize,
    least: usize,
    /// None when a parameter takes any number.
    most: Option<usize>,
}

impl Overload {
    pub(super) fn of(entry: usize, decl: &Decl) -> Overload {
        // `this`, a receiver or what an extension extends, is no argument.
        let params = decl.def.params.iter().filter(|param| param.name != "this");
        let given = params.clone().count();
        let required = params.filter(|param| param.default.is_none()).count();
        if decl.variadic {
            Overload {
                entry,
                least: required.saturating_sub(1),
                most: None,
            }
        } else {
            Overload {
                entry,
                least: required,
                most: Some(given),
            }
        }
    }

    pub(super) fn takes(self, args: usize) -> bool {
        self.least <= args && self.most.is_none_or(|most| args <= most)
    }
}

impl Binder {
    /// The overloads of every Java, Kotlin and C# function that has any.
    pub(super) fn add_overloads(&mut self, files: &[Lowered]) {
        // Extensions of different types are different functions, not
        // overloads of one: `String.twice()` and `Int.twice()`.
        let extended: HashMap<usize, (Option<usize>, &str)> = self
            .module_extensions
            .values()
            .flat_map(HashMap::values)
            .flatten()
            .map(|ext| (ext.entry, (ext.receiver, ext.extended.as_str())))
            .collect();
        type Key<'a> = (
            NodeId,
            Option<usize>,
            String,
            Option<(Option<usize>, &'a str)>,
        );
        let mut sets: HashMap<Key, Vec<Overload>> = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            if !matches!(
                file.language,
                Language::Java | Language::Kotlin | Language::CSharp
            ) {
                continue;
            }
            for (at, decl) in file.decls.iter().enumerate() {
                if decl.def.kind != DefKind::Function {
                    continue;
                }
                let entry = self.files[index].decls[at];
                let found = &self.entries[entry];
                // Another part of a `partial` method is no overload of it.
                if found.decl != Some((index, at)) {
                    continue;
                }
                let key = (
                    found.owner,
                    found.parent,
                    decl.name.clone(),
                    extended.get(&entry).copied(),
                );
                sets.entry(key).or_default().push(Overload::of(entry, decl));
            }
        }
        for set in sets.into_values().filter(|set| set.len() > 1) {
            for overload in &set {
                self.overloads.insert(overload.entry, set.clone());
            }
        }
    }

    /// `entry` and its overloads, or none when it has none.
    pub(super) fn overloads_of(&self, entry: usize) -> impl Iterator<Item = usize> + '_ {
        let set = self.overloads.get(&entry).into_iter().flatten();
        set.map(|overload| overload.entry)
    }

    /// The function a use of `entry` names: `entry` when it has no
    /// overloads, else the only one of them a call of `args` arguments can
    /// call.
    pub(super) fn overload(&self, entry: usize, args: Option<usize>) -> Option<usize> {
        let Some(set) = self.overloads.get(&entry) else {
            return Some(entry);
        };
        let mut takers = set
            .iter()
            .filter(|overload| args.is_some_and(|args| overload.takes(args)));
        match (takers.next(), takers.next()) {
            (Some(only), None) => Some(only.entry),
            _ => None,
        }
    }
}
