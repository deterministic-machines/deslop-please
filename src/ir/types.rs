/// What builds a type that has no name of its own, independent of how it is
/// written. A named standard type can also have a form when it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Reference,
    MutableReference,
    Pointer,
    Array,
    Slice,
    Tuple,
    Results,
    Union,
    Intersection,
    Optional,
    Projection,
    Map,
    Channel,
    Lifetime,
}

impl Form {
    const NAMES: [(Form, &str); 14] = [
        (Form::Reference, "reference"),
        (Form::MutableReference, "mutable_reference"),
        (Form::Pointer, "pointer"),
        (Form::Array, "array"),
        (Form::Slice, "slice"),
        (Form::Tuple, "tuple"),
        (Form::Results, "results"),
        (Form::Union, "union"),
        (Form::Intersection, "intersection"),
        (Form::Optional, "optional"),
        (Form::Projection, "projection"),
        (Form::Map, "map"),
        (Form::Channel, "channel"),
        (Form::Lifetime, "lifetime"),
    ];

    pub(super) fn parse(name: &str) -> Option<Form> {
        Self::NAMES
            .iter()
            .find_map(|&(form, text)| (text == name).then_some(form))
    }

    pub(super) fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find_map(|&(form, text)| (form == self).then_some(text))
            .expect("a type form has a name")
    }
}

/// What copying an existing value of this type shares with the original.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sharing {
    /// An address or descriptor carries access to the same storage.
    Handle,
    /// The value is a reference to an object with its own identity.
    Object,
    /// The value is one of the constants its type makes once, which every
    /// holder shares and none keeps, as a Java enum's.
    Constant,
}

impl Sharing {
    pub(super) fn parse(name: &str) -> Option<Sharing> {
        match name {
            "handle" => Some(Sharing::Handle),
            "object" => Some(Sharing::Object),
            "constant" => Some(Sharing::Constant),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Sharing::Handle => "handle",
            Sharing::Object => "object",
            Sharing::Constant => "constant",
        }
    }
}

/// How a parameter receives the value it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passing {
    /// It receives an owned value, possibly moved from its caller.
    Owned,
    /// It receives a copy of the value.
    Copy,
    /// It receives a pointer to the caller's storage.
    Pointer,
    /// It receives a reference to an object.
    Object,
    SharedBorrow,
    MutableBorrow,
}

impl Passing {
    const NAMES: [(Passing, &str); 6] = [
        (Passing::Owned, "owned"),
        (Passing::Copy, "copy"),
        (Passing::Pointer, "pointer"),
        (Passing::Object, "object"),
        (Passing::SharedBorrow, "shared_borrow"),
        (Passing::MutableBorrow, "mutable_borrow"),
    ];

    pub(super) fn parse(name: &str) -> Option<Passing> {
        Self::NAMES
            .iter()
            .find_map(|&(passing, text)| (text == name).then_some(passing))
    }

    pub(super) fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find_map(|&(passing, text)| (passing == self).then_some(text))
            .expect("a passing mode has a name")
    }
}
