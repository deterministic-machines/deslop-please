//! Tests of each language's rules on the IR the Tree-sitter producer writes
//! of small workspaces: what a body says of its def, what a use does with
//! what it names, and what a member is read from.

mod go;
mod python;
mod rust;
mod swift;
mod typescript;

use super::{Access, Body, Receiver, access, body, is_callee, receiver, walk};
use crate::analysis::tests::workspace;
use crate::analysis::{Language, analyze};
use crate::ir::{Def, DefKind, Kind, Node, Workspace};

/// The def its module writes as `name`.
fn def<'w>(workspace: &'w Workspace, name: &str) -> &'w Def {
    workspace
        .defs
        .iter()
        .find(|def| def.name == name)
        .unwrap_or_else(|| {
            let names: Vec<&str> = workspace.defs.iter().map(|def| def.name.as_str()).collect();
            panic!("no def `{name}` among {names:?}")
        })
}

/// What the body of the function written as `name` says of it.
fn body_of<'w>(workspace: &'w Workspace, language: Language, name: &str) -> Body<'w> {
    let function = workspace
        .defs
        .iter()
        .find(|def| def.name == name && def.kind == DefKind::Function)
        .unwrap_or_else(|| {
            let names: Vec<&str> = workspace.defs.iter().map(|def| def.name.as_str()).collect();
            panic!("no function `{name}` among {names:?}")
        });
    body(Some(language), function)
}

/// A use of a member: what it does with the member, what the member is read
/// from, and whether it is called.
struct Use<'w> {
    access: Access,
    result: Option<Access>,
    receiver: Receiver<'w>,
    called: bool,
}

/// Every use of a member named `member` in the code of every def, in the
/// order the defs and their code are written.
fn uses<'w>(workspace: &'w Workspace, language: Language, member: &str) -> Vec<Use<'w>> {
    let mut found = Vec::new();
    for def in &workspace.defs {
        let code = def.annotations.iter().chain(&def.body);
        for root in code {
            walk(root, &mut |node: &'w Node, above: &[&'w Node]| {
                if !matches!(node.kind, Kind::Field | Kind::Init) || node.name() != member {
                    return;
                }
                let from = match node.kind {
                    Kind::Field => node.children.first(),
                    _ => None,
                };
                found.push(Use {
                    access: access(Some(language), node, above),
                    result: super::result_access(Some(language), node, above),
                    receiver: from.map_or(Receiver::Unknown, |value| receiver(Some(def), value)),
                    called: is_callee(node, above),
                });
            });
        }
    }
    found
}

/// What each use of `member`, called or not as `called` says, does with it.
fn modes(workspace: &Workspace, language: Language, member: &str, called: bool) -> Vec<Access> {
    uses(workspace, language, member)
        .into_iter()
        .filter(|found| found.called == called)
        .map(|found| found.access)
        .collect()
}

/// The names of the fields of a chain, outermost first.
fn field_names(fields: &[&Node]) -> Vec<String> {
    fields.iter().map(|field| field.name().to_owned()).collect()
}

/// The same bodies give the same answers in each language.
fn check_wrapper_bodies(workspace: &Workspace, language: Language, prefix: &str) {
    let find = |name| body_of(workspace, language, &format!("{prefix}{name}"));
    for name in ["forward", "forward_self"] {
        let body = find(name);
        assert!(body.computes, "{name} calls a helper");
        assert!(body.forwarding.is_some(), "{name}");
        assert!(body.accessor.is_none(), "{name}");
    }
    let get = find("get");
    assert!(!get.computes);
    let get = get.accessor.expect("the local does not change the read");
    assert_eq!(get.ops.len(), 1);
    assert!(!get.ops["item"].write);
    assert!(!get.ops["item"].lent);

    let set = find("set");
    assert!(!set.computes);
    let set = set.accessor.expect("storing a parameter is a write");
    assert_eq!(set.ops.len(), 1);
    assert!(set.ops["item"].write);
    assert!(set.ops["item"].lent);

    for name in ["reset", "peek"] {
        let body = find(name);
        assert!(!body.computes, "{name}");
        assert!(body.accessor.is_none(), "{name}");
    }
    assert!(find("nested").computes, "the closure computes");
}
