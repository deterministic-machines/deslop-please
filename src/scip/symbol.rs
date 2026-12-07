//! The rust-analyzer symbols a SCIP occurrence can name.

use std::borrow::Cow;

pub(super) struct Symbol<'a> {
    package: Cow<'a, str>,
    descriptors: Vec<Descriptor<'a>>,
}

struct Descriptor<'a> {
    name: Cow<'a, str>,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Namespace,
    Type,
    TypeParameter,
    Other,
}

impl<'a> Symbol<'a> {
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        let rest = text.strip_prefix("rust-analyzer ")?;
        let (_, rest) = space_separated(rest)?;
        let (package, rest) = space_separated(rest)?;
        let (_, rest) = space_separated(rest)?;
        Some(Self {
            package,
            descriptors: descriptors(rest)?,
        })
    }

    pub(super) fn name(&self) -> &str {
        self.descriptors.last().unwrap().name.as_ref()
    }

    /// A Rust path to the definition. An impl contributes its self type.
    pub(super) fn outside(&self) -> String {
        let mut path = self.package.replace('-', "_");
        let mut rest = self.descriptors.iter().peekable();
        rest.next_if(|part| part.kind == Kind::Namespace && part.name == "crate");
        while let Some(part) = rest.next() {
            match (part.kind, part.name.as_ref()) {
                (Kind::Type, "impl")
                    if rest.peek().is_some_and(|ty| ty.kind == Kind::TypeParameter) =>
                {
                    path.push_str("::");
                    path.push_str(&without_generics(&rest.next().unwrap().name));
                    while rest
                        .next_if(|part| part.kind == Kind::TypeParameter)
                        .is_some()
                    {}
                }
                _ => {
                    path.push_str("::");
                    path.push_str(&part.name);
                }
            }
        }
        path
    }
}

/// Keep the self type's Rust spelling, including references, slices and tuples.
fn without_generics(ty: &str) -> String {
    let mut depth = 0usize;
    let mut plain = String::new();
    for (at, ch) in ty.char_indices() {
        match ch {
            '<' => depth += 1,
            '>' if depth > 0 && !ty[..at].ends_with('-') => depth -= 1,
            '`' => {}
            _ if depth == 0 => plain.push(ch),
            _ => {}
        }
    }
    plain
}

/// A space ends a field; two spaces are one space inside it.
fn space_separated(text: &str) -> Option<(Cow<'_, str>, &str)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut escaped = false;
    while i < bytes.len() {
        if bytes[i] == b' ' {
            if bytes.get(i + 1) == Some(&b' ') {
                escaped = true;
                i += 2;
                continue;
            }
            let field = &text[..i];
            let field = if escaped {
                Cow::Owned(field.replace("  ", " "))
            } else {
                Cow::Borrowed(field)
            };
            return Some((field, &text[i + 1..]));
        }
        i += 1;
    }
    None
}

fn descriptors(mut rest: &str) -> Option<Vec<Descriptor<'_>>> {
    let mut parsed = Vec::new();
    while !rest.is_empty() {
        let (name, kind, after) = descriptor(rest)?;
        rest = after;
        parsed.push(Descriptor { name, kind });
    }
    (!parsed.is_empty()).then_some(parsed)
}

fn descriptor(text: &str) -> Option<(Cow<'_, str>, Kind, &str)> {
    let enclosed = |open: &str, close: char, kind: Kind| {
        let (name, rest) = name(text.strip_prefix(open)?)?;
        Some((name, kind, rest.strip_prefix(close)?))
    };
    if text.starts_with('[') {
        return enclosed("[", ']', Kind::TypeParameter);
    }
    if text.starts_with('(') {
        return enclosed("(", ')', Kind::Other);
    }
    let (name, rest) = name(text)?;
    let mut chars = rest.chars();
    let kind = match chars.next()? {
        '/' => Kind::Namespace,
        '#' => Kind::Type,
        '.' | ':' | '!' => Kind::Other,
        '(' => {
            let close = rest.find(").")?;
            return Some((name, Kind::Other, &rest[close + 2..]));
        }
        _ => return None,
    };
    Some((name, kind, chars.as_str()))
}

fn name(text: &str) -> Option<(Cow<'_, str>, &str)> {
    if let Some(quoted) = text.strip_prefix('`') {
        let mut end = 0;
        loop {
            end += quoted[end..].find('`')?;
            if quoted[end + 1..].starts_with('`') {
                end += 2;
            } else {
                break;
            }
        }
        let raw = &quoted[..end];
        let name = if raw.contains("``") {
            Cow::Owned(raw.replace("``", "`"))
        } else {
            Cow::Borrowed(raw)
        };
        return Some((name, &quoted[end + 1..]));
    }
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-' | '$')))
        .unwrap_or(text.len());
    (end > 0).then(|| (Cow::Borrowed(&text[..end]), &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_paths_name_the_crate_namespace_type_and_member() {
        let cases = [
            (
                "std https://x sync/poison/mutex/impl#[`Mutex<T>`]lock().",
                "lock",
                "std::sync::poison::mutex::Mutex::lock",
            ),
            ("core https://x mem/drop().", "drop", "core::mem::drop"),
            (
                "alloc https://x str/impl#[str][ToOwned]to_owned().",
                "to_owned",
                "alloc::str::str::to_owned",
            ),
            ("a-crate 1.0 crate/", "crate", "a_crate"),
            (
                "a 1.0 sub/Bank#accounts.",
                "accounts",
                "a::sub::Bank::accounts",
            ),
            (
                "a 1.0 sub/impl#[`one::Outer<Foo<Bar>>::Inner<T>`]f().",
                "f",
                "a::sub::one::Outer::Inner::f",
            ),
            (
                "a 1.0 impl#[`&mut [Vec<T>]`][Trait]f().",
                "f",
                "a::&mut [Vec]::f",
            ),
            ("a 1.0 impl#[`(T, &U)`]f().", "f", "a::(T, &U)::f"),
            (
                "a 1.0 impl#[`Box<dyn Fn() -> Vec<T>>`]f().",
                "f",
                "a::Box::f",
            ),
        ];
        for (tail, name, outside) in cases {
            let text = format!("rust-analyzer cargo {tail}");
            let symbol = Symbol::parse(&text).unwrap();
            assert_eq!(symbol.name(), name);
            assert_eq!(symbol.outside(), outside);
        }
    }

    #[test]
    fn reads_escaped_names_and_ignores_locals_and_other_schemes() {
        let symbol = Symbol::parse("rust-analyzer cargo my  crate 1 m/`a``b`#").unwrap();
        assert_eq!(symbol.package, "my crate");
        assert_eq!(symbol.name(), "a`b");
        for text in [
            "local 12",
            "other cargo a 1 x#",
            "rust-analyzer cargo a 1 x%",
        ] {
            assert!(Symbol::parse(text).is_none());
        }
    }
}
