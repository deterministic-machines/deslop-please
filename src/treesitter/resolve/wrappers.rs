//! Forwarder and accessor detection.
//!
//! A forwarder only calls one other workspace function, passing its parameters
//! on (`fn push(&mut self, x: T) { self.inner.push(x) }`). An accessor is an
//! inherent method that takes `self`, computes nothing, and only hands out or
//! overwrites fields of its own type (`fn items(&self) -> &[u32] { &self.items }`).
//!
//! Forwarder chains are kept acyclic: a function is only recorded as a
//! forwarder when following existing forwarders from its target cannot lead
//! back to it.

use crate::model::{ItemId, ItemKind, Wrapper};
use crate::treesitter::summary::{CalleeExpr, FileSummary, TypeExpr};

use super::Resolver;

/// Single-argument holder wrappers peeled off a field's declared type when
/// checking that an accessor's signature writes it.
const HOLDERS: [&str; 8] = [
    "Option", "Cell", "RefCell", "Rc", "Arc", "Box", "Mutex", "RwLock",
];

impl Resolver {
    /// Pass 3c: classify wrapper functions, then relax `copies` on calls of
    /// accessors that only lend data to read.
    pub(super) fn detect_wrappers(&mut self, summaries: &[FileSummary]) {
        self.detect_forwarders(summaries);
        self.detect_accessors(summaries);
        self.propagate_accessor_reads();
    }

    fn detect_forwarders(&mut self, summaries: &[FileSummary]) {
        for (index, summary) in summaries.iter().enumerate() {
            for decl in &summary.decls {
                if decl.kind != ItemKind::Function {
                    continue;
                }
                let Some(item) = self.item_of(index, decl.local_id) else {
                    continue;
                };
                if self.items[item.index()].trait_impl {
                    continue;
                }
                let Some(body) = &decl.body_summary else {
                    continue;
                };
                let Some(candidate) = &body.forwarding_candidate else {
                    continue;
                };
                let module = self.scope_of(index, &decl.scope);
                let Some(target) =
                    self.forward_target(module, index, decl, item, &candidate.callee)
                else {
                    continue;
                };
                if self.items[target.index()].kind == ItemKind::Function {
                    self.items[item.index()].works = false;
                }
                if target == item || self.items[target.index()].kind != ItemKind::Function {
                    continue;
                }
                let Some(fields) = self.forward_fields(item, &candidate.self_fields) else {
                    continue;
                };
                if self.forwarder_reaches(target, item) {
                    continue;
                }
                self.wrappers
                    .insert(item, Wrapper::Forwarder { target, fields });
            }
        }
    }

    fn forward_target(
        &self,
        module: crate::model::NodeId,
        index: usize,
        decl: &crate::treesitter::summary::ItemDecl,
        item: ItemId,
        callee: &CalleeExpr,
    ) -> Option<ItemId> {
        let env = self.local_env(index, decl, item);
        match callee {
            CalleeExpr::Path(segments) => self.resolve_path_in_env(module, &env, segments),
            CalleeExpr::Method { receiver, method } => {
                let crate::treesitter::resolve::local_types::ReceiverTarget::Type(ty) =
                    self.eval_receiver(module, &env, receiver)?
                else {
                    return None;
                };
                self.type_methods
                    .get(&ty)
                    .and_then(|members| members.get(method))
                    .copied()
            }
        }
    }

