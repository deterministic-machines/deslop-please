//! Names that affect how C# code is read.

use crate::analysis::access::Methods;

use super::Types;

/// Methods of the standard collections and builders that change what they are
/// called on.
const MUTATING: [&str; 44] = [
    "Add",
    "AddAfter",
    "AddBefore",
    "AddFirst",
    "AddLast",
    "AddOrUpdate",
    "AddRange",
    "Append",
    "AppendFormat",
    "AppendJoin",
    "AppendLine",
    "Clear",
    "Dequeue",
    "Enqueue",
    "EnqueueRange",
    "ExceptWith",
    "GetOrAdd",
    "Insert",
    "InsertRange",
    "IntersectWith",
    "Pop",
    "Push",
    "PushRange",
    "Remove",
    "RemoveAll",
    "RemoveAt",
    "RemoveFirst",
    "RemoveLast",
    "RemoveRange",
    "RemoveWhere",
    "Reverse",
    "SetValue",
    "Sort",
    "SymmetricExceptWith",
    "TryAdd",
    "TryDequeue",
    "TryPop",
    "TryRemove",
    "TryTake",
    "TryUpdate",
    "TryWrite",
    "TrimExcess",
    "UnionWith",
    "Replace",
];

pub(super) const METHODS: Methods = Methods {
    mutates: &MUTATING,
    ..Methods::EMPTY
};

pub(super) const TYPES: Types = Types {
    holders: &["Lazy", "Task", "ValueTask"],
    handed_out: &HANDED_OUT,
    scalars: &SCALARS,
    ..Types::EMPTY
};

/// Values a method call cannot change: the built-in types and the immutable
/// ones of the standard library, whose methods give back new values.
const SCALARS: [&str; 34] = [
    "bool",
    "byte",
    "sbyte",
    "char",
    "decimal",
    "double",
    "float",
    "int",
    "uint",
    "nint",
    "nuint",
    "long",
    "ulong",
    "short",
    "ushort",
    "string",
    "Boolean",
    "Byte",
    "Char",
    "Decimal",
    "Double",
    "Int32",
    "Int64",
    "String",
    "BigInteger",
    "CancellationToken",
    "DateOnly",
    "DateTime",
    "DateTimeOffset",
    "Guid",
    "TimeOnly",
    "TimeSpan",
    "Uri",
    "Version",
];

/// What a getter may write for a collection it hands out: an interface it
/// implements.
const HANDED_OUT: [(&str, &str); 24] = [
    ("List", "IEnumerable"),
    ("List", "IReadOnlyCollection"),
    ("List", "IReadOnlyList"),
    ("List", "ICollection"),
    ("List", "IList"),
    ("IList", "IEnumerable"),
    ("ICollection", "IEnumerable"),
    ("Array", "IEnumerable"),
    ("Array", "IReadOnlyCollection"),
    ("Array", "IReadOnlyList"),
    ("HashSet", "IEnumerable"),
    ("HashSet", "IReadOnlyCollection"),
    ("HashSet", "IReadOnlySet"),
    ("HashSet", "ISet"),
    ("SortedSet", "IEnumerable"),
    ("SortedSet", "IReadOnlyCollection"),
    ("LinkedList", "IEnumerable"),
    ("LinkedList", "IReadOnlyCollection"),
    ("Queue", "IEnumerable"),
    ("Queue", "IReadOnlyCollection"),
    ("Stack", "IEnumerable"),
    ("Stack", "IReadOnlyCollection"),
    ("Dictionary", "IReadOnlyDictionary"),
    ("ConcurrentDictionary", "IReadOnlyDictionary"),
];
