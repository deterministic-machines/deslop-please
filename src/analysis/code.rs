//! Where code is written: each def's types, annotations and body, each
//! module's body and each file's; who holds it and where; and the references
//! in it, each with how its code uses what it names.

use std::collections::HashMap;

use super::items::Index;
use super::lang::{self, Access, Receiver};
use super::{FileId, ItemId, ItemKind, Language, NodeId, Program, Reference};
use crate::ir::{self, DefKind, Kind, Node, Type};

/// Code written in one place.
pub(super) struct Place<'w> {
    /// The def it is written in, unless it is a file's.
    pub def: Option<&'w ir::Def>,
    /// The item whose code it is: `None` for a file's, a module's, or an
    /// `impl` block's header.
    pub holder: Option<ItemId>,
    pub from: NodeId,
    pub file: Option<FileId>,
    pub test: bool,
    /// A benchmark's, which times what it runs as its work.
    pub bench: bool,
    pub language: Option<Language>,
    /// Every type written in its signature, each type inside another too.
    pub types: Vec<&'w Type>,
    /// Its annotations, its parameters' defaults and its body.
    pub nodes: Vec<&'w Node>,
}

/// All the code of a workspace, and how to find its defs.
pub(super) struct Code<'w> {
    pub index: Index<'w>,
    pub places: Vec<Place<'w>>,
}

/// A member access that names nothing of the workspace, outside test code
/// and through something other than the receiver.
pub(super) struct Unresolved<'w> {
    pub from: NodeId,
    pub file: Option<FileId>,
    /// The type the code that holds it is part of.
    pub holder_type: Option<ItemId>,
    pub member: &'w str,
    pub is_call: bool,
}

