//! Kotlin's lambdas: what each takes, and the locals its code sees.
//!
//! A lambda takes what the function it is passed to says. A function of the
//! workspace says so in the type of its parameter: `(Queue) -> Unit` gives
//! `it` a `Queue`, and `Queue.() -> Unit` makes the lambda's `this` a
//! `Queue`. The standard library's scope functions say so by their names:
//! `let`, `also`, `takeIf` and `takeUnless` pass what they are called on as
//! `it`, and `apply`, `run` and `with(x)` make it `this`. Any other lambda
//! takes what nothing here knows. A parameter of a type outside the
//! workspace, or of a lambda nothing knows, hides the local of its name
//! around the lambda: it holds something else.

use crate::ir::{self, DefKind, Kind};
use crate::language::Language;
use crate::tree::NodeId;
use crate::treesitter::lowered::Lowered;

use super::Binder;
use super::env::{Env, Found, OWN_THIS, Reader};
use super::types::written;

/// What a lambda takes. Each type is a workspace type, or `None` when it is
/// one outside the workspace or unknown.
#[derive(Debug, Clone, Default)]
pub(super) struct Lambda {
    /// The type of its receiver, for a lambda with one: `T.() -> R`.
    pub receiver: Option<Option<usize>>,
    /// The type of each parameter, when how many it takes is known.
    pub params: Option<Vec<Option<usize>>>,
}

impl Lambda {
    /// One that takes a value as its parameter, as `x.let { }` does.
    fn taking(value: Option<usize>) -> Lambda {
        Lambda {
            receiver: None,
            params: Some(vec![value]),
        }
    }

    /// One whose receiver is a value, as `x.apply { }` makes it.
    fn on(value: Option<usize>) -> Lambda {
        Lambda {
            receiver: Some(value),
            params: Some(Vec::new()),
        }
    }
}

impl Binder {
    /// What each Kotlin function of the workspace gives the lambdas it
    /// takes, by the function's symbol: one entry for each parameter after
    /// its `this`, for one of a function type.
    pub(super) fn bind_lambdas(&mut self, files: &[Lowered]) {
        for (index, file) in files.iter().enumerate() {
            if file.language != Language::Kotlin {
                continue;
            }
            for (at, decl) in file.decls.iter().enumerate() {
                if decl.def.kind != DefKind::Function {
                    continue;
                }
                let module = self.scope_of(index, decl.scope);
                let takes: Vec<Option<Lambda>> = decl
                    .def
                    .params
                    .iter()
                    .filter(|param| param.name != "this")
                    .map(|param| {
                        param
                            .ty
                            .as_ref()
                            .and_then(|ty| self.lambda_type(module, ty))
                    })
                    .collect();
                if takes.iter().any(Option::is_some) {
                    let entry = self.files[index].decls[at];
                    self.lambdas
                        .insert(self.entries[entry].symbol.clone(), takes);
                }
            }
        }
    }

    /// What a lambda of the function type `ty`, written in `module`, takes:
    /// `fn` of its parameters and what it returns, its receiver first.
    pub(super) fn lambda_type(&self, module: NodeId, ty: &ir::Type) -> Option<Lambda> {
        let ty = match ty.form {
            Some(ir::Form::Optional) => ty.args.first()?,
            _ => ty,
        };
        if ty.name != "fn" {
            return None;
        }
        let (_, takes) = ty.args.split_last()?;
        let resolve = |ty: &ir::Type| {
            written(Language::Kotlin, ty).and_then(|ty| self.resolve_written(module, &ty, None))
        };
        let (receiver, params) = match takes.split_first() {
            Some((first, rest)) if first.name == "this" => {
                (Some(first.args.first().and_then(resolve)), rest)
            }
            _ => (None, takes),
        };
        Some(Lambda {
            receiver,
            params: Some(params.iter().map(resolve).collect()),
        })
    }

