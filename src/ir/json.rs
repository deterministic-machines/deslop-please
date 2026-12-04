//! The encoding: JSON Lines. The first line is the header, then one line for
//! each file and one for each def, in order:
//!
//! ```text
//! {"version":0,"producer":"deslop-please"}
//! {"file":{"path":"src/lib.rs","lines":12,"module":"p"}}
//! {"def":{"symbol":"p::f","kind":"function","name":"f","in":"p",…}}
//! ```
//!
//! A field that is empty, false or absent is left out. Nothing else in the
//! crate knows how a file is written, so another encoding replaces only
//! this module.

use serde_json::{Map, Value, json};

use super::{
    Def, DefKind, File, Form, Kind, Node, Param, Passing, Qualifier, Sharing, Type, Workspace,
};

/// The most brackets a line nests in. A node with children is two of them,
/// so this is code about four thousand deep: past what anyone writes, and a
/// third of what the lints can follow down on a thread's own stack.
const MOST_NESTED: usize = 8_192;

/// The room reading and writing get: twice what the deepest line takes in a
/// debug build. Both go a level deeper for each bracket, and a thread's own
/// stack is spent a few hundred nodes down.
const ROOM: usize = 64 << 20;

/// Runs `work` on a thread with [`ROOM`] to go deep in.
fn with_room<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(ROOM)
            .spawn_scoped(scope, work)
            .expect("a thread to read or write on")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// `workspace` as the text of a file.
pub fn write(workspace: &Workspace) -> String {
    with_room(|| {
        let header = json!({"version": workspace.version, "producer": workspace.producer});
        let mut out = header.to_string();
        out.push('\n');
        for file in &workspace.files {
            out.push_str(&json!({"file": file_value(file)}).to_string());
            out.push('\n');
        }
        for def in &workspace.defs {
            out.push_str(&json!({"def": def_value(def)}).to_string());
            out.push('\n');
        }
        out
    })
}