    fn forward_fields(&self, item: ItemId, names: &[String]) -> Option<Vec<ItemId>> {
        if names.is_empty() {
            return Some(Vec::new());
        }
        let mut current = self.items[item.index()].parent?;
        if self.items[current.index()].kind != ItemKind::Type {
            return None;
        }
        let mut out = Vec::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            let field = *self.type_fields.get(&current)?.get(name)?;
            out.push(field);
            if index + 1 < names.len() {
                current = *self.field_types.get(&field)?;
            }
        }
        Some(out)
    }

    /// Whether following forwarders from `from` reaches `to`.
    fn forwarder_reaches(&self, from: ItemId, to: ItemId) -> bool {
        let mut at = from;
        for _ in 0..self.items.len() {
            if at == to {
                return true;
            }
            match self.wrappers.get(&at) {
                Some(Wrapper::Forwarder { target, .. }) => at = *target,
                _ => return false,
            }
        }
        false
    }

    fn detect_accessors(&mut self, summaries: &[FileSummary]) {
        for (index, summary) in summaries.iter().enumerate() {
            for decl in &summary.decls {
                if decl.kind != ItemKind::Function || !decl.takes_self {
                    continue;
                }
                let Some(item) = self.item_of(index, decl.local_id) else {
                    continue;
                };
                if self.items[item.index()].trait_impl || self.wrappers.contains_key(&item) {
                    continue;
                }
                let Some(body) = &decl.body_summary else {
                    continue;
                };
                if body.computes {
                    continue;
                }
                let Some(candidate) = &body.accessor_candidate else {
                    continue;
                };
                if candidate.ops.is_empty() {
                    continue;
                }
                let Some(parent) = self.items[item.index()].parent else {
                    continue;
                };
                if self.items[parent.index()].kind != ItemKind::Type {
                    continue;
                }
                let mut lent: Vec<ItemId> = Vec::new();
                let mut copied: Vec<ItemId> = Vec::new();
                let mut any_write = false;
                let mut valid = true;
                for op in &candidate.ops {
                    let Some(&field) = self
                        .type_fields
                        .get(&parent)
                        .and_then(|fields| fields.get(&op.field_name))
                    else {
                        valid = false;
                        break;
                    };
                    if !self.accessor_type_mentioned(decl, field, summary.language) {
                        valid = false;
                        break;
                    }
                    any_write |= op.is_write;
                    let implicit_object_ref = self
                        .field_type_exprs
                        .get(&field)
                        .is_some_and(|ty| is_reference_field(summary.language, ty));
                    let lent_op = op.is_lent_or_written
                        || (op.is_shared_borrow
                            && !self.field_copies(
                                field,
                                crate::treesitter::summary::AccessMode::SharedBorrow,
                            ));
                    if candidate.takes_self_by_value || candidate.returns_copies {
                        if !lent.contains(&field) && !copied.contains(&field) {
                            copied.push(field);
                        }
                    } else if lent_op || implicit_object_ref {
                        if !lent.contains(&field) {
                            lent.push(field);
                        }
                        if let Some(position) = copied.iter().position(|&other| other == field) {
                            copied.remove(position);
                        }
                    } else if !lent.contains(&field) && !copied.contains(&field) {
                        copied.push(field);
                    }
                }
                if !valid || (lent.is_empty() && copied.is_empty()) {
                    continue;
                }
                let to_read = decl.self_is_shared_ref
                    && !any_write
                    && !candidate.lends_to_write
                    && (summary.language == crate::model::Language::Rust || lent.is_empty());
                self.wrappers.insert(
                    item,
                    Wrapper::Accessor {
                        lent,
                        copied,
                        to_read,
                    },
                );
            }
        }
    }

    /// Whether the method's signature writes the field's declared type, after
    /// peeling holders and allowing what a getter may hand out instead: the
    /// type itself, `[T]` for `Vec<T>`, or what a `String`-like type hands out.
    /// A field with no type annotation always passes, as in an untyped file.
    fn accessor_type_mentioned(
        &self,
        decl: &crate::treesitter::summary::ItemDecl,
        field: ItemId,
        language: crate::model::Language,
    ) -> bool {
        let Some(ty) = self.field_type_exprs.get(&field) else {
            return true;
        };
        let Some(signature) = &decl.signature else {
            return false;
        };
        if language.objects_passed_by_ref()
            && signature.return_type.is_none()
            && signature.params.iter().all(|param| param.name == "self")
        {
            return true;
        }
        let written: Vec<&TypeExpr> = signature
            .params
            .iter()
            .filter_map(|param| param.ty.as_ref())
            .chain(signature.return_type.as_ref())
            .collect();
        let peeled = peel_accessor_holder(ty);
        written.iter().any(|candidate| mentions(candidate, peeled)) || hands_out(&written, peeled)
    }

    fn propagate_accessor_reads(&mut self) {
        for index in 0..self.references.len() {
            let mut item = self.references[index].item;
            for _ in 0..256 {
                match self.wrappers.get(&item) {
                    Some(Wrapper::Forwarder { target, .. }) => item = *target,
                    _ => break,
                }
            }
            let copies = match self.wrappers.get(&item) {
                Some(Wrapper::Accessor {
                    lent,
                    to_read: true,
                    ..
                }) if !lent.is_empty() => Some(self.fields_copy(lent, self.accesses[index])),
                _ => None,
            };
            if let Some(copies) = copies {
                self.references[index].copies = copies;
            }
        }
    }

    /// Conservatively mark fields that syntax-only resolution cannot prove are
    /// kept inside their type so `field-leak` does not emit false positives:
    /// 1. Public/exported fields in Rust and Go (explicitly exposed by visibility).
    /// 2. Any field whose name appears in an unresolved outsider member access
    ///    within its visibility scope, or whose exposing wrapper name appears
    ///    in an unresolved outsider call/access.
    pub(super) fn mark_escaping_fields(&mut self, summaries: &[FileSummary]) {
        use std::collections::HashMap;

        // Map each field to the bare names of wrappers that expose it
        // (including forwarders that relay into an accessor or another forwarder).
        let mut field_wrappers: HashMap<ItemId, Vec<String>> = HashMap::new();
        for &wrapper_item in self.wrappers.keys() {
            let bare = self.items[wrapper_item.index()]
                .name
                .rsplit("::")
                .next()
                .unwrap_or("")
                .to_owned();
            if bare.is_empty() {
                continue;
            }
            let mut at = wrapper_item;
            for _ in 0..256 {
                match self.wrappers.get(&at) {
                    Some(Wrapper::Forwarder { target, fields }) => {
                        for &field in fields {
                            field_wrappers.entry(field).or_default().push(bare.clone());
                        }
                        at = *target;
                    }
                    Some(Wrapper::Accessor { lent, copied, .. }) => {
                        for &field in lent.iter().chain(copied.iter()) {
                            field_wrappers.entry(field).or_default().push(bare.clone());
                        }
                        break;
                    }
                    None => break,
                }
            }
        }

        let mut unresolved_by_name: HashMap<&str, Vec<&super::UnresolvedMember>> = HashMap::new();
        for unresolved in &self.unresolved_members {
            unresolved_by_name
                .entry(unresolved.member.as_str())
                .or_default()
                .push(unresolved);
        }

        for (index, summary) in summaries.iter().enumerate() {
            for decl in &summary.decls {
                if decl.kind != ItemKind::Field {
                    continue;
                }
                let Some(field) = self.item_of(index, decl.local_id) else {
                    continue;
                };
                if self.items[field.index()].holds_nothing {
                    continue;
                }
                let Some(owner_type) = self.items[field.index()]
                    .parent
                    .filter(|&p| self.items[p.index()].kind == ItemKind::Type)
                else {
                    continue;
                };
                // 1. Exported/public fields in languages with compiler-enforced
                // field visibility (Rust `pub*`, Go capitalized) cannot be
                // proven kept by syntax alone.
                if matches!(
                    summary.language,
                    crate::model::Language::Rust | crate::model::Language::Go
                ) && decl.is_exported
                {
                    self.items[field.index()].may_escape = true;
                    continue;
                }
                let field_owner = self.items[field.index()].owner;
                let field_package = self.tree.package_of(field_owner);
                // 2. Unresolved direct outsider field access `.field` in scope.
                let direct_unresolved =
                    unresolved_by_name
                        .get(decl.name.as_str())
                        .is_some_and(|sites| {
                            sites.iter().any(|site| {
                                !site.is_call
                                    && site.holder_type != Some(owner_type)
                                    && match summary.language {
                                        crate::model::Language::Rust => {
                                            self.is_ancestor(field_owner, site.from)
                                        }
                                        crate::model::Language::Go => {
                                            self.tree.package_of(site.from) == field_package
                                        }
                                        crate::model::Language::TypeScript
                                        | crate::model::Language::Python => true,
                                    }
                            })
                        });
                if direct_unresolved {
                    self.items[field.index()].may_escape = true;
                    continue;
                }
                // 3. Unresolved outsider access to a wrapper exposing this field.
                let wrapper_unresolved = field_wrappers.get(&field).is_some_and(|wrapper_names| {
                    wrapper_names.iter().any(|wname| {
                        unresolved_by_name.get(wname.as_str()).is_some_and(|sites| {
                            sites
                                .iter()
                                .any(|site| site.holder_type != Some(owner_type))
                        })
                    })
                });
                if wrapper_unresolved {
                    self.items[field.index()].may_escape = true;
                }
            }
        }
    }
}

