//! Unit tests for the resolver: module tree and inline modules, re-export
//! chains, `impl` binding, local type propagation, forwarders and accessors.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::Error;
use crate::configuration::Configuration;
use crate::model::{ItemId, ItemKind, Model, NodeId, NodeKind, Wrapper};
use crate::treesitter::lang::{
    DiscoveredFile, Language, LanguageFrontend, ResolvedImport, WorkspaceLayout,
};
use crate::treesitter::summary::{
    AccessMode, AccessorCandidate, AccessorFieldOp, CalleeExpr, FileSummary, ForwardingCandidate,
    FunctionBodySummary, FunctionSig, ImportKind, InitExpr, InlineModuleDecl, ItemDecl,
    LocalBinding, LocalDeclId, LocalModId, ModuleScope, ParamDecl, RawImport, RawRef, RawRefKind,
    ReceiverExpr, TypeExpr,
};

struct Fixture {
    layout: WorkspaceLayout,
    package: NodeId,
}

impl Fixture {
    fn new() -> Fixture {
        let mut layout = WorkspaceLayout::new(PathBuf::new());
        let package = layout
            .tree
            .child(layout.tree.root(), NodeKind::Package, "p");
        Fixture { layout, package }
    }

    fn module(&mut self, name: &str) -> NodeId {
        self.layout.tree.child(self.package, NodeKind::Module, name)
    }

    fn file(&mut self, rel_path: &str, module: NodeId, language: Language) -> DiscoveredFile {
        self.file_with_test(rel_path, module, language, false)
    }

    fn file_with_test(
        &mut self,
        rel_path: &str,
        module: NodeId,
        language: Language,
        is_test: bool,
    ) -> DiscoveredFile {
        let file = DiscoveredFile {
            abs_path: PathBuf::from(format!("/workspace/{rel_path}")),
            rel_path: rel_path.to_owned(),
            module_id: module,
            package_id: self.package,
            language,
            is_test,
        };
        self.layout.files.push(file.clone());
        file
    }
}

fn summary(file: &DiscoveredFile, lines: usize) -> FileSummary {
    FileSummary {
        file_path: file.rel_path.clone(),
        module_id: file.module_id,
        language: file.language,
        is_test: file.is_test,
        lines,
        inline_modules: Vec::new(),
        imports: Vec::new(),
        export_aliases: Vec::new(),
        decls: Vec::new(),
        refs: Vec::new(),
    }
}

fn decl(local: u32, name: &str, kind: ItemKind) -> ItemDecl {
    ItemDecl {
        local_id: LocalDeclId(local),
        scope: ModuleScope::FileRoot,
        name: name.to_owned(),
        kind,
        parent_decl: None,
        impl_target: None,
        impl_trait: None,
        is_exported: true,
        is_default_export: false,
        trait_impl: false,
        takes_self: false,
        self_is_shared_ref: false,
        holds_nothing: false,
        is_test: false,
        clock_paused: false,
        type_annotation: None,
        signature: None,
        making: None,
        body_summary: None,
    }
}

fn type_decl(local: u32, name: &str) -> ItemDecl {
    decl(local, name, ItemKind::Type)
}

fn field_decl(local: u32, name: &str, ty: TypeExpr) -> ItemDecl {
    let mut field = decl(local, name, ItemKind::Field);
    field.type_annotation = Some(ty);
    field
}

fn function(local: u32, name: &str) -> ItemDecl {
    let mut function = decl(local, name, ItemKind::Function);
    function.signature = Some(signature(&[], None));
    function.body_summary = Some(FunctionBodySummary::default());
    function
}

fn plain(name: &str) -> TypeExpr {
    TypeExpr::simple(name)
}

fn wrapping(name: &str, inner: TypeExpr) -> TypeExpr {
    TypeExpr {
        path: vec![name.to_owned()],
        args: vec![inner],
        is_shared_ref: false,
        is_mut_ref: false,
    }
}

fn signature(params: &[(&str, Option<TypeExpr>)], ret: Option<TypeExpr>) -> FunctionSig {
    FunctionSig {
        params: params
            .iter()
            .map(|(name, ty)| ParamDecl {
                name: (*name).to_owned(),
                ty: ty.clone(),
            })
            .collect(),
        return_type: ret,
    }
}

fn reference(line: u32, holder: Option<u32>, kind: RawRefKind, access: AccessMode) -> RawRef {
    RawRef {
        receiver_binding: None,
        line,
        scope: ModuleScope::FileRoot,
        holder: holder.map(LocalDeclId),
        kind,
        access,
        is_test: false,
        last_argument_zero: false,
    }
}

fn path_ref(segments: &[&str]) -> RawRefKind {
    RawRefKind::Path(
        segments
            .iter()
            .map(|segment| (*segment).to_owned())
            .collect(),
    )
}

fn member(receiver: ReceiverExpr, name: &str, is_call: bool) -> RawRefKind {
    RawRefKind::MemberAccess {
        receiver,
        member: name.to_owned(),
        is_call,
    }
}

fn import(segments: &[&str], kind: ImportKind, reexport: bool) -> RawImport {
    RawImport {
        scope: ModuleScope::FileRoot,
        path_segments: segments
            .iter()
            .map(|segment| (*segment).to_owned())
            .collect(),
        kind,
        is_reexport: reexport,
        raw_specifier: None,
    }
}

fn accessor(ops: Vec<AccessorFieldOp>) -> FunctionBodySummary {
    FunctionBodySummary {
        computes: false,
        accessor_candidate: Some(AccessorCandidate {
            ops,
            takes_self_by_value: false,
            returns_copies: false,
            lends_to_write: false,
        }),
        ..Default::default()
    }
}

fn field_op(name: &str, lent: bool, write: bool) -> AccessorFieldOp {
    AccessorFieldOp {
        field_name: name.to_owned(),
        is_lent_or_written: lent,
        is_shared_borrow: false,
        is_write: write,
    }
}

fn item_id(model: &Model, name: &str) -> ItemId {
    model
        .items
        .iter()
        .position(|item| item.name == name)
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no item named `{name}`"))
}

fn child_id(model: &Model, parent_name: &str, name: &str) -> ItemId {
    let parent = model
        .items
        .iter()
        .position(|item| item.name == parent_name && item.kind == ItemKind::Type)
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no type named `{parent_name}`"));
    model
        .items
        .iter()
        .position(|item| {
            item.parent == Some(parent)
                && item
                    .name
                    .rsplit("::")
                    .next()
                    .is_some_and(|bare| bare == name)
        })
        .map(ItemId::new)
        .unwrap_or_else(|| panic!("no member `{name}` of `{parent_name}`"))
}

/// A frontend that resolves Rust paths through the tree, recording how often
/// it is asked.
struct MockFrontend {
    language: Language,
    calls: AtomicUsize,
}

