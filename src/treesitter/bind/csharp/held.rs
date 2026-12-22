//! What a C# value holds, as far as the workspace's types go. A `List<Queue>`
//! is not a `Queue`: its `Count` is no member of one, and what `foreach`, an
//! index or `First()` gives is.

use super::super::Binder;
use super::At;
use crate::ir::{self, Form};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Held {
    /// A value of a type of the workspace, or the type itself.
    One(usize),
    /// A sequence of values.
    Many(Box<Held>),
    /// A dictionary, by its values.
    Map(Box<Held>),
    /// An entry of a dictionary, by its value.
    Pair(Box<Held>),
    /// What gives the value when asked: a `Task` or a `Lazy`.
    Later(Box<Held>),
    Tuple(Vec<Option<Held>>),
}

const SEQUENCES: &[&str] = &[
    "BlockingCollection",
    "Collection",
    "ConcurrentBag",
    "ConcurrentQueue",
    "ConcurrentStack",
    "DbSet",
    "FrozenSet",
    "HashSet",
    "IAsyncEnumerable",
    "ICollection",
    "IEnumerable",
    "IImmutableList",
    "IList",
    "IOrderedEnumerable",
    "IOrderedQueryable",
    "IQueryable",
    "IReadOnlyCollection",
    "IReadOnlyList",
    "IReadOnlySet",
    "ISet",
    "ImmutableArray",
    "ImmutableHashSet",
    "ImmutableList",
    "ImmutableQueue",
    "ImmutableSortedSet",
    "ImmutableStack",
    "LinkedList",
    "List",
    "Memory",
    "ObservableCollection",
    "Queue",
    "ReadOnlyCollection",
    "ReadOnlyMemory",
    "ReadOnlyObservableCollection",
    "ReadOnlySpan",
    "SortedSet",
    "Span",
    "Stack",
];

const MAPS: &[&str] = &[
    "ConcurrentDictionary",
    "Dictionary",
    "FrozenDictionary",
    "IDictionary",
    "IImmutableDictionary",
    "IReadOnlyDictionary",
    "ImmutableDictionary",
    "ReadOnlyDictionary",
    "SortedDictionary",
    "SortedList",
];

const LATER: &[&str] = &[
    "IOptions",
    "IOptionsMonitor",
    "IOptionsSnapshot",
    "Lazy",
    "Task",
    "ThreadLocal",
    "ValueTask",
];

/// The operators of LINQ and the methods of collections that give one of the
/// elements.
const ELEMENT: &[&str] = &[
    "Dequeue",
    "ElementAt",
    "ElementAtOrDefault",
    "Find",
    "FindLast",
    "First",
    "FirstOrDefault",
    "Last",
    "LastOrDefault",
    "MaxBy",
    "MinBy",
    "Peek",
    "Pop",
    "Single",
    "SingleOrDefault",
    "Max",
    "Min",
];

/// Those that give a sequence of the same elements.
const SAME: &[&str] = &[
    "Append",
    "AsEnumerable",
    "AsNoTracking",
    "AsParallel",
    "AsQueryable",
    "AsReadOnly",
    "AsSpan",
    "AsTracking",
    "AsValueEnumerable",
    "Concat",
    "DefaultIfEmpty",
    "Distinct",
    "DistinctBy",
    "Except",
    "ExceptBy",
    "FindAll",
    "GetConsumingEnumerable",
    "Include",
    "Intersect",
    "Order",
    "OrderBy",
    "OrderByDescending",
    "OrderDescending",
    "Prepend",
    "Reverse",
    "Skip",
    "SkipLast",
    "SkipWhile",
    "Take",
    "TakeLast",
    "TakeWhile",
    "ThenBy",
    "ThenByDescending",
    "ToArray",
    "ToHashSet",
    "ToImmutableArray",
    "ToImmutableHashSet",
    "ToImmutableList",
    "ToList",
    "Union",
    "Where",
    "WithCancellation",
];

