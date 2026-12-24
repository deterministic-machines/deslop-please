//! How lints compare types and what copying a value of a type carries.

use crate::ir::{Form, Sharing, Type};

/// The names of a language's types that change how a signature reads.
pub(in crate::analysis) struct Types {
    /// Types that hold nothing.
    pub markers: &'static [&'static str],
    /// Types that hold one value of another type. A signature that writes
    /// the held type writes the holder's.
    pub holders: &'static [&'static str],
    /// Types whose elements a signature may write as a slice of them.
    pub sequences: &'static [&'static str],
    /// Types, each with what a signature may write in its place.
    pub handed_out: &'static [(&'static str, &'static str)],
    /// Types that lend what they were made from, each with whether what it
    /// lends can be written.
    pub lenders: &'static [(&'static str, bool)],
    /// How the names of other such types end. The first that fits decides.
    pub lender_endings: &'static [(&'static str, bool)],
    /// Scalar values: a method call on one cannot reach past its value.
    pub scalars: &'static [&'static str],
    /// Other types whose values are plain data: a borrow of a scalar or of
    /// one of these reads a value, no matter how the owning type keeps it.
    pub plain: &'static [&'static str],
    /// Type names denoting boolean or optional state flags.
    pub state_types: &'static [&'static str],
    /// Literal names representing explicit state transitions (`true`, `false`,
    /// `None`, `null`, `undefined`, `nil`).
    pub state_lits: &'static [&'static str],
    /// Constructor calls wrapping a present optional value (`Some`).
    pub state_constructors: &'static [&'static str],
    /// Keyed associative map container names (`HashMap`, `BTreeMap`, `Map`, `dict`).
    pub maps: &'static [&'static str],
}

impl Types {
    pub const EMPTY: Self = Self {
        markers: &[],
        holders: &[],
        sequences: &[],
        handed_out: &[],
        lenders: &[],
        lender_endings: &[],
        plain: &[],
        scalars: &[],
        state_types: &[],
        state_lits: &[],
        state_constructors: &[],
        maps: &[],
    };

    /// Whether a type of this name lends what it was made from, and if so
    /// whether to write.
    pub fn lends(&self, name: &str) -> Option<bool> {
        let named = self.lenders.iter().find(|(lender, _)| *lender == name);
        let ending = || {
            self.lender_endings
                .iter()
                .find(|(ending, _)| name.ends_with(ending))
        };
        named.or_else(ending).map(|&(_, to_write)| to_write)
    }
}

/// The shape of a value that may be absent, in any language. A signature
/// that writes the type of the value writes the optional's.
pub(in crate::analysis) const OPTIONAL: &str = "Option";

/// A type as a lint weighs it: its path, what it is applied to, and how it
/// is held. A reference type's shape is what it refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::analysis) struct Shape {
    pub path: Vec<String>,
    pub args: Vec<Shape>,
    pub shared_ref: bool,
    pub mut_ref: bool,
    sharing: Option<Sharing>,
}

impl Shape {
    fn named(path: Vec<String>, args: Vec<Shape>) -> Shape {
        Shape {
            path,
            args,
            shared_ref: false,
            mut_ref: false,
            sharing: None,
        }
    }

    fn name(&self) -> Option<&str> {
        self.path.last().map(String::as_str)
    }
}

pub(in crate::analysis) fn shape(ty: &Type) -> Option<Shape> {
    let mut args = ty
        .args
        .iter()
        .filter(|arg| arg.form != Some(Form::Lifetime));
    let form = ty.form;
    let named = |name: &str, args| Shape::named(vec![name.to_owned()], args);
    let mut found = match form {
        Some(Form::Reference | Form::MutableReference | Form::Pointer) => {
            let mut inner = shape(args.next()?)?;
            inner.shared_ref = form == Some(Form::Reference);
            inner.mut_ref =
                form == Some(Form::MutableReference) || ty.sharing == Some(Sharing::Handle);
            inner
        }
        Some(Form::Array | Form::Slice) => {
            let element = vec![shape(args.next()?)?];
            match (form, ty.sharing) {
                (_, Some(Sharing::Object)) => named("Array", element),
                (Some(Form::Slice), Some(Sharing::Handle)) => named("slice", element),
                _ => Shape::named(Vec::new(), element),
            }
        }
        Some(Form::Tuple) => Shape::named(Vec::new(), args.filter_map(shape).collect()),
        Some(Form::Results) => args
            .filter_map(shape)
            .find(|part| part.name() != Some("error"))?,
        Some(Form::Union) => args
            .filter_map(shape)
            .find(|part| !matches!(part.name(), Some("None" | "NoneType")))?,
        Some(Form::Intersection | Form::Projection) => shape(args.next()?)?,
        Some(Form::Optional) => named(OPTIONAL, vec![shape(args.next()?)?]),
        Some(Form::Map) => named("Map", vec![shape(args.next()?)?, shape(args.next()?)?]),
        Some(Form::Channel) => named("chan", args.next().and_then(shape).into_iter().collect()),
        Some(Form::Lifetime) => return None,
        None => match ty.name.as_str() {
            "impl" | "dyn" | "for" | "..." | "~" | "readonly" | "keyof" | "some" | "any" => {
                shape(args.next()?)?
            }
            "+" => args.find_map(shape)?,
            "as" => shape(args.nth(1)?)?,
            "!" => Shape::named(Vec::new(), Vec::new()),
            "typeof" => shape(
                args.next()
                    .filter(|arg| !arg.name.contains('.') && arg.args.is_empty())?,
            )?,
            "new" | "{}" | "?:" | "infer" | "is" | "asserts" | "<>" | "=>" | "" => return None,
            name if name.contains(['`', '{', '(', '<', '[', ' ']) => return None,
            name => Shape::named(
                name.split("::")
                    .flat_map(|part| part.split('.'))
                    .map(str::to_owned)
                    .collect(),
                args.filter_map(shape).collect(),
            ),
        },
    };
    found.sharing = ty.sharing.or(found.sharing);
    Some(found)
}

