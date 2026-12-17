//! What lowering Java and Kotlin shares: the locals in scope, the classes
//! code is written in, and how a name written alone reads in them.
//!
//! A name no local binds may be a member of the class it is written in,
//! reached through `this` without writing it. When the class declares an
//! instance field or method of that name, it is lowered as the member of
//! `this`; a static one, or a Kotlin companion's or object's, as the member
//! of the class. A nested type named alone is named by its class's path:
//! `Inner` written in `Queue` is `Queue.Inner`, so binding finds it where it
//! is, inside its class. A member of a class around the one it is written
//! in is found when it is static, and an instance one is left a name. So is
//! an instance member written in a Kotlin lambda, which may have a receiver
//! of its own: binding finds which receiver has it.

use std::collections::HashSet;

use tree_sitter::Node;

use crate::ir::{self, DefKind, Kind};
use crate::treesitter::lowered::{Binding, Decl, Import, ImportKind, Init, Lowered, Scope, ask};

/// Types whose values are not references to objects.
const PRIMITIVES: [&str; 23] = [
    "byte", "short", "int", "long", "float", "double", "boolean", "char", "void", "Int", "Long",
    "Short", "Byte", "Float", "Double", "Boolean", "Char", "UInt", "ULong", "UShort", "UByte",
    "Unit", "Nothing",
];

/// The named children of `node`, comments left out.
pub fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| !child.kind().contains("comment"))
        .collect()
}

/// Whether `node` has an unnamed child written `token`.
pub fn has_token(node: Node<'_>, source: &str, token: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|child| !child.is_named() && source.get(child.byte_range()) == Some(token))
}

pub fn line(node: Node<'_>) -> u32 {
    (node.start_position().row as u32).saturating_add(1)
}

/// The line a declaration is written on: where it starts after its
/// annotations and modifiers, as an item after its attributes in Rust.
pub fn def_line(node: Node<'_>) -> u32 {
    let mut cursor = node.walk();
    let start = node
        .children(&mut cursor)
        .find(|child| child.kind() != "modifiers" && !child.kind().contains("comment"));
    start.map_or_else(|| line(node), line)
}

/// A node of `kind` named `name`, holding `children`.
pub fn tree(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    ir::Node::named(kind, line, name).with(children)
}

/// A node that asks binding what it names.
pub fn asking(kind: Kind, line: u32, name: &str, children: Vec<ir::Node>) -> ir::Node {
    let mut found = tree(kind, line, name, children);
    found.symbol = ask();
    found
}

/// What a type test checks a value against: an `other` named `is` of the
/// type `ty`.
pub fn tested(line: u32, ty: Option<ir::Type>) -> ir::Node {
    let mut tested = ir::Node::named(Kind::Other, line, "is");
    tested.ty = ty;
    tested
}

/// A type written as a name, asking what it names, and an object's
/// reference unless it is a primitive.
pub fn named_type(name: &str, line: u32, args: Vec<ir::Type>) -> ir::Type {
    let mut ty = ir::Type::new(name, line);
    ty.args = args;
    if PRIMITIVES.contains(&name) {
        return ty;
    }
    ty.symbol = ask();
    ty.shared(ir::Sharing::Object)
}

/// `ty` with nothing in it asking for a symbol: a type written once and used
/// again, as the second name of `int a, b` or a supertype an override
/// satisfies.
pub fn unasked(mut ty: ir::Type) -> ir::Type {
    ty.symbol = None;
    ty.args = ty.args.into_iter().map(unasked).collect();
    ty
}

/// An import of `segments`: a package's members when `glob`, else the last
/// segment out of the package before it.
pub fn import(segments: Vec<String>, glob: bool, alias: Option<String>) -> Option<Import> {
    let specifier = Some(segments.join("."));
    if glob {
        return Some(Import {
            scope: Scope::File,
            path: segments,
            specifier,
            kind: ImportKind::Glob,
            reexport: false,
        });
    }
    let (name, path) = segments.split_last()?;
    Some(Import {
        scope: Scope::File,
        path: path.to_vec(),
        specifier,
        kind: ImportKind::Named {
            name: name.clone(),
            alias,
        },
        reexport: false,
    })
}

