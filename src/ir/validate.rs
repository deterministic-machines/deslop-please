//! What a well-formed IR is: each def has a symbol of its own; every `in`,
//! `of` and module a def or a file names is a def of the right kind; every
//! def's file is one of the workspace's; and each node has the children its
//! kind says. A symbol a node or a type carries need not be a def: one
//! without is outside the workspace.

use std::collections::HashMap;

use super::{Def, DefKind, Kind, Node, Type, VERSION, Workspace};

/// Every way `workspace` breaks the rules, each a sentence; none if it keeps
/// them.
pub fn validate(workspace: &Workspace) -> Vec<String> {
    let mut problems = Vec::new();
    if workspace.version != VERSION {
        problems.push(format!(
            "version {} is not {VERSION}, the one this reader knows",
            workspace.version
        ));
    }
    let mut defs: HashMap<&str, &Def> = HashMap::new();
    for def in &workspace.defs {
        if defs.insert(&def.symbol, def).is_some() {
            problems.push(format!("two defs are `{}`", def.symbol));
        }
    }
    let files: HashMap<&str, ()> = workspace
        .files
        .iter()
        .map(|file| (file.path.as_str(), ()))
        .collect();
    let is = |symbol: &str, kinds: &[DefKind]| {
        defs.get(symbol)
            .is_some_and(|def| kinds.contains(&def.kind))
    };
    const MODULES: [DefKind; 2] = [DefKind::Package, DefKind::Module];
    for file in &workspace.files {
        if !is(&file.module, &MODULES) {
            problems.push(format!(
                "`{}` is in `{}`, which is no module",
                file.path, file.module
            ));
        }
        if let Some(body) = &file.body {
            check_node(body, &file.path, &mut problems);
        }
    }
    for def in &workspace.defs {
        let symbol = &def.symbol;
        check_column(def.line, def.column, symbol, &mut problems);
        match (&def.inside, def.kind) {
            (Some(inside), _) if !is(inside, &MODULES) => {
                problems.push(format!("`{symbol}` is in `{inside}`, which is no module"));
            }
            (None, DefKind::Package) => {}
            (None, _) => problems.push(format!("`{symbol}` is in no module")),
            _ => {}
        }
        if let Some(of) = &def.of
            && !is(of, &[DefKind::Type, DefKind::Variant])
        {
            problems.push(format!("`{symbol}` is of `{of}`, which is no type"));
        }
        if let Some(file) = &def.file
            && !files.contains_key(file.as_str())
        {
            problems.push(format!("`{symbol}` is written in `{file}`, no file of it"));
        }
        if def.kind == DefKind::Package && def.language.is_none() {
            problems.push(format!("package `{symbol}` has no language"));
        }
        let types = def
            .ty
            .iter()
            .chain(&def.implements)
            .chain(&def.bounds)
            .chain(def.params.iter().filter_map(|param| param.ty.as_ref()));
        for ty in types {
            check_type(ty, symbol, &mut problems);
        }
        let defaults = def.params.iter().filter_map(|param| param.default.as_ref());
        for node in def.annotations.iter().chain(defaults).chain(&def.body) {
            check_node(node, symbol, &mut problems);
        }
    }
    problems
}

/// The problems of `node`, in what `holder` names, and of every node in it.
fn check_node(node: &Node, holder: &str, problems: &mut Vec<String>) {
    check_column(node.line, node.column, holder, problems);
    let count = node.children.len();
    let fits = match node.kind {
        Kind::Local => count == 0,
        Kind::Field
        | Kind::Init
        | Kind::Ref
        | Kind::Address
        | Kind::Deref
        | Kind::Propagate
        | Kind::Await
        | Kind::View
        | Kind::Spread => count == 1,
        Kind::Index => (1..=4).contains(&count),
        Kind::Assign => (1..=2).contains(&count),
        Kind::Bind => {
            (1..=2).contains(&count)
                && node
                    .children
                    .last()
                    .is_some_and(|pattern| pattern.kind == Kind::Group)
        }
        Kind::Call => count >= 1,
        Kind::Let | Kind::Return => count <= 1,
        Kind::Branch | Kind::Loop | Kind::Closure => count >= 1,
        Kind::Name => node
            .children
            .iter()
            .all(|child| matches!(child.kind, Kind::Name | Kind::Other)),
        Kind::New => node.children.iter().all(|child| {
            matches!(child.kind, Kind::Init | Kind::Name)
                || (child.kind == Kind::Other && child.name() == "..")
        }),
        Kind::Block | Kind::Op | Kind::Other | Kind::Group | Kind::Lit => true,
    };
    if !fits {
        problems.push(format!(
            "in `{holder}`, a `{}` on line {} has {count} children",
            node.kind.name(),
            node.line
        ));
    }
    let named = matches!(
        node.kind,
        Kind::Name | Kind::Local | Kind::Lit | Kind::Field | Kind::New | Kind::Init | Kind::Let
    );
    if named && node.name.is_none() {
        problems.push(format!(
            "in `{holder}`, a `{}` on line {} has no name",
            node.kind.name(),
            node.line
        ));
    }
    if let Some(ty) = &node.ty {
        check_type(ty, holder, problems);
    }
    for child in &node.children {
        check_node(child, holder, problems);
    }
}

fn check_type(ty: &Type, holder: &str, problems: &mut Vec<String>) {
    for ty in ty.walk() {
        check_column(ty.line, ty.column, holder, problems);
        if let Some(query) = &ty.query {
            check_node(query, holder, problems);
        }
    }
}

fn check_column(line: u32, column: Option<u32>, holder: &str, problems: &mut Vec<String>) {
    if let Some(column) = column
        && (line == 0 || column == 0)
    {
        problems.push(format!(
            "in `{holder}`, invalid name position {line}:{column}"
        ));
    }
}