/// How many brackets deep `line` nests, outside its strings.
fn nesting(line: &str) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    let (mut quoted, mut escaped) = (false, false);
    for byte in line.bytes() {
        if quoted {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match byte {
            b'"' => quoted = true,
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// The value one line holds, as deep as [`MOST_NESTED`] lets its code nest.
fn parse(line: &str) -> Result<Value, String> {
    let depth = nesting(line);
    if depth > MOST_NESTED {
        return Err(format!("nested {depth} deep, more than {MOST_NESTED}"));
    }
    // The reader's own limit is a tenth of that; the check above stands in.
    let mut deserializer = serde_json::Deserializer::from_str(line);
    deserializer.disable_recursion_limit();
    let mut values = deserializer.into_iter::<Value>();
    let value = values
        .next()
        .ok_or("no value")?
        .map_err(|e| e.to_string())?;
    if !line[values.byte_offset()..].trim().is_empty() {
        return Err(format!(
            "trailing characters at column {}",
            values.byte_offset() + 1
        ));
    }
    Ok(value)
}

/// The workspace a file's `text` holds, or why it holds none.
pub fn read(text: &str) -> Result<Workspace, String> {
    with_room(|| read_lines(text))
}

fn read_lines(text: &str) -> Result<Workspace, String> {
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty());
    let (_, header) = lines.next().ok_or("the file is empty")?;
    let header: Value = serde_json::from_str(header).map_err(|e| format!("line 1: {e}"))?;
    let mut workspace = Workspace {
        version: header
            .get("version")
            .and_then(Value::as_u64)
            .and_then(|version| u32::try_from(version).ok())
            .ok_or("line 1: no version")?,
        producer: string(&header, "producer").unwrap_or_default(),
        ..Workspace::default()
    };
    for (index, line) in lines {
        let at = |e: String| format!("line {}: {e}", index + 1);
        let value = parse(line).map_err(at)?;
        if let Some(file) = value.get("file") {
            workspace.files.push(read_file(file).map_err(at)?);
        } else if let Some(def) = value.get("def") {
            workspace.defs.push(read_def(def).map_err(at)?);
        } else {
            return Err(at("neither a file nor a def".to_owned()));
        }
    }
    Ok(workspace)
}

fn file_value(file: &File) -> Value {
    let mut map = Map::new();
    map.insert("path".into(), json!(file.path));
    map.insert("lines".into(), json!(file.lines));
    map.insert("module".into(), json!(file.module));
    put_flag(&mut map, "test", file.test);
    put_flag(&mut map, "bench", file.bench);
    if let Some(body) = &file.body {
        map.insert("body".into(), node_value(body));
    }
    Value::Object(map)
}

fn read_file(value: &Value) -> Result<File, String> {
    Ok(File {
        path: string(value, "path").ok_or("a file with no path")?,
        lines: value.get("lines").and_then(Value::as_u64).unwrap_or(0) as usize,
        module: string(value, "module").ok_or("a file in no module")?,
        test: flag(value, "test"),
        bench: flag(value, "bench"),
        body: value.get("body").map(read_node).transpose()?,
    })
}

fn def_value(def: &Def) -> Value {
    let mut map = Map::new();
    map.insert("symbol".into(), json!(def.symbol));
    map.insert("kind".into(), json!(def.kind.name()));
    map.insert("name".into(), json!(def.name));
    for (key, value) in [
        ("in", &def.inside),
        ("of", &def.of),
        ("file", &def.file),
        ("language", &def.language),
    ] {
        if let Some(value) = value {
            map.insert(key.into(), json!(value));
        }
    }
    if def.line != 0 {
        map.insert("line".into(), json!(def.line));
    }
    put_column(&mut map, def.column);
    put_flag(&mut map, "test", def.test);
    put_flag(&mut map, "exported", def.exported);
    if let Some(instances) = def.instances {
        map.insert("instances".into(), json!(instances.name()));
    }
    if let Some(implements) = &def.implements {
        map.insert("implements".into(), type_value(implements));
    }
    if let Some(ty) = &def.ty {
        map.insert("type".into(), type_value(ty));
    }
    put_list(&mut map, "params", def.params.iter().map(param_value));
    put_list(&mut map, "bounds", def.bounds.iter().map(type_value));
    put_list(
        &mut map,
        "annotations",
        def.annotations.iter().map(node_value),
    );
    if let Some(body) = &def.body {
        map.insert("body".into(), node_value(body));
    }
    Value::Object(map)
}

fn read_def(value: &Value) -> Result<Def, String> {
    let symbol = string(value, "symbol").ok_or("a def with no symbol")?;
    let kind = string(value, "kind").unwrap_or_default();
    let kind = DefKind::parse(&kind).ok_or_else(|| format!("`{symbol}` is a `{kind}`"))?;
    let name = string(value, "name").unwrap_or_default();
    Ok(Def {
        inside: string(value, "in"),
        of: string(value, "of"),
        file: string(value, "file"),
        line: number(value, "line"),
        column: optional_number(value, "column"),
        language: string(value, "language"),
        test: flag(value, "test"),
        exported: flag(value, "exported"),
        instances: value
            .get("instances")
            .and_then(Value::as_str)
            .and_then(Sharing::parse),
        implements: value.get("implements").map(read_type).transpose()?,
        ty: value.get("type").map(read_type).transpose()?,
        params: list(value, "params", read_param)?,
        bounds: list(value, "bounds", read_type)?,
        annotations: list(value, "annotations", read_node)?,
        body: value.get("body").map(read_node).transpose()?,
        ..Def::new(symbol, kind, name)
    })
}

fn param_value(param: &Param) -> Value {
    let mut map = Map::new();
    map.insert("name".into(), json!(param.name));
    if let Some(ty) = &param.ty {
        map.insert("type".into(), type_value(ty));
    }
    put_flag(&mut map, "receiver", param.receiver);
    if let Some(passing) = param.passing {
        map.insert("passing".into(), json!(passing.name()));
    }
    if let Some(default) = &param.default {
        map.insert("default".into(), node_value(default));
    }
    Value::Object(map)
}

fn read_param(value: &Value) -> Result<Param, String> {
    Ok(Param {
        name: string(value, "name").unwrap_or_default(),
        ty: value.get("type").map(read_type).transpose()?,
        receiver: flag(value, "receiver"),
        passing: value
            .get("passing")
            .and_then(Value::as_str)
            .and_then(Passing::parse),
        default: value.get("default").map(read_node).transpose()?,
    })
}

fn type_value(ty: &Type) -> Value {
    let mut map = Map::new();
    map.insert("name".into(), json!(ty.name));
    if let Some(symbol) = &ty.symbol {
        map.insert("symbol".into(), json!(symbol));
    }
    if let Some(form) = ty.form {
        map.insert("form".into(), json!(form.name()));
    }
    if let Some(sharing) = ty.sharing {
        map.insert("sharing".into(), json!(sharing.name()));
    }
    if let Some(query) = &ty.query {
        map.insert("query".into(), node_value(query));
    }
    put_list(&mut map, "args", ty.args.iter().map(type_value));
    map.insert("line".into(), json!(ty.line));
    put_column(&mut map, ty.column);
    Value::Object(map)
}

fn read_type(value: &Value) -> Result<Type, String> {
    Ok(Type {
        name: string(value, "name").unwrap_or_default(),
        symbol: string(value, "symbol"),
        form: value
            .get("form")
            .and_then(Value::as_str)
            .and_then(Form::parse),
        sharing: value
            .get("sharing")
            .and_then(Value::as_str)
            .and_then(Sharing::parse),
        query: value
            .get("query")
            .map(|query| read_node(query).map(Box::new))
            .transpose()?,
        args: list(value, "args", read_type)?,
        line: number(value, "line"),
        column: optional_number(value, "column"),
    })
}

fn node_value(node: &Node) -> Value {
    let mut map = Map::new();
    map.insert("kind".into(), json!(node.kind.name()));
    map.insert("line".into(), json!(node.line));
    put_column(&mut map, node.column);
    if let Some(name) = &node.name {
        map.insert("name".into(), json!(name));
    }
    if let Some(symbol) = &node.symbol {
        map.insert("symbol".into(), json!(symbol));
    }
    if let Some(ty) = &node.ty {
        map.insert("type".into(), type_value(ty));
    }
    if let Some(qualifier) = node.qualifier {
        let name = match qualifier {
            Qualifier::Import => "import",
            Qualifier::Namespace => "namespace",
        };
        map.insert("qualifier".into(), json!(name));
    }
    put_list(&mut map, "children", node.children.iter().map(node_value));
    Value::Object(map)
}

fn read_node(value: &Value) -> Result<Node, String> {
    Ok(Node {
        kind: Kind::parse(&string(value, "kind").unwrap_or_default()),
        line: number(value, "line"),
        column: optional_number(value, "column"),
        name: string(value, "name"),
        symbol: string(value, "symbol"),
        ty: value.get("type").map(read_type).transpose()?,
        qualifier: match value.get("qualifier").and_then(Value::as_str) {
            Some("import") => Some(Qualifier::Import),
            Some("namespace") => Some(Qualifier::Namespace),
            _ => None,
        },
        children: list(value, "children", read_node)?,
    })
}

fn put_flag(map: &mut Map<String, Value>, key: &str, set: bool) {
    if set {
        map.insert(key.into(), json!(true));
    }
}

fn put_column(map: &mut Map<String, Value>, column: Option<u32>) {
    if let Some(column) = column {
        map.insert("column".into(), json!(column));
    }
}

fn put_list(map: &mut Map<String, Value>, key: &str, values: impl Iterator<Item = Value>) {
    let values: Vec<Value> = values.collect();
    if !values.is_empty() {
        map.insert(key.into(), Value::Array(values));
    }
}

fn string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn number(value: &Value, key: &str) -> u32 {
    optional_number(value, key).unwrap_or(0)
}

fn optional_number(value: &Value, key: &str) -> Option<u32> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .and_then(|number| u32::try_from(number).ok())
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn list<T>(
    value: &Value,
    key: &str,
    read: impl Fn(&Value) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    match value.get(key) {
        None => Ok(Vec::new()),
        Some(Value::Array(values)) => values.iter().map(read).collect(),
        Some(_) => Err(format!("`{key}` is not a list")),
    }
}