/// A def of the file, written at `line` in `parent`, with nothing bound.
/// It is exported when it says so and what it is written in is.
pub fn push(
    out: &mut Lowered,
    name: &str,
    kind: DefKind,
    line: u32,
    parent: Option<usize>,
    exported: bool,
) -> usize {
    let mut def = ir::Def::new(String::new(), kind, name);
    def.file = Some(out.path.clone());
    def.line = line;
    def.test = out.test;
    def.exported = exported && parent.is_none_or(|parent| out.decls[parent].def.exported);
    out.decls.push(Decl {
        scope: Scope::File,
        parent,
        name: name.to_owned(),
        signature: None,
        default_export: false,
        package_visible: false,
        trait_impl: false,
        def,
        bindings: Vec::new(),
        supertypes: Vec::new(),
        variadic: false,
    });
    out.decls.len() - 1
}

/// A method no code writes, made for the field `field` of `owner`: a getter
/// named `name` that returns it, or, `setter`, one that writes it.
pub fn accessor(out: &mut Lowered, owner: usize, field: usize, name: &str, setter: bool) -> usize {
    let at = out.decls[field].def.line;
    let field_name = out.decls[field].name.clone();
    let ty = out.decls[field].def.ty.clone().map(unasked);
    let index = push(out, name, DefKind::Function, at, Some(owner), true);
    let target = asking(
        Kind::Field,
        at,
        &field_name,
        vec![ir::Node::named(Kind::Local, at, "this")],
    );
    let def = &mut out.decls[index].def;
    def.params.push(this());
    let statement = if setter {
        def.params.push(ir::Param {
            name: "value".to_owned(),
            ty,
            receiver: false,
            passing: None,
            default: None,
        });
        ir::Node::new(Kind::Assign, at)
            .with(vec![target, ir::Node::named(Kind::Local, at, "value")])
    } else {
        def.ty = ty;
        ir::Node::new(Kind::Return, at).with(vec![target])
    };
    def.body = Some(ir::Node::new(Kind::Block, at).with(vec![statement]));
    index
}

/// The receiver every instance method and constructor takes.
pub fn this() -> ir::Param {
    ir::Param {
        name: "this".to_owned(),
        ty: None,
        receiver: true,
        passing: Some(ir::Passing::Object),
        default: None,
    }
}

/// A class that code is written in, and the names it declares.
#[derive(Debug, Default)]
pub struct Class {
    /// How code names it: `Queue`, `Queue.Inner`.
    pub path: String,
    pub fields: HashSet<String>,
    pub methods: HashSet<String>,
    /// Static members, a companion's and an object's members, and an
    /// enum's constants.
    pub static_fields: HashSet<String>,
    pub static_methods: HashSet<String>,
    pub nested: HashSet<String>,
    /// What it extends and implements: what a method that overrides one
    /// satisfies.
    pub supertypes: Vec<ir::Type>,
    /// How many lambdas the code around it is in.
    lambdas_around: usize,
}

impl Class {
    pub fn new(path: String) -> Class {
        Class {
            path,
            ..Class::default()
        }
    }
}

/// What was in scope around the code of a function.
#[derive(Debug)]
pub struct Saved {
    locals: Vec<HashSet<String>>,
    bindings: Vec<Binding>,
    static_code: bool,
}

/// Where code is written: the classes around it, its locals, whether it is
/// static, and what the function it is in binds its locals to.
#[derive(Debug, Default)]
pub struct Context {
    classes: Vec<Class>,
    locals: Vec<HashSet<String>>,
    /// Code no instance runs: a static member's, or a top-level function's.
    pub static_code: bool,
    /// How many Kotlin lambdas the code is in, within its class.
    lambdas: usize,
    pub bindings: Vec<Binding>,
}

impl Context {
    /// Enter the code of `class`, in no lambda of its own.
    pub fn enter_class(&mut self, mut class: Class) {
        class.lambdas_around = std::mem::take(&mut self.lambdas);
        self.classes.push(class);
    }