/// Those that give each element to a lambda, beside the ones above.
const EACH: &[&str] = &[
    "All",
    "Any",
    "Average",
    "ConvertAll",
    "Count",
    "CountBy",
    "Exists",
    "FindIndex",
    "FindLastIndex",
    "ForEach",
    "GroupBy",
    "LongCount",
    "RemoveAll",
    "RemoveWhere",
    "Select",
    "SelectMany",
    "Sum",
    "ToDictionary",
    "ToFrozenDictionary",
    "ToImmutableDictionary",
    "ToLookup",
    "TrueForAll",
    "ExecuteDelete",
    "ExecuteUpdate",
    "Load",
];

fn boxed(held: Held) -> Box<Held> {
    Box::new(held)
}

/// `First` for `FirstAsync`, and whether it was so written.
fn synchronous(method: &str) -> (&str, bool) {
    match method.strip_suffix("Async") {
        Some(name) => (name, true),
        None => (method, false),
    }
}

impl Held {
    /// What `foreach` gives, one after another.
    pub fn element(self) -> Option<Held> {
        match self {
            Held::Many(element) => Some(*element),
            Held::Map(value) => Some(Held::Pair(value)),
            _ => None,
        }
    }

    /// What `await` gives.
    pub fn awaited(self) -> Held {
        match self {
            Held::Later(value) => *value,
            other => other,
        }
    }

    /// What `x[index]` gives.
    pub fn indexed(self) -> Option<Held> {
        match self {
            Held::Many(value) | Held::Map(value) => Some(*value),
            _ => None,
        }
    }

    /// What the property `name`, no member of the workspace, gives.
    pub fn property(self, name: &str) -> Option<Held> {
        match (self, name) {
            (Held::Later(value), "Value" | "Result" | "CurrentValue") => Some(*value),
            (Held::Pair(value), "Value") => Some(*value),
            (Held::Map(value), "Values") => Some(Held::Many(value)),
            // Of a struct that may be null.
            (one @ Held::One(_), "Value") => Some(one),
            _ => None,
        }
    }

    /// What a lambda given to `method`, no method of the workspace, takes.
    pub fn given(&self, method: &str) -> Vec<Option<Held>> {
        let (method, _) = synchronous(method);
        let Some(element) = self.clone().element() else {
            return Vec::new();
        };
        if method == "Sort" {
            return vec![Some(element.clone()), Some(element)];
        }
        let each = [ELEMENT, SAME, EACH]
            .iter()
            .any(|names| names.contains(&method));
        if each {
            vec![Some(element)]
        } else {
            Vec::new()
        }
    }

    /// What `method`, no method of the workspace, returns. `lambdas` is what
    /// each lambda it is given returns.
    pub fn returned(&self, method: &str, lambdas: &[Option<Held>]) -> Option<Held> {
        match (self, method) {
            (Held::Later(_), "ConfigureAwait" | "GetAwaiter" | "WaitAsync" | "AsTask") => {
                return Some(self.clone());
            }
            (Held::Later(value), "GetResult") => return Some((**value).clone()),
            (Held::Map(value), "GetValueOrDefault" | "GetOrAdd" | "AddOrUpdate") => {
                return Some((**value).clone());
            }
            _ => {}
        }
        let element = self.clone().element()?;
        let (name, later) = synchronous(method);
        // `Max(x => x.Size)` gives a size, and `Take(5)` a sequence.
        let one = ELEMENT.contains(&name) && (lambdas.is_empty() || !matches!(name, "Max" | "Min"));
        let returned = if SAME.contains(&name) {
            Held::Many(boxed(element))
        } else if one {
            element
        } else {
            match name {
                "Select" | "ConvertAll" => Held::Many(boxed(lambdas.last()?.clone()?)),
                "SelectMany" => match lambdas.last()?.clone()? {
                    many @ Held::Many(_) => many,
                    _ => return None,
                },
                "GroupBy" | "ToLookup" => Held::Many(boxed(Held::Many(boxed(element)))),
                "ToDictionary" | "ToFrozenDictionary" | "ToImmutableDictionary" => {
                    Held::Map(boxed(match lambdas {
                        [_, value] => value.clone()?,
                        _ => element,
                    }))
                }
                _ => return None,
            }
        };
        Some(if later {
            Held::Later(boxed(returned))
        } else {
            returned
        })
    }

