//! Overloads: Java and Kotlin functions of one name, written in one class,
//! or at the top of one package for one receiver. A name finds one of them;
//! a call then names the one that takes as many arguments as it gives, with
//! no regard to their types. When the count leaves more than one, the call
//! keeps the one the name found if it is among them, else the last written,
//! as the name would.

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
    fn of(entry: usize, decl: &Decl) -> Overload {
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

    fn takes(self, args: usize) -> bool {
        self.least <= args && self.most.is_none_or(|most| args <= most)
    }
}

impl Binder {
    /// The overloads of every Java and Kotlin function that has any.
    pub(super) fn add_overloads(&mut self, files: &[Lowered]) {
        type Key = (NodeId, Option<usize>, String, Option<usize>);
        let mut sets: HashMap<Key, Vec<Overload>> = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            if !matches!(file.language, Language::Java | Language::Kotlin) {
                continue;
            }
            for (at, decl) in file.decls.iter().enumerate() {
                if decl.def.kind != DefKind::Function {
                    continue;
                }
                let entry = self.files[index].decls[at];
                let found = &self.entries[entry];
                let key = (
                    found.owner,
                    found.parent,
                    decl.name.clone(),
                    self.extensions.get(&entry).copied(),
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

    /// The overload of `entry` a call of `args` arguments names.
    pub(super) fn overload(&self, entry: usize, args: Option<usize>) -> usize {
        let (Some(args), Some(set)) = (args, self.overloads.get(&entry)) else {
            return entry;
        };
        if set
            .iter()
            .any(|overload| overload.entry == entry && overload.takes(args))
        {
            return entry;
        }
        set.iter()
            .rev()
            .find(|overload| overload.takes(args))
            .map_or(entry, |overload| overload.entry)
    }
}