    pub fn leave_class(&mut self) {
        if let Some(class) = self.classes.pop() {
            self.lambdas = class.lambdas_around;
        }
    }

    /// Enter the code of a Kotlin lambda.
    pub fn enter_lambda(&mut self) {
        self.enter();
        self.lambdas += 1;
    }

    pub fn leave_lambda(&mut self) {
        self.lambdas = self.lambdas.saturating_sub(1);
        self.leave();
    }

    /// The path of the innermost class, empty outside any class.
    pub fn class_path(&self) -> String {
        self.classes
            .last()
            .map(|class| class.path.clone())
            .unwrap_or_default()
    }

    /// The path of the class around the code named `name`, the innermost
    /// first.
    pub fn class_around(&self, name: &str) -> Option<&str> {
        self.classes
            .iter()
            .rev()
            .map(|class| class.path.as_str())
            .find(|path| path.rsplit('.').next() == Some(name))
    }

    /// What a method of the innermost class satisfies when it overrides one:
    /// its only supertype, a union of them all, or `fallback`, the root of
    /// every class, when there is none.
    pub fn overridden(&self, line: u32, fallback: &str) -> Option<ir::Type> {
        let class = self.classes.last()?;
        Some(match class.supertypes.as_slice() {
            [] => named_type(fallback, line, Vec::new()),
            [one] => unasked(one.clone()),
            all => {
                let mut union = ir::Type::new("|", line).formed(ir::Form::Union);
                union.args = all.iter().cloned().map(unasked).collect();
                union
            }
        })
    }

    /// Declare the fields of the innermost class as locals, as a Java record's
    /// compact constructor declares its components.
    pub fn declare_fields(&mut self) {
        let fields: Vec<String> = self
            .classes
            .last()
            .map(|class| class.fields.iter().cloned().collect())
            .unwrap_or_default();
        for field in fields {
            self.declare(&field);
        }
    }

    pub fn enter(&mut self) {
        self.locals.push(HashSet::new());
    }

    pub fn leave(&mut self) {
        self.locals.pop();
    }

    pub fn declare(&mut self, name: &str) {
        if self.locals.is_empty() {
            self.enter();
        }
        if let Some(scope) = self.locals.last_mut() {
            scope.insert(name.to_owned());
        }
    }

    pub fn is_local(&self, name: &str) -> bool {
        self.locals.iter().any(|scope| scope.contains(name))
    }

    /// A local bound, and what gives it its value.
    pub fn bind(&mut self, name: &str, declared: Option<ir::Type>, init: Option<&ir::Node>) {
        self.bindings.push(Binding {
            name: name.to_owned(),
            declared,
            init: init.cloned().map(Init::Value),
        });
        self.declare(name);
    }

    /// A `let` of the local `name`, of the type `ty`, bound to `value`.
    pub fn local(
        &mut self,
        name: &str,
        at: u32,
        ty: Option<ir::Type>,
        value: Option<ir::Node>,
    ) -> ir::Node {
        self.bind(name, ty.clone(), value.as_ref());
        let mut lowered = tree(Kind::Let, at, name, value.into_iter().collect());
        lowered.ty = ty;
        lowered
    }

    /// Start the code of a function: in a scope of its own, with
    /// `static_code` saying whether an instance runs it. What was in scope
    /// before comes back with [`Context::end`].
    pub fn begin(&mut self, static_code: bool) -> Saved {
        let saved = Saved {
            locals: std::mem::take(&mut self.locals),
            bindings: std::mem::take(&mut self.bindings),
            static_code: std::mem::replace(&mut self.static_code, static_code),
        };
        self.enter();
        saved
    }

    /// End the code of a function: what it binds its locals to.
    pub fn end(&mut self, saved: Saved) -> Vec<Binding> {
        self.locals = saved.locals;
        self.static_code = saved.static_code;
        std::mem::replace(&mut self.bindings, saved.bindings)
    }

    /// What a name written alone reads as: a local, a member of a class it
    /// is written in, or a name asking what it names, a nested type's by
    /// its class's path. `call`: it is what a call calls.
    pub fn identifier(&self, name: &str, line: u32, call: bool) -> ir::Node {
        if self.is_local(name) {
            return ir::Node::named(Kind::Local, line, name);
        }
        match self.member_base(name, line, call) {
            Some(base) => asking(Kind::Field, line, name, vec![base]),
            None => asking(Kind::Name, line, &self.type_name(name), Vec::new()),
        }
    }