    /// What the lambda at `at` among the parts of `call` takes, its callee
    /// already bound. One after the parentheses is the last parameter's.
    pub(super) fn lambda(
        &self,
        module: NodeId,
        env: &Env,
        reader: Reader<'_>,
        call: &[ir::Node],
        at: usize,
    ) -> Lambda {
        let Some(callee) = call.first() else {
            return Lambda::default();
        };
        if let Some(symbol) = callee.symbol.as_deref()
            && self.symbols.contains(symbol)
        {
            let Some(takes) = self.lambdas.get(symbol) else {
                return Lambda::default();
            };
            let trailing = at + 1 == call.len() && call.len() - 1 < takes.len();
            let index = if trailing { takes.len() - 1 } else { at - 1 };
            return takes.get(index).cloned().flatten().unwrap_or_default();
        }
        let type_of = |node: &ir::Node| match self.eval_receiver(
            module,
            env,
            reader.language,
            &reader.receiver(node),
        ) {
            Some(Found::Type(ty)) => Some(ty),
            _ => None,
        };
        // What a scope function is called on: `x` in `x.let { }`, `this`
        // in `let { }`.
        let value = || match callee.kind {
            Kind::Field => callee.children.first().and_then(type_of),
            _ => env.get("this").copied(),
        };
        match (callee.kind, callee.name()) {
            (Kind::Field | Kind::Name, "let" | "also" | "takeIf" | "takeUnless") => {
                Lambda::taking(value())
            }
            (Kind::Field | Kind::Name, "apply") | (Kind::Field, "run") => Lambda::on(value()),
            (Kind::Name, "with") if at == 2 && call.len() == 3 => Lambda::on(type_of(&call[1])),
            // `run { }` takes nothing and keeps the `this` around it.
            (Kind::Name, "run") if call.len() == 2 => Lambda {
                receiver: None,
                params: Some(Vec::new()),
            },
            _ => Lambda::default(),
        }
    }

    /// The locals the code of `closure` sees: those around it, its
    /// receiver as `this` and the def's own `this`, `own`, kept apart, its
    /// parameters, and its own locals, each typed by what it sees before it.
    pub(super) fn lambda_env(
        &self,
        module: NodeId,
        env: &Env,
        reader: Reader<'_>,
        own: Option<usize>,
        closure: &ir::Node,
        lambda: &Lambda,
    ) -> Env {
        let mut scope = env.clone();
        if let Some(receiver) = lambda.receiver {
            set(&mut scope, OWN_THIS, own);
            set(&mut scope, "this", receiver);
        }
        let Some((body, params)) = closure.children.split_last() else {
            return scope;
        };
        let params: Vec<&ir::Node> = params
            .iter()
            .filter(|param| param.kind == Kind::Let)
            .collect();
        // The `it` lowering gives every lambda written without parameters
        // is none of one that takes nothing.
        if lambda.params.as_ref().is_none_or(|types| !types.is_empty()) {
            let given = lambda
                .params
                .as_deref()
                .filter(|types| types.len() == params.len());
            for (at, param) in params.into_iter().enumerate() {
                let ty = self
                    .declared(module, reader, param)
                    .or_else(|| given.and_then(|types| types[at]));
                set(&mut scope, param.name(), ty);
            }
        }
        self.locals(module, reader, body, &mut scope);
        scope
    }

    /// Type each local `node` binds, in order, by what it is declared as
    /// or bound to; a lambda in it binds its own.
    fn locals(&self, module: NodeId, reader: Reader<'_>, node: &ir::Node, scope: &mut Env) {
        for child in &node.children {
            match child.kind {
                Kind::Closure => {}
                Kind::Let => {
                    self.locals(module, reader, child, scope);
                    let ty = self.declared(module, reader, child).or_else(|| {
                        let value = child.children.first()?;
                        self.value_type(reader, module, scope, value)
                    });
                    set(scope, child.name(), ty);
                }
                _ => self.locals(module, reader, child, scope),
            }
        }
    }

    /// The workspace type the type written on `node` holds.
    fn declared(&self, module: NodeId, reader: Reader<'_>, node: &ir::Node) -> Option<usize> {
        let ty = written(reader.language, node.ty.as_ref()?)?;
        self.resolve_written(module, &ty, None)
    }
}

/// `name` of the type `ty`, or no longer a known type when it is `None`.
fn set(scope: &mut Env, name: &str, ty: Option<usize>) {
    match ty {
        Some(ty) => scope.insert(name.to_owned(), ty),
        None => scope.remove(name),
    };
}