/// Whether a written type is `target`, or holds it.
fn mentions(written: &TypeExpr, target: &TypeExpr) -> bool {
    if written.path == target.path
        && written.args.len() == target.args.len()
        && written
            .args
            .iter()
            .zip(&target.args)
            .all(|(written, target)| mentions(written, target))
    {
        return true;
    }
    written
        .args
        .iter()
        .any(|argument| mentions(argument, target))
}

/// Whether a getter may hand out the peeled field type in another form:
/// `[T]` for `Vec<T>`, and what a `String`-like type or an atomic hands out.
fn hands_out(written: &[&TypeExpr], peeled: &TypeExpr) -> bool {
    let handled = match peeled.path.last().map(String::as_str) {
        Some("Vec") if peeled.args.len() == 1 => Some(Handed::Array(&peeled.args[0])),
        Some(name) => HANDED_OUT
            .iter()
            .find(|(from, _)| *from == name)
            .map(|(_, to)| Handed::Name(to)),
        None => None,
    };
    let Some(handled) = handled else {
        return false;
    };
    written.iter().any(|candidate| match handled {
        Handed::Array(element) => mentions_array(candidate, element),
        Handed::Name(name) => mentions_name(candidate, name),
    })
}

enum Handed<'a> {
    Array(&'a TypeExpr),
    Name(&'a str),
}

/// Whether a written type is the array `element` writes, or holds it.
fn mentions_array(written: &TypeExpr, element: &TypeExpr) -> bool {
    (written.path.is_empty() && written.args.len() == 1 && mentions(&written.args[0], element))
        || written
            .args
            .iter()
            .any(|argument| mentions_array(argument, element))
}

/// Whether a written type names `name` somewhere.
fn mentions_name(written: &TypeExpr, name: &str) -> bool {
    written.path.last().is_some_and(|segment| segment == name)
        || written
            .args
            .iter()
            .any(|argument| mentions_name(argument, name))
}

/// Types and what a getter of one may hand out instead: what it dereferences
/// to, or the value an atomic holds.
const HANDED_OUT: [(&str, &str); 15] = [
    ("String", "str"),
    ("PathBuf", "Path"),
    ("OsString", "OsStr"),
    ("CString", "CStr"),
    ("AtomicBool", "bool"),
    ("AtomicI8", "i8"),
    ("AtomicI16", "i16"),
    ("AtomicI32", "i32"),
    ("AtomicI64", "i64"),
    ("AtomicIsize", "isize"),
    ("AtomicU8", "u8"),
    ("AtomicU16", "u16"),
    ("AtomicU32", "u32"),
    ("AtomicU64", "u64"),
    ("AtomicUsize", "usize"),
];

/// Whether returning a field of type `ty` in `language` hands out a mutable
/// reference to the field's backing state rather than a value copy.
fn is_reference_field(language: crate::model::Language, ty: &TypeExpr) -> bool {
    match language {
        crate::model::Language::Rust => false,
        crate::model::Language::TypeScript | crate::model::Language::Python => {
            !super::local_types::is_plain_data(ty)
        }
        crate::model::Language::Go => {
            ty.is_mut_ref
                || matches!(
                    ty.path.last().map(String::as_str),
                    Some("slice" | "Map" | "chan")
                )
        }
    }
}

fn peel_accessor_holder(ty: &TypeExpr) -> &TypeExpr {
    let mut current = ty;
    loop {
        let Some(name) = current.path.last().map(String::as_str) else {
            return current;
        };
        if HOLDERS.contains(&name) && current.args.len() == 1 {
            current = &current.args[0];
        } else {
            return current;
        }
    }
}
