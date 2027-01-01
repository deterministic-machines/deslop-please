//! The patterns by which the manifest of a workspace names its members. Paths
//! are relative to the workspace's root and `/`-separated.

use std::path::Path;

use super::{relative_path, walker};
use crate::Error;

/// Patterns of the directories that are members, and of those that are not.
#[derive(Debug, Clone, Default)]
pub(super) struct Members {
    includes: Vec<String>,
    excludes: Vec<String>,
}

impl Members {
    /// Adds a pattern as it is written: `packages/*`, or `!packages/old` for
    /// what is no member.
    pub fn add(&mut self, written: &str) {
        match written.trim().strip_prefix('!') {
            Some(negated) => self.exclude(negated),
            None => self.includes.extend(pattern(written)),
        }
    }

    pub fn exclude(&mut self, written: &str) {
        self.excludes.extend(pattern(written));
    }

    /// Whether any pattern names members.
    pub fn is_declared(&self) -> bool {
        !self.includes.is_empty()
    }

    pub fn leaves_out(&self, relative: &str) -> bool {
        leaves_out(relative, &self.excludes)
    }

    /// The directories under `root` that are members, in order, those that
    /// `is_skipped` tells of not looked into.
    pub fn directories(
        &self,
        root: &Path,
        is_skipped: fn(&Path) -> bool,
    ) -> Result<Vec<String>, Error> {
        if !self.is_declared() {
            return Ok(Vec::new());
        }
        let bounded = !self.includes.iter().any(|pattern| pattern.contains("**"));
        let depths = self.includes.iter().map(|it| it.split('/').count());
        let mut walk = walker(root);
        walk.max_depth(depths.max().filter(|_| bounded));
        walk.filter_entry(move |entry| {
            let is_directory = entry.file_type().is_some_and(|kind| kind.is_dir());
            !(is_directory && is_skipped(entry.path()))
        });
        let mut found = Vec::new();
        for entry in walk.build() {
            let entry =
                entry.map_err(|e| Error::new(format!("cannot walk `{}`: {e}", root.display())))?;
            let relative = relative_path(root, entry.path());
            if entry.file_type().is_some_and(|kind| kind.is_dir())
                && !relative.is_empty()
                && matches_any(&relative, &self.includes)
                && !self.leaves_out(&relative)
            {
                found.push(relative);
            }
        }
        found.sort();
        Ok(found)
    }
}

/// The pattern that is written, unless it says nothing.
fn pattern(written: &str) -> Option<String> {
    let pattern = written.trim().trim_start_matches("./");
    let pattern = pattern.trim_end_matches('/');
    (!pattern.is_empty()).then(|| pattern.to_owned())
}

/// Whether `relative` matches any of `patterns`, in which `**` stands for any
/// number of directories.
fn matches_any(relative: &str, patterns: &[String]) -> bool {
    let parts: Vec<&str> = relative.split('/').filter(|p| !p.is_empty()).collect();
    patterns.iter().any(|pattern| {
        let pat: Vec<&str> = pattern.split('/').filter(|p| !p.is_empty()).collect();
        path_glob_match(&pat, &parts)
    })
}

/// Whether `excludes` leave out `relative`: one matches it, or is a directory
/// around it.
pub(in crate::treesitter::lang) fn leaves_out(relative: &str, excludes: &[String]) -> bool {
    matches_any(relative, excludes)
        || excludes.iter().any(|pattern| {
            !has_wildcard(pattern)
                && relative
                    .strip_prefix(pattern.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

fn path_glob_match(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.first(), path.first()) {
        (None, None) => true,
        (Some(&"**"), _) => {
            path_glob_match(&pattern[1..], path)
                || (!path.is_empty() && path_glob_match(pattern, &path[1..]))
        }
        (Some(p), Some(s)) => wildcard_match(p, s) && path_glob_match(&pattern[1..], &path[1..]),
        _ => false,
    }
}

pub(in crate::treesitter::lang) fn has_wildcard(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// `*` and `?` matching, where neither crosses a path separator.
pub(in crate::treesitter::lang) fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut at, mut in_text) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    while in_text < text.len() {
        match pattern.get(at) {
            Some('*') => {
                star = Some(at);
                mark = in_text;
                at += 1;
            }
            Some('?') => {
                at += 1;
                in_text += 1;
            }
            Some(ch) if *ch == text[in_text] => {
                at += 1;
                in_text += 1;
            }
            _ => match star {
                Some(star) => {
                    at = star + 1;
                    mark += 1;
                    in_text = mark;
                }
                None => return false,
            },
        }
    }
    pattern[at..].iter().all(|ch| *ch == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matching_is_path_free() {
        assert!(!wildcard_match("crates/*", "crates"));
        assert!(wildcard_match("*", "crates"));
        assert!(!wildcard_match("crates?", "crates"));
        assert!(wildcard_match("crate?", "crates"));
        assert!(wildcard_match("c*", "crates"));
        assert!(!wildcard_match("d*", "crates"));
        assert!(wildcard_match("a*b*c", "axbyc"));
        assert!(wildcard_match("a*b*c", "abc"));
        assert!(!wildcard_match("a*b*c", "abd"));
    }
}
