//! Which fields code outside their type may reach without the analysis
//! seeing it, so that `field-leak` does not count them as kept:
//!
//! 1. a field the language lets outsiders name (Rust `pub`, Go capitalized,
//!    Java `public` or `protected`, Kotlin neither `private` nor `internal`),
//! 2. a field whose name an access names that no producer placed, written
//!    where the field can be seen from, and
//! 3. a field a wrapper hands out, whose wrapper's name such an access names.
//!
//! An access no producer placed is a `Field` node with no symbol of the
//! workspace: why a producer never drops a node it cannot resolve.

use std::collections::HashMap;

use super::code::{Code, Unresolved};
use super::{ItemId, ItemKind, Language, Program, Wrapper};

pub(super) fn mark(program: &mut Program, code: &Code<'_>) {
    let unresolved = code.unresolved(program);
    // C++ member names are independent of identically named members in other frontends.
    let mut by_name: HashMap<(bool, &str), Vec<&Unresolved<'_>>> = HashMap::new();
    for site in &unresolved {
        let cpp = program.tree.node(site.from).language == Some(Language::Cpp);
        by_name.entry((cpp, site.member)).or_default().push(site);
    }
    let field_wrappers = field_wrappers(program);
    for index in 0..program.items.len() {
        let field = ItemId::new(index);
        let item = &program.items[index];
        if item.kind != ItemKind::Field || item.holds_nothing {
            continue;
        }
        let Some(owner_type) = item
            .parent
            .filter(|&parent| program.items[parent.index()].kind == ItemKind::Type)
        else {
            continue;
        };
        let language = program.tree.node(item.owner).language;
        let cpp = language == Some(Language::Cpp);
        let def = code.index.def(field);
        let bare = bare(&item.name);
        let escapes = (matches!(
            language,
            Some(
                Language::Cpp
                    | Language::Rust
                    | Language::Go
                    | Language::Swift
                    | Language::Java
                    | Language::Kotlin,
            )
        ) && def.exported)
            || by_name.get(&(cpp, bare)).is_some_and(|sites| {
                sites.iter().any(|site| {
                    !site.is_call
                        && site.holder_type != Some(owner_type)
                        && seen_from(program, field, site, language)
                })
            })
            || field_wrappers.get(&field).is_some_and(|names| {
                names.iter().any(|name| {
                    by_name.get(&(cpp, name.as_str())).is_some_and(|sites| {
                        sites
                            .iter()
                            .any(|site| site.holder_type != Some(owner_type))
                    })
                })
            });
        program.items[index].may_escape = escapes;
    }
}

/// Whether code at `site` can see `field`: inside its module in Rust, inside
/// its package in Go, Java and Kotlin, inside its file in Swift
/// (`private`/`fileprivate`), anywhere in TypeScript and Python. A Java or
/// Kotlin package is the build module, which holds every place a field that is
/// package-private, `internal` or `private` can be named.
fn seen_from(
    program: &Program,
    field: ItemId,
    site: &Unresolved<'_>,
    language: Option<Language>,
) -> bool {
    let item = &program.items[field.index()];
    let owner = item.owner;
    let tree = &program.tree;
    match language {
        Some(Language::Rust) => tree.is_within(site.from, owner),
        Some(Language::Go | Language::Java | Language::Kotlin) => {
            tree.package_of(site.from) == tree.package_of(owner)
        }
        Some(Language::Swift) => match (item.file, site.file) {
            (Some(field_file), Some(site_file)) => field_file == site_file,
            _ => tree.package_of(site.from) == tree.package_of(owner),
        },
        Some(Language::Cpp | Language::TypeScript | Language::Python) | None => true,
    }
}

/// `items` for `RunQueue::items`.
fn bare(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// The bare names of the wrappers that hand each field out, forwarders that
/// relay to an accessor or another forwarder too.
fn field_wrappers(program: &Program) -> HashMap<ItemId, Vec<String>> {
    let mut field_wrappers: HashMap<ItemId, Vec<String>> = HashMap::new();
    for &wrapper in program.wrappers.keys() {
        let name = bare(&program.items[wrapper.index()].name);
        if name.is_empty() {
            continue;
        }
        let mut at = wrapper;
        for _ in 0..256 {
            match program.wrappers.get(&at) {
                Some(Wrapper::Forwarder { target, fields }) => {
                    for &field in fields {
                        field_wrappers
                            .entry(field)
                            .or_default()
                            .push(name.to_owned());
                    }
                    at = *target;
                }
                Some(Wrapper::Accessor { lent, copied, .. }) => {
                    for &field in lent.iter().chain(copied) {
                        field_wrappers
                            .entry(field)
                            .or_default()
                            .push(name.to_owned());
                    }
                    break;
                }
                None => break,
            }
        }
    }
    field_wrappers
}
