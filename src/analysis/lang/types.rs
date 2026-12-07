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
}

impl Types {
    pub const EMPTY: Self = Self {
        markers: &[],
        holders: &[],
        sequences: &[],
        handed_out: &[],
        lenders: &[],
        lender_endings: &[],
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
pub(in crate::analysis) fn is_reference_field(
    ty: &Type,
    shape: Option<&Shape>,
    instances: Option<Sharing>,
) -> bool {
    match ty
        .sharing
        .or_else(|| shape.and_then(|shape| shape.sharing))
        .or(instances)
    {
        Some(Sharing::Handle) => true,
        Some(Sharing::Object) => shape.is_none_or(|shape| !is_plain_data(shape)),
        None => false,
    }
}

/// Types whose values are plain data: a borrow of one reads a value, no matter
/// how the owning struct keeps it.
const PLAIN_DATA: [&str; 80] = [
    "bool",
    "char",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "isize",
    "usize",
    "f32",
    "f64",
    "str",
    "String",
    "Path",
    "PathBuf",
    "OsStr",
    "OsString",
    "CStr",
    "CString",
    "Ipv4Addr",
    "Ipv6Addr",
    "IpAddr",
    "SocketAddr",
    "Duration",
    "SystemTime",
    "Instant",
    "number",
    "string",
    "boolean",
    "bigint",
    "symbol",
    "Date",
    "RegExp",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "byte",
    "rune",
    "bytes",
    "None",
    "Decimal",
    "Bool",
    "Int",
    "Int8",
    "Int16",
    "Int32",
    "Int64",
    "UInt",
    "UInt8",
    "UInt16",
    "UInt32",
    "UInt64",
    "Float",
    "Double",
    "CGFloat",
    "Character",
    "Substring",
    "StaticString",
    "Data",
    "UUID",
    "URL",
    "TimeInterval",
];

/// Scalar primitives: a non-mutating method call on one cannot reach into more
/// than its own value.
const SCALARS: [&str; 57] = [
    "bool",
    "char",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "isize",
    "usize",
    "f32",
    "f64",
    "number",
    "string",
    "boolean",
    "bigint",
    "symbol",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "byte",
    "rune",
    "str",
    "bytes",
    "Bool",
    "Int",
    "Int8",
    "Int16",
    "Int32",
    "Int64",
    "UInt",
    "UInt8",
    "UInt16",
    "UInt32",
    "UInt64",
    "Float",
    "Double",
    "CGFloat",
    "Character",
    "TimeInterval",
];

/// Whether `ty` holds only plain data (numbers, text, bytes, optionally inside
/// `Option`/`Box`/`Vec`, arrays, slices, or tuples of plain data).
pub(in crate::analysis) fn is_plain_data(ty: &Shape) -> bool {
    if ty.path.is_empty() {
        return ty.args.iter().all(is_plain_data);
    }
    let Some(name) = ty.path.last().map(String::as_str) else {
        return false;
    };
    if matches!(name, "Option" | "Optional" | "Box" | "Vec") && ty.args.len() == 1 {
        return is_plain_data(&ty.args[0]);
    }
    ty.args.is_empty() && PLAIN_DATA.contains(&name)
}

/// Whether `ty` is a bare scalar primitive (not wrapped in `Option`, `Box`,
/// `Vec`, etc.), so a non-mutating method call cannot reach past its value.
pub(in crate::analysis) fn is_scalar(ty: &Shape) -> bool {
    !ty.shared_ref
        && !ty.mut_ref
        && ty.args.is_empty()
        && ty
            .path
            .last()
            .is_some_and(|name| SCALARS.contains(&name.as_str()))
}