    /// What a member written alone is reached through: `this`, or the class
    /// that declares it, when it is static or a class around this one
    /// declares it, as `Outer.this.items` is written in Java. In a lambda an
    /// instance member is reached through no `this` that lowering knows.
    fn member_base(&self, name: &str, line: u32, call: bool) -> Option<ir::Node> {
        for (depth, class) in self.classes.iter().rev().enumerate() {
            let (instance, statics) = if call {
                (&class.methods, &class.static_methods)
            } else {
                (&class.fields, &class.static_fields)
            };
            if statics.contains(name) || (depth > 0 && instance.contains(name)) {
                return Some(asking(Kind::Name, line, &class.path, Vec::new()));
            }
            if instance.contains(name) {
                return (!self.static_code && self.lambdas == 0)
                    .then(|| ir::Node::named(Kind::Local, line, "this"));
            }
        }
        None
    }

    /// How code here names the type written `name`: by its class's path
    /// when it is a class around the code or nested in one.
    pub fn type_name(&self, name: &str) -> String {
        for class in self.classes.iter().rev() {
            if class.nested.contains(name) {
                return format!("{}.{name}", class.path);
            }
            if class.path.rsplit('.').next() == Some(name) {
                return class.path.clone();
            }
        }
        name.to_owned()
    }

    /// The path of a class nested in the innermost one: `Queue.Inner` for
    /// `Inner`.
    pub fn nested_path(&self, name: &str) -> String {
        match self.classes.last() {
            Some(class) => format!("{}.{name}", class.path),
            None => name.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(path: &str) -> Class {
        let mut class = Class::new(path.to_owned());
        class.fields.insert("items".to_owned());
        class.methods.insert("push".to_owned());
        class.static_fields.insert("LIMIT".to_owned());
        class.nested.insert("Inner".to_owned());
        class
    }

    fn shape(node: &ir::Node) -> String {
        let inner: Vec<String> = node.children.iter().map(shape).collect();
        format!("{} {}({})", node.kind.name(), node.name(), inner.join(", "))
    }

    #[test]
    fn a_name_written_alone_is_a_local_a_member_or_a_name() {
        let mut context = Context::default();
        context.enter_class(class("Queue"));
        context.enter();
        context.declare("item");
        assert_eq!(shape(&context.identifier("item", 1, false)), "local item()");
        assert_eq!(
            shape(&context.identifier("items", 1, false)),
            "field items(local this())"
        );
        assert_eq!(
            shape(&context.identifier("push", 1, true)),
            "field push(local this())"
        );
        assert_eq!(
            shape(&context.identifier("push", 1, false)),
            "name push()",
            "a method is no field"
        );
        assert_eq!(
            shape(&context.identifier("LIMIT", 1, false)),
            "field LIMIT(name Queue())"
        );
        context.static_code = true;
        assert_eq!(
            shape(&context.identifier("items", 1, false)),
            "name items()"
        );
        context.static_code = false;
        context.enter_lambda();
        assert_eq!(
            shape(&context.identifier("items", 1, false)),
            "name items()",
            "a lambda may have a receiver with `items` of its own"
        );
        context.leave_lambda();
        context.enter_class(Class::new("Queue.Inner".to_owned()));
        assert_eq!(
            shape(&context.identifier("items", 1, false)),
            "field items(name Queue())",
            "an instance member of the class around is reached through it"
        );
        assert_eq!(
            shape(&context.identifier("LIMIT", 1, false)),
            "field LIMIT(name Queue())"
        );
        assert_eq!(context.type_name("Inner"), "Queue.Inner");
        assert_eq!(
            shape(&context.identifier("Inner", 1, false)),
            "name Queue.Inner()",
            "a nested type is named by its class's path"
        );
        assert_eq!(context.type_name("Queue"), "Queue");
        assert_eq!(context.type_name("List"), "List");
    }
}