impl<'w> Code<'w> {
    pub fn new(workspace: &'w ir::Workspace, program: &Program, index: Index<'w>) -> Code<'w> {
        let tree = &program.tree;
        let mut places = Vec::new();
        for (at, file) in workspace.files.iter().enumerate() {
            let Some(body) = &file.body else { continue };
            let entry = &program.files[at];
            places.push(Place {
                def: None,
                holder: None,
                from: entry.module,
                file: Some(FileId::new(at)),
                test: entry.test || tree.is_test(entry.module),
                bench: file.bench,
                language: tree.node(entry.module).language,
                types: Vec::new(),
                nodes: vec![body],
            });
        }
        for (at, def) in workspace.defs.iter().enumerate() {
            let item = &program.items[at];
            let from = item.module.unwrap_or(item.owner);
            let file = item.file.or_else(|| {
                def.file
                    .as_deref()
                    .and_then(|path| index.files.get(path).copied())
            });
            let file_entry =
                file.map(|file| (&program.files[file.index()], &workspace.files[file.index()]));
            let language = tree.node(from).language;
            let holder = match def.kind {
                DefKind::Package | DefKind::Module | DefKind::Impl => None,
                _ => Some(ItemId::new(at)),
            };
            let types: Vec<&Type> = def
                .ty
                .iter()
                .chain(&def.implements)
                .chain(def.params.iter().filter_map(|param| param.ty.as_ref()))
                .chain(&def.bounds)
                .flat_map(Type::walk)
                .collect();
            let bench = file_entry.is_some_and(|(_, file)| file.bench)
                || (language == Some(Language::Go)
                    && holder.is_some()
                    && item.name.starts_with("Benchmark"));
            let test =
                def.test || file_entry.is_some_and(|(file, _)| file.test) || tree.is_test(from);
            // A Python decorator runs where its def is written: its code is
            // that of what holds the def.
            let decorated = language == Some(Language::Python) && !def.annotations.is_empty();
            if decorated {
                places.push(Place {
                    def: item.parent.map(|parent| index.def(parent)),
                    holder: item.parent,
                    from,
                    file,
                    test,
                    bench,
                    language,
                    types: Vec::new(),
                    nodes: def.annotations.iter().collect(),
                });
            }
            let annotations = def.annotations.iter().filter(|_| !decorated);
            let defaults = def.params.iter().filter_map(|param| param.default.as_ref());
            places.push(Place {
                def: Some(def),
                holder,
                from,
                file,
                test,
                bench,
                language,
                types,
                nodes: annotations.chain(defaults).chain(&def.body).collect(),
            });
        }
        Code { index, places }
    }

    /// Every reference, by file and line, and how the code of each uses what
    /// it names.
    pub fn references(&self, program: &Program) -> (Vec<Reference>, Vec<Access>) {
        let mut found: Vec<(Reference, Access)> = Vec::new();
        let made = super::fresh::locals(program, &self.index);
        for place in &self.places {
            let Some(file) = place.file else { continue };
            let mut add = |symbol: Option<&String>,
                           line: u32,
                           access: Access,
                           result: Option<Access>,
                           fresh: bool| {
                let Some(item) = self.index.item(symbol.map(String::as_str)) else {
                    return;
                };
                let reference = Reference {
                    file,
                    line,
                    from: place.from,
                    holder: place.holder,
                    item,
                    copies: self.field_copies(program, item, access),
                    fresh,
                    test: place.test,
                };
                found.push((reference, result.unwrap_or(access)));
            };
            for ty in &place.types {
                add(ty.symbol.as_ref(), ty.line, Access::CopyOrRead, None, false);
            }
            for root in &place.nodes {
                lang::walk(root, &mut |node, above| {
                    if let Some(ty) = &node.ty {
                        for ty in ty.walk() {
                            add(ty.symbol.as_ref(), ty.line, Access::CopyOrRead, None, false);
                        }
                    }
                    if node.symbol.is_some() && lang::is_use(node) {
                        let access = lang::access(place.language, node, above);
                        let fresh = self.fresh(program, &made, place, node);
                        let result = lang::result_access(place.language, node, above);
                        add(node.symbol.as_ref(), node.line, access, result, fresh);
                    }
                });
            }
        }
        found.sort_by_key(|(reference, _)| (reference.file, reference.line));
        found.into_iter().unzip()
    }

    /// Whether `node` reaches a field of the type its constructor makes,
    /// through the local the constructor makes it in: `made` holds, for
    /// each constructor and such local, that type.
    fn fresh(
        &self,
        program: &Program,
        made: &HashMap<(ItemId, String), ItemId>,
        place: &Place<'_>,
        node: &Node,
    ) -> bool {
        let (Some(holder), Kind::Field) = (place.holder, node.kind) else {
            return false;
        };
        let Some(local) = node
            .children
            .first()
            .filter(|value| value.kind == Kind::Local)
        else {
            return false;
        };
        let Some(&ty) = made.get(&(holder, local.name().to_owned())) else {
            return false;
        };
        self.index
            .item(node.symbol.as_deref())
            .map(|field| &program.items[field.index()])
            .is_some_and(|field| field.kind == ItemKind::Field && field.parent == Some(ty))
    }

    /// Whether code that does `access` with `field` only reads its value: its
    /// type says whether a borrow or a method call can reach past it.
    pub fn field_copies(&self, program: &Program, field: ItemId, access: Access) -> bool {
        program.items[field.index()].kind == ItemKind::Field
            && self.fields_copy(program, &[field], access)
    }

    /// Whether code that does `access` with what hands out `fields` only
    /// reads every one of them.
    pub fn fields_copy(&self, program: &Program, fields: &[ItemId], access: Access) -> bool {
        let shape = |field: &ItemId| self.index.def(*field).ty.as_ref().and_then(lang::shape);
        let types = |field: &ItemId| {
            let owner = program.items[field.index()].owner;
            lang::types(program.tree.node(owner).language)
        };
        match access {
            Access::CopyOrRead => true,
            Access::Work => false,
            Access::SharedBorrow => fields
                .iter()
                .all(|field| shape(field).is_some_and(|ty| lang::is_plain_data(&ty, types(field)))),
            Access::MethodCall => fields
                .iter()
                .all(|field| shape(field).is_some_and(|ty| lang::is_scalar(&ty, types(field)))),
        }
    }

    /// Every member access outside test code that names nothing of the
    /// workspace, other than through the receiver or, for a field, a path,
    /// a type query's among them.
    pub fn unresolved(&self, program: &Program) -> Vec<Unresolved<'w>> {
        let mut found = Vec::new();
        for place in self.places.iter().filter(|place| !place.test) {
            let holder_type = place
                .holder
                .and_then(|holder| enclosing_type(program, holder));
            let queried = |ty: &'w Type| {
                lang::queried_members(ty).map(move |member| Unresolved {
                    from: place.from,
                    file: place.file,
                    holder_type,
                    member,
                    is_call: false,
                })
            };
            found.extend(place.types.iter().flat_map(|&ty| queried(ty)));
            let declared = self.declared_types(place);
            let external = |receiver: &Receiver<'_>| match receiver {
                Receiver::Local(name) => declared.get(name).is_some_and(|types| {
                    types.iter().all(|&ty| self.is_external(place.language, ty))
                }),
                _ => false,
            };
            for root in &place.nodes {
                lang::walk(root, &mut |node, above| {
                    found.extend(node.ty.iter().flat_map(Type::walk).flat_map(queried));
                    if node.kind != Kind::Field
                        || self.index.item(node.symbol.as_deref()).is_some()
                        || !lang::counts_unplaced(node, above)
                    {
                        return;
                    }
                    let Some(value) = node.children.first() else {
                        return;
                    };
                    let is_call = lang::is_callee(node, above);
                    let receiver = lang::receiver(place.def, value);
                    if receiver != Receiver::SelfValue
                        && (is_call || receiver != Receiver::Path)
                        && !external(&receiver)
                    {
                        found.push(Unresolved {
                            from: place.from,
                            file: place.file,
                            holder_type,
                            member: node.name(),
                            is_call,
                        });
                    }
                });
            }
        }
        found
    }
}

