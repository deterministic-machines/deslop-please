use super::*;

/// The first example of `docs/ir.md`: `RunQueue` and its `full`.
fn run_queue() -> Workspace {
    let ring = "q::ring";
    let mut package = Def::new("q", DefKind::Package, "q");
    package.language = Some("rust".into());
    let mut module = Def::new(ring, DefKind::Module, "ring");
    module.inside = Some("q".into());
    let mut queue = Def::new("q::ring::RunQueue", DefKind::Type, "RunQueue");
    queue.inside = Some(ring.into());
    queue.exported = true;
    let fields = ["items", "head", "limit"].map(|name| {
        let mut field = Def::new(
            format!("q::ring::RunQueue::{name}"),
            DefKind::Field,
            format!("RunQueue::{name}"),
        );
        field.inside = Some(ring.into());
        field.of = Some("q::ring::RunQueue".into());
        field.ty = Some(Type::new("usize", 2));
        field
    });
    let field = |name: &str| {
        let mut node =
            Node::named(Kind::Field, 9, name).with(vec![Node::named(Kind::Local, 9, "self")]);
        node.symbol = Some(format!("q::ring::RunQueue::{name}"));
        node
    };
    let mut full = Def::new(
        "q::ring::RunQueue::full",
        DefKind::Function,
        "RunQueue::full",
    );
    full.inside = Some(ring.into());
    full.of = Some("q::ring::RunQueue".into());
    full.file = Some("src/ring.rs".into());
    full.line = 8;
    full.params.push(Param {
        name: "self".into(),
        ty: Some(Type {
            args: vec![Type::new("Self", 8)],
            ..Type::new("&", 8).formed(Form::Reference)
        }),
        receiver: true,
        passing: Some(Passing::SharedBorrow),
        default: None,
    });
    full.body = Some(
        Node::new(Kind::Block, 8).with(vec![Node::named(Kind::Op, 9, ">=").with(vec![
            Node::named(Kind::Op, 9, "-").with(vec![
                Node::new(Kind::Call, 9).with(vec![
                    Node::named(Kind::Field, 9, "len").with(vec![field("items")]),
                ]),
                field("head"),
            ]),
            field("limit"),
        ])]),
    );
    let mut defs = vec![package, module, queue];
    defs.extend(fields);
    defs.push(full);
    Workspace {
        version: VERSION,
        producer: "hand".into(),
        files: vec![File {
            path: "src/ring.rs".into(),
            lines: 11,
            module: ring.into(),
            globs: vec!["std::collections".into()],
            ..File::default()
        }],
        defs,
    }
}

#[test]
fn a_workspace_written_to_a_file_reads_back_the_same() {
    let workspace = run_queue();
    let text = write(&workspace);
    assert_eq!(read(&text), Ok(workspace));
    assert!(text.lines().count() == 1 + 1 + 7, "{text}");
}

#[test]
fn a_type_query_and_its_qualifier_read_back() {
    let mut workspace = run_queue();
    let mut base = Node::named(Kind::Name, 2, "source");
    base.qualifier = Some(Qualifier::Namespace);
    let mut ty = Type::new("typeof", 2).shared(Sharing::Object);
    ty.query = Some(Box::new(
        Node::named(Kind::Field, 2, "queue").with(vec![base]),
    ));
    workspace.defs[3].ty = Some(ty);
    assert_eq!(read(&write(&workspace)), Ok(workspace));
}