/// Whether copying the field's value still gives access to what it keeps.
/// A constant its type makes keeps nothing of the field's, however the
/// field's type is written.
pub(in crate::analysis) fn is_reference_field(
    ty: &Type,
    shape: Option<&Shape>,
    instances: Option<Sharing>,
    types: &Types,
) -> bool {
    let constant = instances.filter(|&sharing| sharing == Sharing::Constant);
    match constant
        .or(ty.sharing)
        .or_else(|| shape.and_then(|shape| shape.sharing))
        .or(instances)
    {
        Some(Sharing::Handle) => true,
        Some(Sharing::Object) => shape.is_none_or(|shape| !is_plain_data(shape, types)),
        Some(Sharing::Constant) | None => false,
    }
}

/// Whether `ty` holds only plain data (numbers, text, bytes, optionally inside
/// `Option`/`Box`/`Vec`, arrays, slices, or tuples of plain data).
pub(in crate::analysis) fn is_plain_data(ty: &Shape, types: &Types) -> bool {
    if ty.path.is_empty() {
        return ty.args.iter().all(|arg| is_plain_data(arg, types));
    }
    let Some(name) = ty.path.last().map(String::as_str) else {
        return false;
    };
    if matches!(name, "Option" | "Optional" | "Box" | "Vec") && ty.args.len() == 1 {
        return is_plain_data(&ty.args[0], types);
    }
    ty.args.is_empty() && (types.scalars.contains(&name) || types.plain.contains(&name))
}

/// Whether `ty` is a bare scalar primitive (not wrapped in `Option`, `Box`,
/// `Vec`, etc.), so a non-mutating method call cannot reach past its value.
pub(in crate::analysis) fn is_scalar(ty: &Shape, types: &Types) -> bool {
    !ty.shared_ref
        && !ty.mut_ref
        && ty.args.is_empty()
        && ty
            .path
            .last()
            .is_some_and(|name| types.scalars.contains(&name.as_str()))
}

/// Canonical structural key for `ty`, preserving resolved symbols and type
/// forms (`&T`, `&mut T`, `[T; N]`, `[T]`, `(A, B)`, `Option<T>`, unions,
/// maps, channels) while ignoring lifetimes.
pub(in crate::analysis) fn type_key(ty: &Type) -> Option<String> {
    let args: Vec<String> = ty
        .args
        .iter()
        .filter(|arg| arg.form != Some(Form::Lifetime))
        .filter_map(type_key)
        .collect();
    match ty.form {
        Some(Form::Lifetime) => return None,
        Some(Form::Reference) if args.len() == 1 => return Some(format!("&{}", args[0])),
        Some(Form::MutableReference) if args.len() == 1 => {
            return Some(format!("&mut {}", args[0]));
        }
        Some(Form::Pointer) if args.len() == 1 => return Some(format!("*{}", args[0])),
        Some(Form::Slice) if args.len() == 1 => return Some(format!("[{}]", args[0])),
        Some(Form::Array) if args.len() >= 2 => {
            return Some(format!("[{}; {}]", args[0], args[1..].join(",")));
        }
        Some(Form::Array) if args.len() == 1 => return Some(format!("[{}]", args[0])),
        Some(Form::Tuple) => return Some(format!("({})", args.join(", "))),
        Some(Form::Optional) if args.len() == 1 => return Some(format!("Option<{}>", args[0])),
        Some(Form::Union) if !args.is_empty() => return Some(args.join(" | ")),
        Some(Form::Intersection) if !args.is_empty() => return Some(args.join(" & ")),
        Some(Form::Map) if args.len() >= 2 => {
            return Some(format!("Map<{}, {}>", args[0], args[1]));
        }
        Some(Form::Channel) if args.len() == 1 => return Some(format!("chan<{}>", args[0])),
        _ => {}
    }
    let name = ty.symbol.as_deref().unwrap_or(ty.name.as_str());
    if name.is_empty() {
        return None;
    }
    if args.is_empty() {
        Some(name.to_owned())
    } else {
        Some(format!("{name}<{}>", args.join(", ")))
    }
}
