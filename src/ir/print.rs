//! The indented notation `docs/ir.md` writes its examples in: one line for a
//! file, a def or a node, each node under what holds it. It is for reading,
//! in tests; nothing reads it back.

use std::fmt::Write;

use super::{Def, File, Node, Type, Workspace};

/// `workspace` in the notation.
pub fn print(workspace: &Workspace) -> String {
    let mut out = format!(
        "version {}  producer {}\n",
        workspace.version, workspace.producer
    );
    for file in &workspace.files {
        print_file(&mut out, file);
    }
    for def in &workspace.defs {
        print_def(&mut out, def);
    }
    out
}

fn print_file(out: &mut String, file: &File) {
    let _ = write!(
        out,
        "file {}  module={}  lines={}",
        file.path, file.module, file.lines
    );
    flag(out, file.test, "test");
    flag(out, file.bench, "bench");
    for glob in &file.globs {
        let _ = write!(out, "  glob={glob}");
    }
    out.push('\n');
    if let Some(body) = &file.body {
        print_node(out, body, 1);
    }
}

fn print_def(out: &mut String, def: &Def) {
    let _ = write!(out, "def {}  {}", def.symbol, def.kind.name());
    let _ = write!(out, "  name={}", def.name);
    for (key, value) in [("in", &def.inside), ("of", &def.of)] {
        if let Some(value) = value {
            let _ = write!(out, "  {key}={value}");
        }
    }
    if let Some(file) = &def.file {
        let _ = write!(out, "  at={file}:{}", def.line);
    }
    if let Some(language) = &def.language {
        let _ = write!(out, "  language={language}");
    }
    flag(out, def.test, "test");
    flag(out, def.exported, "exported");
    flag(out, def.constructor, "constructor");
    out.push('\n');
    let indent = "  ";
    if let Some(implements) = &def.implements {
        let _ = writeln!(out, "{indent}implements {}", typed(implements));
    }
    if let Some(ty) = &def.ty {
        let _ = writeln!(out, "{indent}type {}", typed(ty));
    }
    for param in &def.params {
        let ty = param.ty.as_ref().map(typed).unwrap_or_default();
        let _ = write!(out, "{indent}param {}: {ty}", param.name);
        flag(out, param.receiver, "receiver");
        out.push('\n');
        if let Some(default) = &param.default {
            let _ = writeln!(out, "{indent}  default");
            print_node(out, default, 3);
        }
    }
    for bound in &def.bounds {
        let _ = writeln!(out, "{indent}bound {}", typed(bound));
    }
    for annotation in &def.annotations {
        let _ = writeln!(out, "{indent}annotation");
        print_node(out, annotation, 2);
    }
    if let Some(body) = &def.body {
        print_node(out, body, 1);
    }
}

fn print_node(out: &mut String, node: &Node, depth: usize) {
    let _ = write!(out, "{}{}", "  ".repeat(depth), node.kind.name());
    if let Some(name) = &node.name {
        let _ = write!(out, " {name}");
    }
    if let Some(symbol) = &node.symbol {
        let _ = write!(out, " → {symbol}");
    }
    if let Some(ty) = &node.ty {
        let _ = write!(out, ": {}", typed(ty));
    }
    let _ = writeln!(out, "  @{}", node.line);
    for child in &node.children {
        print_node(out, child, depth + 1);
    }
}

/// `Option<Arc<Queue → p::Queue>>`.
pub(super) fn typed(ty: &Type) -> String {
    let mut out = ty.name.clone();
    if let Some(symbol) = &ty.symbol {
        let _ = write!(out, " → {symbol}");
    }
    if !ty.args.is_empty() {
        let args: Vec<String> = ty.args.iter().map(typed).collect();
        let _ = write!(out, "<{}>", args.join(", "));
    }
    out
}

fn flag(out: &mut String, set: bool, name: &str) {
    if set {
        let _ = write!(out, "  {name}");
    }
}