impl<'w> Code<'w> {
    /// The types a place writes for each local name: its parameters' and
    /// those of its `let`s. A name with none is absent.
    fn declared_types(&self, place: &Place<'w>) -> HashMap<&'w str, Vec<&'w Type>> {
        let mut declared: HashMap<&str, Vec<&Type>> = HashMap::new();
        for param in place.def.iter().flat_map(|def| &def.params) {
            declared
                .entry(param.name.as_str())
                .or_default()
                .extend(&param.ty);
        }
        for root in &place.nodes {
            lang::walk(root, &mut |node, _| {
                if node.kind == Kind::Let {
                    declared.entry(node.name()).or_default().extend(&node.ty);
                }
            });
        }
        declared.retain(|_, types| !types.is_empty());
        declared
    }

    /// Whether a value of type `ty` is one only a dependency outside the
    /// workspace can name, so that no def of the workspace is a member of
    /// it. A holder, an optional and a reference stand for what they hold;
    /// a name no import gives, a generic parameter among them, is unknown.
    fn is_external(&self, language: Option<Language>, ty: &Type) -> bool {
        let holders = lang::types(language).holders;
        let mut ty = ty;
        loop {
            let held = lang::last(&ty.name);
            let inner = match ty.form {
                Some(ir::Form::Reference | ir::Form::MutableReference | ir::Form::Pointer) => true,
                Some(ir::Form::Optional) => true,
                Some(_) => return false,
                None => holders.contains(&held),
            };
            if !inner {
                return ty.symbol.is_some() && self.index.item(ty.symbol.as_deref()).is_none();
            }
            let mut args = ty
                .args
                .iter()
                .filter(|arg| arg.form != Some(ir::Form::Lifetime));
            match (args.next(), args.next()) {
                (Some(arg), None) => ty = arg,
                _ => return false,
            }
        }
    }
}

/// The type `item` is part of: itself, or the nearest type above it.
fn enclosing_type(program: &Program, mut item: ItemId) -> Option<ItemId> {
    for _ in 0..16 {
        let entry = &program.items[item.index()];
        if entry.kind == ItemKind::Type {
            return Some(item);
        }
        item = entry.parent?;
    }
    None
}
