//! Names that affect how Java and Kotlin code is read: both call the same
//! collections of the JVM, and Kotlin's own add the `Mutable` ones.

use crate::analysis::access::Methods;

use super::Types;

/// Methods of the JVM's and Kotlin's collections and builders that change
/// what they are called on.
const MUTATING: [&str; 36] = [
    "add",
    "addAll",
    "addFirst",
    "addLast",
    "append",
    "clear",
    "compute",
    "computeIfAbsent",
    "computeIfPresent",
    "getOrPut",
    "insert",
    "merge",
    "offer",
    "offerFirst",
    "offerLast",
    "poll",
    "pollFirst",
    "pollLast",
    "pop",
    "push",
    "put",
    "putAll",
    "putIfAbsent",
    "remove",
    "removeAll",
    "removeAt",
    "removeFirst",
    "removeIf",
    "removeLast",
    "replaceAll",
    "retainAll",
    "reverse",
    "set",
    "shuffle",
    "sort",
    "sortBy",
];

pub(super) const METHODS: Methods = Methods {
    mutates: &MUTATING,
    ..Methods::EMPTY
};

pub(super) const TYPES: Types = Types {
    holders: &["Optional", "AtomicReference"],
    handed_out: &HANDED_OUT,
    plain: &PLAIN,
    scalars: &SCALARS,
    ..Types::EMPTY
};

/// Scalar values: a method call on one cannot reach past its value.
const SCALARS: [&str; 24] = [
    "boolean",
    "byte",
    "char",
    "short",
    "int",
    "long",
    "float",
    "double",
    "Boolean",
    "Byte",
    "Character",
    "Short",
    "Integer",
    "Long",
    "Float",
    "Double",
    "String",
    "Int",
    "Char",
    "UInt",
    "ULong",
    "UShort",
    "UByte",
    "Unit",
];

/// Other types whose values are plain data.
const PLAIN: [&str; 9] = [
    "BigDecimal",
    "BigInteger",
    "UUID",
    "Duration",
    "Instant",
    "LocalDate",
    "LocalDateTime",
    "LocalTime",
    "Path",
];

/// What a getter may write for a collection it hands out: the interface
/// it implements, or, in Kotlin, the read-only view of a mutable one.
const HANDED_OUT: [(&str, &str); 14] = [
    ("ArrayList", "List"),
    ("LinkedList", "List"),
    ("CopyOnWriteArrayList", "List"),
    ("MutableList", "List"),
    ("HashSet", "Set"),
    ("LinkedHashSet", "Set"),
    ("TreeSet", "Set"),
    ("MutableSet", "Set"),
    ("HashMap", "Map"),
    ("LinkedHashMap", "Map"),
    ("TreeMap", "Map"),
    ("ConcurrentHashMap", "Map"),
    ("MutableMap", "Map"),
    ("MutableCollection", "Collection"),
];