impl MockFrontend {
    fn new(language: Language) -> MockFrontend {
        MockFrontend {
            language,
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

fn target_module(
    layout: &WorkspaceLayout,
    from_module: NodeId,
    segments: &[String],
) -> Option<NodeId> {
    let first = segments.first()?;
    let (mut node, start) = if first == "crate" {
        (layout.tree.package_of(from_module)?, 1)
    } else if let Some(&package) = layout.package_names.get(first) {
        (package, 1)
    } else {
        (from_module, 0)
    };
    for segment in &segments[start..] {
        node = layout.tree.find_child_by_name(node, segment)?;
    }
    Some(node)
}

impl LanguageFrontend for MockFrontend {
    fn language(&self) -> Language {
        self.language
    }

    fn detect(&self, _root: &std::path::Path) -> bool {
        false
    }

    fn discover(
        &self,
        _root: &std::path::Path,
        _configuration: &Configuration,
        _layout: &mut WorkspaceLayout,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn extract_file(
        &self,
        _file: &DiscoveredFile,
        _source: &str,
        _cargo_config: &Configuration,
    ) -> FileSummary {
        panic!("the mock frontend does not parse files")
    }

    fn resolve_import(
        &self,
        layout: &WorkspaceLayout,
        _from_file: &DiscoveredFile,
        from_module: NodeId,
        import: &RawImport,
    ) -> Option<ResolvedImport> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let item_name = match &import.kind {
            ImportKind::Named { name, .. } => Some(name.clone()),
            _ => None,
        };
        let mut segments = import.path_segments.clone();
        if item_name
            .as_ref()
            .is_some_and(|name| segments.last() == Some(name))
        {
            segments.pop();
        }
        let module = target_module(layout, from_module, &segments)?;
        Some(ResolvedImport::Module {
            module,
            item_name,
            is_default: false,
            is_glob: matches!(import.kind, ImportKind::Glob),
        })
    }
}

#[test]
fn inline_modules_are_registered_and_test_modules_marked() {
    let mut fixture = Fixture::new();
    let outer = fixture.module("outer");
    let file = fixture.file("src/outer.rs", outer, Language::Rust);
    let mut outer_summary = summary(&file, 20);
    outer_summary.inline_modules = vec![
        InlineModuleDecl {
            local_id: LocalModId(0),
            parent: ModuleScope::FileRoot,
            name: "tests".to_owned(),
            is_test: false,
        },
        InlineModuleDecl {
            local_id: LocalModId(1),
            parent: ModuleScope::Inline(LocalModId(0)),
            name: "helpers".to_owned(),
            is_test: false,
        },
    ];
    outer_summary.decls.push(type_decl(0, "Queue"));
    let mut helper = function(1, "helper");
    helper.scope = ModuleScope::Inline(LocalModId(1));
    outer_summary.decls.push(helper);

    let model = build_model(fixture.layout, vec![outer_summary], &[]);

    let tests = model
        .tree
        .find_child_by_name(outer, "tests")
        .expect("the tests module is registered");
    assert!(model.tree.node(tests).test, "a `tests` module is test code");
    let helpers = model
        .tree
        .find_child_by_name(tests, "helpers")
        .expect("nested inline modules are registered");
    assert!(model.tree.is_test(helpers), "test-ness is inherited");
    assert_eq!(model.files.len(), 1);
    assert_eq!(model.files[0].module, outer);
    assert_eq!(model.files[0].lines, 20);
    let module_items: Vec<&Item> = model
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Module)
        .collect();
    assert!(module_items.iter().any(|item| item.module == Some(outer)));
    assert!(module_items.iter().any(|item| item.module == Some(tests)));
    let helper = model
        .items
        .iter()
        .find(|item| item.name == "helper")
        .expect("the inline module's function exists");
    assert_eq!(helper.owner, helpers);
}

#[test]
fn reexport_chains_reach_the_original_definition() {
    let mut fixture = Fixture::new();
    let a = fixture.module("a");
    let b = fixture.module("b");
    let c = fixture.module("c");
    let a_file = fixture.file("src/a.rs", a, Language::Rust);
    let b_file = fixture.file("src/b.rs", b, Language::Rust);
    let c_file = fixture.file("src/c.rs", c, Language::Rust);
    let frontend = MockFrontend::new(Language::Rust);

    let mut a_summary = summary(&a_file, 5);
    a_summary.decls.push(type_decl(0, "Queue"));

    let mut b_summary = summary(&b_file, 5);
    b_summary.imports.push(import(
        &["crate", "a", "Queue"],
        ImportKind::Named {
            name: "Queue".to_owned(),
            alias: Some("Q".to_owned()),
        },
        true,
    ));

    let mut c_summary = summary(&c_file, 5);
    c_summary.imports.push(import(
        &["crate", "b", "Q"],
        ImportKind::Named {
            name: "Q".to_owned(),
            alias: None,
        },
        false,
    ));
    c_summary
        .refs
        .push(reference(3, None, path_ref(&["Q"]), AccessMode::CopyOrRead));

    let model = build_model(
        fixture.layout,
        vec![a_summary, b_summary, c_summary],
        &[&frontend as &dyn LanguageFrontend],
    );
    let queue = model
        .items
        .iter()
        .position(|item| item.name == "Queue" && item.kind == ItemKind::Type)
        .map(ItemId::new)
        .expect("the original type exists");
    assert_eq!(model.references.len(), 1);
    assert_eq!(
        model.references[0].item, queue,
        "the re-exported name points at the original definition"
    );
    assert_eq!(frontend.calls(), 2, "every import was resolved once");
}

#[test]
fn glob_reexports_are_transparent() {
    let mut fixture = Fixture::new();
    let a = fixture.module("a");
    let b = fixture.module("b");
    let c = fixture.module("c");
    let a_file = fixture.file("src/a.rs", a, Language::Rust);
    let b_file = fixture.file("src/b.rs", b, Language::Rust);
    let c_file = fixture.file("src/c.rs", c, Language::Rust);
    let frontend = MockFrontend::new(Language::Rust);

    let mut a_summary = summary(&a_file, 5);
    a_summary.decls.push(type_decl(0, "Queue"));

    let mut b_summary = summary(&b_file, 5);
    b_summary
        .imports
        .push(import(&["crate", "a"], ImportKind::Glob, true));

    let mut c_summary = summary(&c_file, 5);
    c_summary
        .imports
        .push(import(&["crate", "b"], ImportKind::Glob, false));
    c_summary
        .refs
        .push(reference(3, None, path_ref(&["Queue"]), AccessMode::Work));

    let model = build_model(
        fixture.layout,
        vec![a_summary, b_summary, c_summary],
        &[&frontend as &dyn LanguageFrontend],
    );
    let queue = model
        .items
        .iter()
        .position(|item| item.name == "Queue" && item.kind == ItemKind::Type)
        .map(ItemId::new)
        .expect("the original type exists");
    assert_eq!(model.references[0].item, queue);
}

#[test]
fn impl_blocks_bind_methods_to_their_target_type() {
    let mut fixture = Fixture::new();
    let queue_module = fixture.module("queue");
    let file = fixture.file("src/queue.rs", queue_module, Language::Rust);
    let mut queue_summary = summary(&file, 40);
    queue_summary.decls.push(type_decl(0, "Queue"));

    let mut inherent = decl(1, "Queue", ItemKind::Impl);
    inherent.impl_target = Some(plain("Queue"));
    queue_summary.decls.push(inherent);

    let mut push = function(2, "push");
    push.parent_decl = Some(LocalDeclId(1));
    push.takes_self = true;
    queue_summary.decls.push(push);

    let mut display = decl(3, "Display", ItemKind::Impl);
    display.impl_target = Some(plain("Queue"));
    display.impl_trait = Some(plain("Display"));
    display.trait_impl = true;
    queue_summary.decls.push(display);

    let mut fmt = function(4, "fmt");
    fmt.parent_decl = Some(LocalDeclId(3));
    fmt.trait_impl = true;
    queue_summary.decls.push(fmt);

    let mut handle = function(5, "handle");
    handle.signature = Some(signature(
        &[(
            "q",
            Some(wrapping("Option", wrapping("Arc", plain("Queue")))),
        )],
        None,
    ));
    queue_summary.decls.push(handle);
    queue_summary.refs.push(reference(
        30,
        Some(5),
        member(ReceiverExpr::Local("q".to_owned()), "push", true),
        AccessMode::Work,
    ));

    let model = build_model(fixture.layout, vec![queue_summary], &[]);
    let queue = item_id(&model, "Queue");
    let block = model
        .items
        .iter()
        .position(|item| item.kind == ItemKind::Impl)
        .map(ItemId::new)
        .expect("the inherent impl block exists");
    assert_eq!(model.items[block.index()].parent, Some(queue));
    let push = item_id(&model, "Queue::push");
    assert_eq!(model.items[push.index()].parent, Some(queue));
    assert!(model.items[push.index()].takes_self);
    let fmt = item_id(&model, "<Queue as Display>::fmt");
    assert_eq!(model.items[fmt.index()].parent, Some(queue));
    assert!(model.items[fmt.index()].trait_impl);
    assert_eq!(
        model.references.len(),
        1,
        "the call on a parameter of a wrapped type resolves"
    );
    assert_eq!(model.references[0].item, push);
}

#[test]
fn local_types_follow_params_returns_calls_and_field_chains() {
    let mut fixture = Fixture::new();
    let queue_module = fixture.module("queue");
    let file = fixture.file("src/queue.rs", queue_module, Language::Rust);
    let mut queue_summary = summary(&file, 80);
    queue_summary.decls.push(type_decl(0, "Queue"));
    queue_summary.decls.push(type_decl(1, "Inner"));
    let mut inner_field = field_decl(2, "inner", plain("Inner"));
    inner_field.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(inner_field);
    let mut inner_items = field_decl(3, "items", wrapping("Vec", plain("u32")));
    inner_items.parent_decl = Some(LocalDeclId(1));
    queue_summary.decls.push(inner_items);
    let mut queue_items = field_decl(4, "q_items", wrapping("Vec", plain("u32")));
    queue_items.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(queue_items);

    let mut make = function(5, "make");
    make.signature = Some(signature(
        &[],
        Some(wrapping("Option", wrapping("Arc", plain("Queue")))),
    ));
    queue_summary.decls.push(make);

    let mut handle = function(6, "handle");
    handle.signature = Some(signature(
        &[(
            "q",
            Some(wrapping("Option", wrapping("Arc", plain("Queue")))),
        )],
        None,
    ));
    handle.body_summary = Some(FunctionBodySummary {
        locals: vec![
            LocalBinding {
                name: "made".to_owned(),
                declared_type: None,
                init: Some(InitExpr::Call(CalleeExpr::Path(vec!["make".to_owned()]))),
            },
            LocalBinding {
                name: "inner".to_owned(),
                declared_type: None,
                init: Some(InitExpr::FieldChain {
                    base: ReceiverExpr::Local("q".to_owned()),
                    fields: vec!["inner".to_owned()],
                }),
            },
        ],
        ..Default::default()
    });
    queue_summary.decls.push(handle);

    // `q.inner.items`
    queue_summary.refs.push(reference(
        40,
        Some(6),
        member(
            ReceiverExpr::FieldChain {
                base: Box::new(ReceiverExpr::Local("q".to_owned())),
                fields: vec!["inner".to_owned()],
            },
            "items",
            false,
        ),
        AccessMode::Work,
    ));
    // `q.q_items`, read only
    queue_summary.refs.push(reference(
        41,
        Some(6),
        member(ReceiverExpr::Local("q".to_owned()), "q_items", false),
        AccessMode::CopyOrRead,
    ));
    // `made.q_items`, where `made = make()` and `make` peels to `Queue`
    queue_summary.refs.push(reference(
        42,
        Some(6),
        member(ReceiverExpr::Local("made".to_owned()), "q_items", false),
        AccessMode::Work,
    ));
    // `inner.items`, where `inner` is a field-chain local of type `Inner`
    queue_summary.refs.push(reference(
        43,
        Some(6),
        member(ReceiverExpr::Local("inner".to_owned()), "items", false),
        AccessMode::Work,
    ));

    let model = build_model(fixture.layout, vec![queue_summary], &[]);
    let inner_items = child_id(&model, "Inner", "items");
    let queue_items = child_id(&model, "Queue", "q_items");
    assert_eq!(model.references.len(), 4);
    assert_eq!(model.references[0].item, inner_items);
    assert_eq!(model.references[1].item, queue_items);
    assert!(model.references[1].copies);
    assert_eq!(model.references[2].item, queue_items);
    assert_eq!(model.references[3].item, inner_items);
}

#[test]
fn namespace_imports_reach_the_exported_item() {
    let mut fixture = Fixture::new();
    let a = fixture.module("a");
    let c = fixture.module("c");
    let a_file = fixture.file("src/a.rs", a, Language::Rust);
    let c_file = fixture.file("src/c.rs", c, Language::Rust);
    let frontend = MockFrontend::new(Language::Rust);

    let mut a_summary = summary(&a_file, 5);
    a_summary.decls.push(type_decl(0, "Queue"));

    let mut c_summary = summary(&c_file, 5);
    c_summary.imports.push(import(
        &["crate", "a"],
        ImportKind::Namespace {
            alias: "ns".to_owned(),
        },
        false,
    ));
    c_summary.refs.push(reference(
        3,
        None,
        member(ReceiverExpr::Path(vec!["ns".to_owned()]), "Queue", false),
        AccessMode::Work,
    ));
    // An external name resolves nowhere and is skipped.
    c_summary
        .refs
        .push(reference(4, None, path_ref(&["String"]), AccessMode::Work));

    let model = build_model(
        fixture.layout,
        vec![a_summary, c_summary],
        &[&frontend as &dyn LanguageFrontend],
    );
    let queue = model
        .items
        .iter()
        .position(|item| item.name == "Queue" && item.kind == ItemKind::Type)
        .map(ItemId::new)
        .expect("the exported type exists");
    assert_eq!(model.references.len(), 1);
    assert_eq!(model.references[0].item, queue);
}

#[test]
fn forwarders_resolve_targets_fields_and_guard_cycles() {
    let mut fixture = Fixture::new();
    let module = fixture.module("flow");
    let file = fixture.file("src/flow.rs", module, Language::Rust);
    let mut flow_summary = summary(&file, 30);
    let mut alpha = function(0, "alpha");
    alpha.body_summary = Some(FunctionBodySummary {
        forwarding_candidate: Some(ForwardingCandidate {
            callee: CalleeExpr::Path(vec!["beta".to_owned()]),
            self_fields: Vec::new(),
        }),
        ..Default::default()
    });
    let mut beta = function(1, "beta");
    beta.body_summary = Some(FunctionBodySummary {
        forwarding_candidate: Some(ForwardingCandidate {
            callee: CalleeExpr::Path(vec!["alpha".to_owned()]),
            self_fields: Vec::new(),
        }),
        ..Default::default()
    });
    flow_summary.decls.extend([alpha, beta]);

    let model = build_model(fixture.layout, vec![flow_summary], &[]);
    let alpha = item_id(&model, "alpha");
    let beta = item_id(&model, "beta");
    assert_eq!(model.wrappers.len(), 1, "a cycle closes exactly once");
    assert_eq!(
        model.wrappers.get(&alpha),
        Some(&Wrapper::Forwarder {
            target: beta,
            fields: Vec::new(),
        })
    );
    assert!(!model.wrappers.contains_key(&beta));
}

#[test]
fn forwarders_record_the_fields_of_self_they_call_on() {
    let mut fixture = Fixture::new();
    let module = fixture.module("nested");
    let file = fixture.file("src/nested.rs", module, Language::Rust);
    let mut nested_summary = summary(&file, 40);
    nested_summary.decls.push(type_decl(0, "Inner"));
    let mut inner_impl = decl(1, "Inner", ItemKind::Impl);
    inner_impl.impl_target = Some(plain("Inner"));
    nested_summary.decls.push(inner_impl);
    let mut inner_push = function(2, "push");
    inner_push.parent_decl = Some(LocalDeclId(1));
    inner_push.takes_self = true;
    nested_summary.decls.push(inner_push);

    nested_summary.decls.push(type_decl(3, "Queue"));
    let mut inner_field = field_decl(4, "inner", plain("Inner"));
    inner_field.parent_decl = Some(LocalDeclId(3));
    nested_summary.decls.push(inner_field);
    let mut queue_impl = decl(5, "Queue", ItemKind::Impl);
    queue_impl.impl_target = Some(plain("Queue"));
    nested_summary.decls.push(queue_impl);
    let mut queue_push = function(6, "push");
    queue_push.parent_decl = Some(LocalDeclId(5));
    queue_push.takes_self = true;
    queue_push.body_summary = Some(FunctionBodySummary {
        forwarding_candidate: Some(ForwardingCandidate {
            callee: CalleeExpr::Method {
                receiver: ReceiverExpr::FieldChain {
                    base: Box::new(ReceiverExpr::SelfValue),
                    fields: vec!["inner".to_owned()],
                },
                method: "push".to_owned(),
            },
            self_fields: vec!["inner".to_owned()],
        }),
        ..Default::default()
    });
    nested_summary.decls.push(queue_push);

    let model = build_model(fixture.layout, vec![nested_summary], &[]);
    let queue_push = item_id(&model, "Queue::push");
    let inner_push = item_id(&model, "Inner::push");
    let inner_field = child_id(&model, "Queue", "inner");
    assert_eq!(
        model.wrappers.get(&queue_push),
        Some(&Wrapper::Forwarder {
            target: inner_push,
            fields: vec![inner_field],
        })
    );
}

#[test]
fn accessors_classify_lent_copied_and_read_only_fields() {
    let mut fixture = Fixture::new();
    let module = fixture.module("queue");
    let file = fixture.file("src/queue.rs", module, Language::Rust);
    let mut queue_summary = summary(&file, 80);
    queue_summary.decls.push(type_decl(0, "Queue"));

    let mut items_field = field_decl(1, "items", wrapping("Vec", plain("u32")));
    items_field.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(items_field);
    let mut count_field = field_decl(2, "count", plain("u32"));
    count_field.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(count_field);
    let mut label_field = field_decl(3, "label", plain("String"));
    label_field.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(label_field);
    let mut untyped_field = decl(4, "untyped", ItemKind::Field);
    untyped_field.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(untyped_field);

    let mut getter = function(5, "get_items");
    getter.parent_decl = Some(LocalDeclId(0));
    getter.takes_self = true;
    getter.self_is_shared_ref = true;
    getter.signature = Some(signature(&[], Some(wrapping("Vec", plain("u32")))));
    getter.body_summary = Some(accessor(vec![field_op("items", true, false)]));
    queue_summary.decls.push(getter);

    let mut setter = function(6, "set_count");
    setter.parent_decl = Some(LocalDeclId(0));
    setter.takes_self = true;
    setter.signature = Some(signature(&[("value", Some(plain("u32")))], None));
    setter.body_summary = Some(accessor(vec![field_op("count", true, true)]));
    queue_summary.decls.push(setter);

    let mut label = function(7, "label_copy");
    label.parent_decl = Some(LocalDeclId(0));
    label.takes_self = true;
    label.self_is_shared_ref = true;
    label.signature = Some(signature(&[], Some(plain("str"))));
    label.body_summary = Some(accessor(vec![field_op("label", false, false)]));
    queue_summary.decls.push(label);

    let mut untyped = function(8, "untyped_value");
    untyped.parent_decl = Some(LocalDeclId(0));
    untyped.takes_self = true;
    untyped.self_is_shared_ref = true;
    untyped.signature = Some(signature(&[], Some(plain("u32"))));
    untyped.body_summary = Some(accessor(vec![field_op("untyped", true, false)]));
    queue_summary.decls.push(untyped);

    let mut computing = function(9, "computing");
    computing.parent_decl = Some(LocalDeclId(0));
    computing.takes_self = true;
    computing.self_is_shared_ref = true;
    computing.signature = Some(signature(&[], Some(plain("u32"))));
    computing.body_summary = Some(FunctionBodySummary {
        computes: true,
        accessor_candidate: Some(AccessorCandidate {
            ops: vec![field_op("items", true, false)],
            takes_self_by_value: false,
            returns_copies: false,
            lends_to_write: false,
        }),
        ..Default::default()
    });
    queue_summary.decls.push(computing);

    let mut trait_method = function(10, "trait_method");
    trait_method.parent_decl = Some(LocalDeclId(0));
    trait_method.takes_self = true;
    trait_method.self_is_shared_ref = true;
    trait_method.trait_impl = true;
    trait_method.signature = Some(signature(&[], Some(plain("u32"))));
    trait_method.body_summary = Some(accessor(vec![field_op("count", true, false)]));
    queue_summary.decls.push(trait_method);

    let mut mismatched = function(11, "mismatched");
    mismatched.parent_decl = Some(LocalDeclId(0));
    mismatched.takes_self = true;
    mismatched.self_is_shared_ref = true;
    mismatched.signature = Some(signature(&[], Some(plain("bool"))));
    mismatched.body_summary = Some(accessor(vec![field_op("items", true, false)]));
    queue_summary.decls.push(mismatched);

    let mut outsider = function(12, "outsider");
    outsider.signature = Some(signature(&[("q", Some(plain("Queue")))], None));
    queue_summary.decls.push(outsider);
    queue_summary.refs.push(reference(
        60,
        Some(12),
        member(ReceiverExpr::Local("q".to_owned()), "get_items", true),
        AccessMode::CopyOrRead,
    ));
    queue_summary.refs.push(reference(
        61,
        Some(12),
        member(ReceiverExpr::Local("q".to_owned()), "get_items", true),
        AccessMode::Work,
    ));
    queue_summary.refs.push(reference(
        62,
        Some(12),
        member(ReceiverExpr::Local("q".to_owned()), "label", false),
        AccessMode::CopyOrRead,
    ));

    let model = build_model(fixture.layout, vec![queue_summary], &[]);
    let items = child_id(&model, "Queue", "items");
    let count = child_id(&model, "Queue", "count");
    let label = child_id(&model, "Queue", "label");
    let untyped_field = child_id(&model, "Queue", "untyped");
    let getter = item_id(&model, "get_items");
    let setter = item_id(&model, "set_count");
    let label_getter = item_id(&model, "label_copy");
    let untyped_getter = item_id(&model, "untyped_value");
    assert_eq!(
        model.wrappers.get(&getter),
        Some(&Wrapper::Accessor {
            lent: vec![items],
            copied: Vec::new(),
            to_read: true,
        })
    );
    assert_eq!(
        model.wrappers.get(&setter),
        Some(&Wrapper::Accessor {
            lent: vec![count],
            copied: Vec::new(),
            to_read: false,
        })
    );
    assert_eq!(
        model.wrappers.get(&label_getter),
        Some(&Wrapper::Accessor {
            lent: Vec::new(),
            copied: vec![label],
            to_read: true,
        })
    );
    assert_eq!(
        model.wrappers.get(&untyped_getter),
        Some(&Wrapper::Accessor {
            lent: vec![untyped_field],
            copied: Vec::new(),
            to_read: true,
        })
    );
    for rejected in ["computing", "trait_method", "mismatched"] {
        assert!(
            !model.wrappers.contains_key(&item_id(&model, rejected)),
            "`{rejected}` is no accessor"
        );
    }
    assert_eq!(model.references.len(), 3);
    assert!(
        model.references[0].copies,
        "a read call of a lending getter"
    );
    assert!(
        !model.references[1].copies,
        "a call that works on the field"
    );
    assert!(model.references[2].copies, "reading a plain field");
}

#[test]
fn shared_borrows_and_method_calls_copy_only_plain_fields() {
    let mut fixture = Fixture::new();
    let module = fixture.module("queue");
    let file = fixture.file("src/queue.rs", module, Language::Rust);
    let mut queue_summary = summary(&file, 60);
    queue_summary.decls.push(type_decl(0, "Queue"));
    queue_summary.decls.push(type_decl(1, "Inner"));
    for (local, name, ty) in [
        (2, "count", plain("u32")),
        (3, "flag", plain("bool")),
        (4, "name", plain("String")),
        (5, "bytes", wrapping("Vec", plain("u8"))),
        (6, "items", wrapping("Vec", plain("Inner"))),
        (7, "inner", plain("Inner")),
        (8, "maybe", wrapping("Option", plain("u32"))),
    ] {
        let mut field = field_decl(local, name, ty);
        field.parent_decl = Some(LocalDeclId(0));
        queue_summary.decls.push(field);
    }
    let mut untyped = decl(9, "untyped", ItemKind::Field);
    untyped.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(untyped);

    let mut outsider = function(10, "outsider");
    outsider.signature = Some(signature(&[("q", Some(plain("Queue")))], None));
    queue_summary.decls.push(outsider);

    let sites = [
        ("count", AccessMode::SharedBorrow, false),
        ("bytes", AccessMode::SharedBorrow, false),
        ("items", AccessMode::SharedBorrow, false),
        ("inner", AccessMode::SharedBorrow, false),
        ("name", AccessMode::SharedBorrow, false),
        ("maybe", AccessMode::SharedBorrow, false),
        ("untyped", AccessMode::SharedBorrow, false),
        ("count", AccessMode::MethodCall, true),
        ("name", AccessMode::MethodCall, true),
        ("bytes", AccessMode::MethodCall, true),
        ("items", AccessMode::MethodCall, true),
        ("flag", AccessMode::MethodCall, true),
        ("maybe", AccessMode::MethodCall, true),
    ];
    for (index, (name, access, is_call)) in sites.iter().enumerate() {
        queue_summary.refs.push(reference(
            30 + index as u32,
            Some(10),
            member(ReceiverExpr::Local("q".to_owned()), name, *is_call),
            *access,
        ));
    }

    let model = build_model(fixture.layout, vec![queue_summary], &[]);
    let copies: Vec<bool> = model
        .references
        .iter()
        .map(|reference| reference.copies)
        .collect();
    assert_eq!(
        copies,
        [
            true, true, false, false, true, true, false, true, false, false, false, true, false
        ]
    );
}

#[test]
fn accessor_lent_plain_fields_decide_shared_borrow_and_method_call_copies() {
    let mut fixture = Fixture::new();
    let module = fixture.module("queue");
    let file = fixture.file("src/queue.rs", module, Language::Rust);
    let mut queue_summary = summary(&file, 80);
    queue_summary.decls.push(type_decl(0, "Queue"));
    queue_summary.decls.push(type_decl(1, "Item"));

    for (local, name, ty) in [
        (2, "count", plain("u32")),
        (3, "name", plain("String")),
        (4, "items", wrapping("Vec", plain("Item"))),
    ] {
        let mut field = field_decl(local, name, ty);
        field.parent_decl = Some(LocalDeclId(0));
        queue_summary.decls.push(field);
    }

    for (local, name, return_type, field) in [
        (5, "count_ref", plain("u32"), "count"),
        (6, "name_ref", plain("str"), "name"),
        (7, "items_ref", wrapping("Vec", plain("Item")), "items"),
    ] {
        let mut getter = function(local, name);
        getter.parent_decl = Some(LocalDeclId(0));
        getter.takes_self = true;
        getter.self_is_shared_ref = true;
        getter.signature = Some(signature(&[], Some(return_type)));
        getter.body_summary = Some(accessor(vec![field_op(field, true, false)]));
        queue_summary.decls.push(getter);
    }

    let mut outsider = function(8, "outsider");
    outsider.signature = Some(signature(&[("q", Some(plain("Queue")))], None));
    queue_summary.decls.push(outsider);

    let calls = [
        ("count_ref", AccessMode::SharedBorrow, true),
        ("count_ref", AccessMode::MethodCall, true),
        ("count_ref", AccessMode::Work, false),
        ("name_ref", AccessMode::SharedBorrow, true),
        ("name_ref", AccessMode::MethodCall, false),
        ("items_ref", AccessMode::SharedBorrow, false),
        ("items_ref", AccessMode::MethodCall, false),
        ("items_ref", AccessMode::CopyOrRead, true),
    ];
    for (index, (name, access, is_call)) in calls.iter().enumerate() {
        queue_summary.refs.push(reference(
            50 + index as u32,
            Some(8),
            member(ReceiverExpr::Local("q".to_owned()), name, *is_call),
            *access,
        ));
    }

    let model = build_model(fixture.layout, vec![queue_summary], &[]);
    for name in ["count_ref", "name_ref", "items_ref"] {
        assert!(
            matches!(
                model.wrappers.get(&item_id(&model, name)),
                Some(Wrapper::Accessor { to_read: true, .. })
            ),
            "`{name}` is a read-only accessor"
        );
    }
    let copies: Vec<bool> = model
        .references
        .iter()
        .map(|reference| reference.copies)
        .collect();
    assert_eq!(copies, [true, true, false, true, false, false, false, true]);
}

#[test]
fn each_file_uses_the_frontend_of_its_language() {
    let mut fixture = Fixture::new();
    let lib = fixture.module("lib");
    let web = fixture.module("web");
    let core = fixture.module("core");
    let rust_file = fixture.file("src/lib.rs", lib, Language::Rust);
    let ts_file = fixture.file("src/web.ts", web, Language::TypeScript);
    fixture.file("src/core.ts", core, Language::TypeScript);
    let rust_frontend = MockFrontend::new(Language::Rust);
    let ts_frontend = MockFrontend::new(Language::TypeScript);

    let mut rust_summary = summary(&rust_file, 10);
    rust_summary
        .imports
        .push(import(&["crate", "lib"], ImportKind::Glob, false));
    let mut ts_summary = summary(&ts_file, 10);
    ts_summary.imports.push(RawImport {
        scope: ModuleScope::FileRoot,
        path_segments: Vec::new(),
        raw_specifier: Some("./core".to_owned()),
        kind: ImportKind::Named {
            name: "Thing".to_owned(),
            alias: None,
        },
        is_reexport: false,
    });

    build_model(
        fixture.layout,
        vec![rust_summary, ts_summary],
        &[
            &rust_frontend as &dyn LanguageFrontend,
            &ts_frontend as &dyn LanguageFrontend,
        ],
    );
    assert_eq!(rust_frontend.calls(), 1);
    assert_eq!(ts_frontend.calls(), 1);
}

#[test]
fn self_return_types_resolve_to_the_enclosing_type() {
    let mut fixture = Fixture::new();
    let module = fixture.module("stack");
    let file = fixture.file("src/stack.rs", module, Language::Rust);
    let mut stack_summary = summary(&file, 60);
    stack_summary.decls.push(type_decl(0, "Stack"));
    let mut levels = field_decl(1, "levels", wrapping("Vec", plain("u32")));
    levels.parent_decl = Some(LocalDeclId(0));
    stack_summary.decls.push(levels);

    let mut impl_decl = decl(2, "Stack", ItemKind::Impl);
    impl_decl.impl_target = Some(plain("Stack"));
    stack_summary.decls.push(impl_decl);

    let mut new_fn = function(3, "new");
    new_fn.parent_decl = Some(LocalDeclId(2));
    new_fn.signature = Some(signature(&[], Some(plain("Self"))));
    stack_summary.decls.push(new_fn);

    let mut maybe_fn = function(4, "maybe");
    maybe_fn.parent_decl = Some(LocalDeclId(2));
    maybe_fn.signature = Some(signature(&[], Some(wrapping("Option", plain("Self")))));
    stack_summary.decls.push(maybe_fn);

    let mut via_self = function(6, "via_self");
    via_self.parent_decl = Some(LocalDeclId(2));
    via_self.body_summary = Some(FunctionBodySummary {
        locals: vec![LocalBinding {
            name: "s".to_owned(),
            declared_type: None,
            init: Some(InitExpr::Call(CalleeExpr::Path(vec![
                "Self".to_owned(),
                "new".to_owned(),
            ]))),
        }],
        ..Default::default()
    });
    stack_summary.decls.push(via_self);

    let mut user = function(5, "user");
    user.body_summary = Some(FunctionBodySummary {
        locals: vec![
            LocalBinding {
                name: "s".to_owned(),
                declared_type: None,
                init: Some(InitExpr::Call(CalleeExpr::Path(vec![
                    "Stack".to_owned(),
                    "new".to_owned(),
                ]))),
            },
            LocalBinding {
                name: "m".to_owned(),
                declared_type: None,
                init: Some(InitExpr::Call(CalleeExpr::Path(vec![
                    "Stack".to_owned(),
                    "maybe".to_owned(),
                ]))),
            },
        ],
        ..Default::default()
    });
    stack_summary.decls.push(user);

    stack_summary.refs.push(reference(
        30,
        Some(5),
        member(ReceiverExpr::Local("s".to_owned()), "levels", false),
        AccessMode::Work,
    ));
    stack_summary.refs.push(reference(
        31,
        Some(5),
        member(ReceiverExpr::Local("m".to_owned()), "levels", false),
        AccessMode::Work,
    ));
    stack_summary.refs.push(reference(
        32,
        Some(6),
        member(ReceiverExpr::Local("s".to_owned()), "levels", false),
        AccessMode::Work,
    ));

    let model = build_model(fixture.layout, vec![stack_summary], &[]);
    let levels_id = child_id(&model, "Stack", "levels");
    assert_eq!(model.references.len(), 3);
    assert_eq!(model.references[0].item, levels_id);
    assert_eq!(model.references[1].item, levels_id);
    assert_eq!(model.references[2].item, levels_id);
}

#[test]
fn shared_borrow_accessors_copy_plain_fields_and_lend_non_plain_fields() {
    let mut fixture = Fixture::new();
    let module = fixture.module("queue");
    let file = fixture.file("src/queue.rs", module, Language::Rust);
    let mut queue_summary = summary(&file, 60);
    queue_summary.decls.push(type_decl(0, "Queue"));
    queue_summary.decls.push(type_decl(1, "Item"));

    let mut bytes = field_decl(2, "bytes", wrapping("Vec", plain("u8")));
    bytes.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(bytes);

    let mut items = field_decl(3, "items", wrapping("Vec", plain("Item")));
    items.parent_decl = Some(LocalDeclId(0));
    queue_summary.decls.push(items);

    for (local, name, field, return_type) in [
        (4, "bytes_ref", "bytes", wrapping("Vec", plain("u8"))),
        (5, "items_ref", "items", wrapping("Vec", plain("Item"))),
    ] {
        let mut getter = function(local, name);
        getter.parent_decl = Some(LocalDeclId(0));
        getter.takes_self = true;
        getter.self_is_shared_ref = true;
        getter.signature = Some(signature(&[], Some(return_type)));
        getter.body_summary = Some(accessor(vec![AccessorFieldOp {
            field_name: field.to_owned(),
            is_lent_or_written: false,
            is_shared_borrow: true,
            is_write: false,
        }]));
        queue_summary.decls.push(getter);
    }

    let model = build_model(fixture.layout, vec![queue_summary], &[]);
    let bytes_id = child_id(&model, "Queue", "bytes");
    let items_id = child_id(&model, "Queue", "items");
    assert_eq!(
        model.wrappers.get(&item_id(&model, "bytes_ref")),
        Some(&Wrapper::Accessor {
            lent: Vec::new(),
            copied: vec![bytes_id],
            to_read: true,
        })
    );
    assert_eq!(
        model.wrappers.get(&item_id(&model, "items_ref")),
        Some(&Wrapper::Accessor {
            lent: vec![items_id],
            copied: Vec::new(),
            to_read: true,
        })
    );
}

#[test]
fn type_aliases_expand_for_field_and_method_resolution() {
    let mut fixture = Fixture::new();
    let module = fixture.module("sched");
    let file = fixture.file("src/sched.rs", module, Language::Rust);
    let mut s = summary(&file, 80);

    // `struct SchedulingState;` with `fn state_here(&self)`
    s.decls.push(type_decl(0, "SchedulingState"));
    let mut impl_state = decl(1, "SchedulingState", ItemKind::Impl);
    impl_state.impl_target = Some(plain("SchedulingState"));
    s.decls.push(impl_state);
    let mut state_here = function(2, "state_here");
    state_here.parent_decl = Some(LocalDeclId(1));
    state_here.takes_self = true;
    s.decls.push(state_here);

    // `type Scheduling = SchedulingState;` and `type Scheduling2 = Scheduling;`
    let mut alias1 = type_decl(3, "Scheduling");
    alias1.type_annotation = Some(plain("SchedulingState"));
    s.decls.push(alias1);
    let mut alias2 = type_decl(4, "Scheduling2");
    alias2.type_annotation = Some(plain("Scheduling"));
    s.decls.push(alias2);

    // `struct Thread { scheduling: Scheduling2 }` with `fn state(&self) { self.scheduling.state_here() }`
    s.decls.push(type_decl(5, "Thread"));
    let mut sched_field = field_decl(6, "scheduling", plain("Scheduling2"));
    sched_field.parent_decl = Some(LocalDeclId(5));
    s.decls.push(sched_field);

    let mut impl_thread = decl(7, "Thread", ItemKind::Impl);
    impl_thread.impl_target = Some(plain("Thread"));
    s.decls.push(impl_thread);

    let mut state_fn = function(8, "state");
    state_fn.parent_decl = Some(LocalDeclId(7));
    state_fn.takes_self = true;
    state_fn.body_summary = Some(FunctionBodySummary {
        forwarding_candidate: Some(ForwardingCandidate {
            callee: CalleeExpr::Method {
                receiver: ReceiverExpr::FieldChain {
                    base: Box::new(ReceiverExpr::SelfValue),
                    fields: vec!["scheduling".to_owned()],
                },
                method: "state_here".to_owned(),
            },
            self_fields: vec!["scheduling".to_owned()],
        }),
        ..Default::default()
    });
    s.decls.push(state_fn);

    let model = build_model(fixture.layout, vec![s], &[]);
    let state_here_id = item_id(&model, "SchedulingState::state_here");
    let sched_field_id = child_id(&model, "Thread", "scheduling");
    assert_eq!(
        model.wrappers.get(&item_id(&model, "Thread::state")),
        Some(&Wrapper::Forwarder {
            target: state_here_id,
            fields: vec![sched_field_id],
        })
    );
}

#[test]
fn cross_crate_trait_impls_do_not_attach_to_foreign_types() {
    let mut fixture = Fixture::new();
    let foreign_pkg =
        fixture
            .layout
            .tree
            .child(fixture.layout.tree.root(), NodeKind::Package, "foreign");
    fixture
        .layout
        .package_names
        .insert("foreign".to_owned(), foreign_pkg);
    let local_pkg =
        fixture
            .layout
            .tree
            .child(fixture.layout.tree.root(), NodeKind::Package, "local");
    fixture
        .layout
        .package_names
        .insert("local".to_owned(), local_pkg);

    let f_file = fixture.file("foreign/src/lib.rs", foreign_pkg, Language::Rust);
    let l_file = fixture.file("local/src/lib.rs", local_pkg, Language::Rust);

    let mut f_summary = summary(&f_file, 20);
    f_summary.decls.push(type_decl(0, "Entry"));

    let mut l_summary = summary(&l_file, 40);
    l_summary.imports.push(import(
        &["foreign", "Entry"],
        ImportKind::Named {
            name: "Entry".to_owned(),
            alias: None,
        },
        false,
    ));
    let mut impl_from = decl(0, "Entry", ItemKind::Impl);
    impl_from.impl_target = Some(plain("Entry"));
    impl_from.impl_trait = Some(plain("From"));
    impl_from.trait_impl = true;
    l_summary.decls.push(impl_from);

    let mut from_fn = function(1, "from");
    from_fn.parent_decl = Some(LocalDeclId(0));
    from_fn.trait_impl = true;
    l_summary.decls.push(from_fn);

    let frontend = MockFrontend::new(Language::Rust);
    let model = build_model(
        fixture.layout,
        vec![f_summary, l_summary],
        &[&frontend as &dyn LanguageFrontend],
    );
    let from = item_id(&model, "from");
    assert_eq!(model.items[from.index()].parent, None);
    assert!(model.items[from.index()].trait_impl);
}

#[test]
fn child_module_imports_private_ancestor_types() {
    let mut fixture = Fixture::new();
    let parent_mod = fixture.module("socket");
    let child_mod = fixture
        .layout
        .tree
        .child(parent_mod, NodeKind::Module, "options");
    let parent_file = fixture.file("src/socket/mod.rs", parent_mod, Language::Rust);
    let child_file = fixture.file("src/socket/options.rs", child_mod, Language::Rust);

    let mut parent_summary = summary(&parent_file, 40);
    // Private struct (not exported!)
    let mut socket = type_decl(0, "Socket");
    socket.is_exported = false;
    parent_summary.decls.push(socket);

    let mut child_summary = summary(&child_file, 40);
    child_summary.imports.push(import(
        &["crate", "socket"],
        ImportKind::Named {
            name: "Socket".to_owned(),
            alias: None,
        },
        false,
    ));
    let mut impl_socket = decl(0, "Socket", ItemKind::Impl);
    impl_socket.impl_target = Some(plain("Socket"));
    child_summary.decls.push(impl_socket);
    let mut flag = function(1, "flag");
    flag.parent_decl = Some(LocalDeclId(0));
    flag.takes_self = true;
    child_summary.decls.push(flag);

    let frontend = MockFrontend::new(Language::Rust);
    let model = build_model(
        fixture.layout,
        vec![parent_summary, child_summary],
        &[&frontend as &dyn LanguageFrontend],
    );
    let socket_id = item_id(&model, "Socket");
    let flag_id = item_id(&model, "Socket::flag");
    assert_eq!(model.items[flag_id.index()].parent, Some(socket_id));
}

#[test]
fn transparent_methods_preserve_peeled_receiver_type() {
    let mut fixture = Fixture::new();
    let module = fixture.module("walk");
    let file = fixture.file("src/walk.rs", module, Language::Rust);
    let mut s = summary(&file, 60);

    s.decls.push(type_decl(0, "Ends"));
    let mut top = field_decl(1, "top", plain("u32"));
    top.parent_decl = Some(LocalDeclId(0));
    s.decls.push(top);

    s.decls.push(type_decl(2, "Walk"));
    let mut ends = field_decl(3, "ends", wrapping("Option", plain("Ends")));
    ends.parent_decl = Some(LocalDeclId(2));
    s.decls.push(ends);

    let mut impl_walk = decl(4, "Walk", ItemKind::Impl);
    impl_walk.impl_target = Some(plain("Walk"));
    s.decls.push(impl_walk);

    let mut next = function(5, "next");
    next.parent_decl = Some(LocalDeclId(4));
    next.takes_self = true;
    next.body_summary = Some(FunctionBodySummary {
        locals: vec![LocalBinding {
            name: "e".to_owned(),
            declared_type: None,
            init: Some(InitExpr::Call(CalleeExpr::Method {
                receiver: ReceiverExpr::FieldChain {
                    base: Box::new(ReceiverExpr::SelfValue),
                    fields: vec!["ends".to_owned()],
                },
                method: "as_mut".to_owned(),
            })),
        }],
        ..Default::default()
    });
    s.decls.push(next);

    s.refs.push(reference(
        20,
        Some(5),
        member(ReceiverExpr::Local("e".to_owned()), "top", false),
        AccessMode::CopyOrRead,
    ));

    let model = build_model(fixture.layout, vec![s], &[]);
    assert_eq!(model.references.len(), 1);
    assert_eq!(model.references[0].item, child_id(&model, "Ends", "top"));
}

#[test]
fn escaping_fields_veto_kept_for_pub_fields_and_scoped_unresolved_members() {
    let mut fixture = Fixture::new();
    let ring = fixture.module("ring");
    let other = fixture.module("other");
    let ring_file = fixture.file("src/ring.rs", ring, Language::Rust);
    let other_file = fixture.file("src/other.rs", other, Language::Rust);

    let mut ring_summary = summary(&ring_file, 80);
    ring_summary.decls.push(type_decl(0, "Queue"));

    // Public field -> may_escape = true.
    let mut pub_field = field_decl(1, "pub_f", plain("u32"));
    pub_field.parent_decl = Some(LocalDeclId(0));
    pub_field.is_exported = true;
    ring_summary.decls.push(pub_field);

    // Private field whose name appears in an unresolved outsider access in the
    // same module -> may_escape = true.
    let mut same_mod_unresolved = field_decl(2, "extent", plain("u32"));
    same_mod_unresolved.parent_decl = Some(LocalDeclId(0));
    same_mod_unresolved.is_exported = false;
    ring_summary.decls.push(same_mod_unresolved);

    // Private field whose name ONLY appears unresolved in an unrelated module ->
    // stays provably kept (may_escape = false).
    let mut truly_kept = field_decl(3, "limit", plain("u32"));
    truly_kept.parent_decl = Some(LocalDeclId(0));
    truly_kept.is_exported = false;
    ring_summary.decls.push(truly_kept);

    // Private field exposed via a getter whose name appears in an unresolved
    // outsider call -> may_escape = true.
    let mut via_getter = field_decl(4, "owners", plain("u32"));
    via_getter.parent_decl = Some(LocalDeclId(0));
    via_getter.is_exported = false;
    ring_summary.decls.push(via_getter);

    let mut getter = function(5, "get_owners");
    getter.parent_decl = Some(LocalDeclId(0));
    getter.takes_self = true;
    getter.self_is_shared_ref = true;
    getter.signature = Some(signature(&[], Some(plain("u32"))));
    getter.body_summary = Some(accessor(vec![field_op("owners", false, false)]));
    ring_summary.decls.push(getter);

    let mut outsider_same = function(6, "outsider_same");
    outsider_same.is_exported = false;
    ring_summary.decls.push(outsider_same);
    ring_summary.refs.push(reference(
        40,
        Some(6),
        member(ReceiverExpr::Local("unknown".to_owned()), "extent", false),
        AccessMode::CopyOrRead,
    ));

    let mut other_summary = summary(&other_file, 40);
    let mut outsider_other = function(0, "outsider_other");
    outsider_other.is_exported = false;
    other_summary.decls.push(outsider_other);
    other_summary.refs.push(reference(
        10,
        Some(0),
        member(ReceiverExpr::Local("unknown".to_owned()), "limit", false),
        AccessMode::CopyOrRead,
    ));
    other_summary.refs.push(reference(
        11,
        Some(0),
        member(
            ReceiverExpr::Local("unknown".to_owned()),
            "get_owners",
            true,
        ),
        AccessMode::Work,
    ));

    let model = build_model(fixture.layout, vec![ring_summary, other_summary], &[]);
    assert!(model.items[child_id(&model, "Queue", "pub_f").index()].may_escape);
    assert!(model.items[child_id(&model, "Queue", "extent").index()].may_escape);
    assert!(!model.items[child_id(&model, "Queue", "limit").index()].may_escape);
    assert!(model.items[child_id(&model, "Queue", "owners").index()].may_escape);
}