#[test]
fn a_constructor_reads_back() {
    let mut workspace = run_queue();
    let mut make = Def::new(
        "q::ring::RunQueue::<init>",
        DefKind::Function,
        "RunQueue::<init>",
    );
    make.inside = Some("q::ring".into());
    make.of = Some("q::ring::RunQueue".into());
    make.constructor = true;
    workspace.defs.push(make);
    let text = write(&workspace);
    assert!(text.contains(r#""constructor":true"#), "{text}");
    assert_eq!(read(&text), Ok(workspace));
}

#[test]
fn every_sharing_reads_back_on_a_type_and_a_defs_instances() {
    for sharing in [Sharing::Handle, Sharing::Object, Sharing::Constant] {
        let mut workspace = run_queue();
        workspace.defs[2].instances = Some(sharing);
        workspace.defs[3].ty = Some(Type::new("Kind", 2).shared(sharing));
        assert_eq!(read(&write(&workspace)), Ok(workspace), "{sharing:?}");
    }
}

#[test]
fn code_nested_deeper_than_json_readers_allow_reads_back() {
    let mut workspace = run_queue();
    let mut body = Node::new(Kind::Lit, 1);
    for _ in 0..1000 {
        body = Node::new(Kind::Branch, 1).with(vec![body]);
    }
    workspace.files[0].body = Some(body);
    assert_eq!(read(&write(&workspace)), Ok(workspace));
}

#[test]
fn code_nested_past_what_a_reader_follows_is_an_error() {
    let deep = |levels: usize| {
        format!(
            "{{\"version\":0}}\n{{\"def\":{{\"symbol\":\"f\",\"kind\":\"function\",\"body\":{}{}{}}}}}\n",
            "{\"kind\":\"op\",\"line\":1,\"children\":[".repeat(levels),
            "{\"kind\":\"lit\",\"line\":1}",
            "]}".repeat(levels),
        )
    };
    let read_on_a_wide_stack = |text: String| {
        // What is read back is as deep as the text, and so is dropping it.
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(move || read(&text).map(|workspace| workspace.defs.len()))
            .unwrap()
            .join()
            .unwrap()
    };
    assert_eq!(read_on_a_wide_stack(deep(4_000)), Ok(1));
    let error = read_on_a_wide_stack(deep(5_000)).unwrap_err();
    assert!(error.contains("line 2: nested 10003 deep"), "{error}");
    // A bracket in a string nests nothing.
    let text = format!(
        "{{\"version\":0}}\n{{\"def\":{{\"symbol\":\"{}\",\"kind\":\"type\"}}}}\n",
        "[{\\\"".repeat(9_000)
    );
    assert_eq!(read(&text).map(|workspace| workspace.defs.len()), Ok(1));
}

#[test]
fn a_line_holds_one_value() {
    assert!(read("{\"version\":0}\n{\"def\":{\"symbol\":\"x\",\"kind\":\"type\"}} {}").is_err());
}

#[test]
fn a_kind_a_reader_does_not_know_is_other() {
    let text = "{\"version\":0}\n{\"file\":{\"path\":\"a\",\"module\":\"m\",\"body\":{\"kind\":\"future_node\",\"line\":3,\"children\":[{\"kind\":\"local\",\"line\":3,\"name\":\"x\"}]}}}\n";
    let workspace = read(text).unwrap();
    let body = workspace.files[0].body.as_ref().unwrap();
    assert_eq!(body.kind, Kind::Other);
    assert_eq!(body.children[0].kind, Kind::Local);
    assert!(read("{\"version\":0}\n{\"def\":{\"symbol\":\"x\",\"kind\":\"spaceship\"}}").is_err());
    assert!(read("").is_err());
}

#[test]
fn a_removed_node_kind_reads_as_other_and_keeps_its_children() {
    let text = r#"{"version":0}
{"file":{"path":"a.py","module":"m","body":{"kind":"lookup","line":3,"children":[{"kind":"local","line":3,"name":"x"},{"kind":"lit","line":3,"name":"0"}]}}}
"#;
    let workspace = read(text).unwrap();
    let body = workspace.files[0].body.as_ref().unwrap();
    assert_eq!(body.kind, Kind::Other);
    assert_eq!(body.children.len(), 2);
    assert_eq!(body.children[0].name(), "x");
    assert_eq!(body.children[1].name(), "0");
}

#[test]
fn a_well_formed_workspace_has_no_problems_and_a_broken_one_says_what_is_wrong() {
    let mut workspace = run_queue();
    assert_eq!(validate(&workspace), Vec::<String>::new());
    workspace.defs[3].of = Some("q::ring::Missing".into());
    workspace.defs[4].inside = None;
    workspace.files[0].module = "q::ring::RunQueue".into();
    let mut lonely = Node::new(Kind::Field, 4);
    lonely.name = Some("x".into());
    workspace.defs[2].body = Some(lonely);
    let problems = validate(&workspace);
    assert_eq!(problems.len(), 4, "{problems:#?}");
    assert!(
        problems
            .iter()
            .any(|problem| problem.contains("q::ring::Missing"))
    );
}

#[test]
fn only_a_function_can_be_a_constructor() {
    let mut workspace = run_queue();
    let field = workspace
        .defs
        .iter_mut()
        .find(|def| def.kind == DefKind::Field)
        .expect("the queue has a field");
    field.constructor = true;
    let symbol = field.symbol.clone();
    assert_eq!(
        validate(&workspace),
        vec![format!("`{symbol}` is a constructor but no function")]
    );
}

#[test]
fn the_notation_shows_each_node_under_what_holds_it() {
    let printed = print(&run_queue());
    let full = printed
        .split("def q::ring::RunQueue::full")
        .nth(1)
        .expect("the method is printed");
    assert_eq!(
        full,
        "  function  name=RunQueue::full  in=q::ring  of=q::ring::RunQueue  at=src/ring.rs:8
  param self: &<Self>  receiver
  block  @8
    op >=  @9
      op -  @9
        call  @9
          field len  @9
            field items → q::ring::RunQueue::items  @9
              local self  @9
        field head → q::ring::RunQueue::head  @9
          local self  @9
      field limit → q::ring::RunQueue::limit  @9
        local self  @9
"
    );
}