    /// What `method` leaves in the variable its `out` argument declares.
    pub fn left(&self, method: &str) -> Option<Held> {
        match (self, method) {
            (Held::Map(value), "TryGetValue" | "TryRemove" | "Remove")
            | (Held::Many(value), "TryDequeue" | "TryPeek" | "TryPop" | "TryTake") => {
                Some((**value).clone())
            }
            _ => None,
        }
    }
}

impl Binder {
    /// What a value of the type `ty`, written at `at` and not yet bound,
    /// holds.
    pub(super) fn held(&self, at: At<'_>, ty: &ir::Type) -> Option<Held> {
        let inner = |arg: Option<&ir::Type>| self.held(at, arg?).map(boxed);
        match ty.form {
            Some(Form::Optional) => return self.held(at, ty.args.first()?),
            Some(Form::Array) => return inner(ty.args.first()).map(Held::Many),
            Some(Form::Tuple) => {
                let parts = ty.args.iter().map(|arg| self.held(at, arg)).collect();
                return Some(Held::Tuple(parts));
            }
            _ => {}
        }
        if let Some(entry) = self.csharp_named(at, ty) {
            return Some(Held::One(entry));
        }
        let name = ty.name.rsplit('.').next()?;
        match ty.args.as_slice() {
            [arg] if SEQUENCES.contains(&name) => inner(Some(arg)).map(Held::Many),
            [arg] if LATER.contains(&name) => inner(Some(arg)).map(Held::Later),
            [_, value] if MAPS.contains(&name) => inner(Some(value)).map(Held::Map),
            [_, value] if name == "KeyValuePair" => inner(Some(value)).map(Held::Pair),
            [_, element] if name == "IGrouping" => inner(Some(element)).map(Held::Many),
            [element, _] if name == "PriorityQueue" => inner(Some(element)).map(Held::Many),
            _ => None,
        }
    }

    /// What deconstructing `value` into `count` names gives each.
    pub(super) fn parts(&self, value: Option<Held>, count: usize) -> Vec<Option<Held>> {
        let parts = match value {
            Some(Held::Tuple(parts)) => parts,
            Some(Held::Pair(value)) => vec![None, Some(*value)],
            Some(Held::One(ty)) => self
                .csharp
                .components
                .get(&ty)
                .into_iter()
                .flatten()
                .map(|component| self.csharp.members.get(component)?.held.clone())
                .collect(),
            _ => Vec::new(),
        };
        if parts.len() == count {
            parts
        } else {
            vec![None; count]
        }
    }

    /// What a lambda given for a parameter of the delegate type `ty` takes.
    pub(super) fn lambda_takes(&self, at: At<'_>, ty: &ir::Type) -> Option<Vec<Option<Held>>> {
        if ty.form == Some(Form::Optional) {
            return self.lambda_takes(at, ty.args.first()?);
        }
        let takes = match ty.name.rsplit('.').next()? {
            "Expression" => return self.lambda_takes(at, ty.args.first()?),
            "Func" => ty.args.split_last()?.1,
            "Action" | "Predicate" => &ty.args,
            _ => return None,
        };
        Some(takes.iter().map(|ty| self.held(at, ty)).collect())
    }

    /// Whether a value that holds `value` can be given where `wanted` is.
    pub(super) fn fits(&self, value: &Held, wanted: &Held) -> bool {
        match (value, wanted) {
            (Held::One(ty), Held::One(wanted)) => self
                .inherited(*ty, |ty| (ty == *wanted).then_some(ty))
                .is_some(),
            (Held::Many(value), Held::Many(wanted))
            | (Held::Map(value), Held::Map(wanted))
            | (Held::Later(value), Held::Later(wanted)) => self.fits(value, wanted),
            _ => value == wanted,
        }
    }
}
