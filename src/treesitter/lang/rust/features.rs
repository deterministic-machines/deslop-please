//! Features that a workspace member asks of the members it depends on.
//!
//! Cargo builds a package once with the union of every request: its own
//! `[features]`, `features = [..]` on a dependency entry, and `dep/feature`
//! entries of a dependent. [`unify`] computes that union for the members of a
//! workspace, and [`requested_for`] reads it back for one package.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use toml::Value;

use super::cfg;
use crate::configuration::Configuration;

static REQUESTED: Mutex<BTreeMap<PathBuf, BTreeSet<String>>> = Mutex::new(BTreeMap::new());

const DEPENDENCY_TABLES: [&str; 3] = ["dependencies", "build-dependencies", "dev-dependencies"];

struct Member<'a> {
    directory: PathBuf,
    manifest: &'a Value,
    name: Option<&'a str>,
}

struct Spec<'a> {
    path: Option<&'a str>,
    package: Option<&'a str>,
    optional: bool,
    features: Vec<&'a str>,
}

/// The directories of the packages that `manifest` reaches by `path`,
/// whether it writes the path itself or inherits it from the workspace.
pub(crate) fn path_dependencies(
    root: &Path,
    root_manifest: &Value,
    directory: &Path,
    manifest: &Value,
) -> Vec<PathBuf> {
    let shared = root_manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Value::as_table);
    dependency_entries(manifest)
        .into_iter()
        .filter_map(|(dependency, entry)| {
            let (base, spec) = resolve_spec(root, directory, shared, dependency, entry);
            Some(base.join(spec.path?))
        })
        .collect()
}

/// The features that dependents request of the package in `directory`.
pub(crate) fn requested_for(directory: &Path) -> BTreeSet<String> {
    let key = key(directory);
    REQUESTED
        .lock()
        .ok()
        .and_then(|requested| requested.get(&key).cloned())
        .unwrap_or_default()
}

/// Work out, for every member, the features its dependents request.
pub(crate) fn unify(
    root: &Path,
    root_manifest: &Value,
    members: &[(PathBuf, Value)],
    configuration: &Configuration,
) {
    let members: Vec<Member> = members
        .iter()
        .map(|(directory, manifest)| Member {
            directory: directory.clone(),
            manifest,
            name: manifest
                .get("package")
                .and_then(|package| package.get("name"))
                .and_then(Value::as_str),
        })
        .collect();
    let by_directory: BTreeMap<PathBuf, usize> = members
        .iter()
        .enumerate()
        .map(|(index, member)| (key(&member.directory), index))
        .collect();
    let by_name: BTreeMap<&str, usize> = members
        .iter()
        .enumerate()
        .filter_map(|(index, member)| Some((member.name?, index)))
        .collect();
    let shared = root_manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Value::as_table);

    let mut requested = vec![BTreeSet::<String>::new(); members.len()];
    loop {
        let mut changed = false;
        for (index, member) in members.iter().enumerate() {
            let enabled =
                cfg::enabled_features_with(member.manifest, configuration, &requested[index]);
            for (dependency, entry) in dependency_entries(member.manifest) {
                let (base, spec) = resolve_spec(root, &member.directory, shared, dependency, entry);
                let target = match spec.path {
                    Some(path) => by_directory.get(&key(&base.join(path))),
                    None => by_name.get(spec.package.unwrap_or(dependency)),
                };
                let Some(&target) = target else { continue };
                for feature in requests(member.manifest, &enabled, dependency, &spec) {
                    changed |= requested[target].insert(feature);
                }
            }
        }
        if !changed {
            break;
        }
    }
    if let Ok(mut store) = REQUESTED.lock() {
        for (member, features) in members.iter().zip(requested) {
            store.insert(key(&member.directory), features);
        }
    }
}

fn dependency_entries(manifest: &Value) -> Vec<(&str, &Value)> {
    let mut tables: Vec<&Value> = Vec::new();
    for name in DEPENDENCY_TABLES {
        tables.extend(manifest.get(name));
    }
    if let Some(targets) = manifest.get("target").and_then(Value::as_table) {
        for target in targets.values() {
            for name in DEPENDENCY_TABLES {
                tables.extend(target.get(name));
            }
        }
    }
    tables
        .into_iter()
        .filter_map(Value::as_table)
        .flatten()
        .map(|(name, spec)| (name.as_str(), spec))
        .collect()
}

/// The directory that the `path` of an entry is relative to, and the entry
/// with the fields it inherits from `[workspace.dependencies]` merged in.
fn resolve_spec<'a>(
    root: &'a Path,
    directory: &'a Path,
    shared: Option<&'a toml::Table>,
    dependency: &str,
    entry: &'a Value,
) -> (&'a Path, Spec<'a>) {
    let own = Spec {
        path: entry.get("path").and_then(Value::as_str),
        package: entry.get("package").and_then(Value::as_str),
        optional: entry
            .get("optional")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        features: strings(entry.get("features")),
    };
    let inherits = entry.get("workspace").and_then(Value::as_bool) == Some(true);
    let base = shared
        .and_then(|shared| shared.get(dependency))
        .filter(|_| inherits);
    let Some(base) = base else {
        return (directory, own);
    };
    let mut features = strings(base.get("features"));
    features.extend(own.features);
    (
        root,
        Spec {
            path: base.get("path").and_then(Value::as_str),
            package: base.get("package").and_then(Value::as_str),
            optional: own.optional,
            features,
        },
    )
}

fn strings(value: Option<&Value>) -> Vec<&str> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// The features that one dependency entry of `manifest` asks of its target.
fn requests(
    manifest: &Value,
    enabled: &BTreeSet<String>,
    dependency: &str,
    spec: &Spec,
) -> Vec<String> {
    let table = manifest.get("features").and_then(Value::as_table);
    let entries = enabled
        .iter()
        .filter_map(|feature| table?.get(feature)?.as_array())
        .flatten()
        .filter_map(Value::as_str);
    let enabling = format!("dep:{dependency}");
    let plain = format!("{dependency}/");
    let weak = format!("{dependency}?/");
    let mut out = Vec::new();
    let mut active = !spec.optional || enabled.contains(dependency);
    let mut weak_features = Vec::new();
    for entry in entries {
        if entry == enabling {
            active = true;
        } else if let Some(feature) = entry.strip_prefix(&plain) {
            active = true;
            out.push(feature.to_owned());
        } else if let Some(feature) = entry.strip_prefix(&weak) {
            weak_features.push(feature.to_owned());
        }
    }
    if active {
        out.extend(weak_features);
        out.extend(spec.features.iter().map(|feature| (*feature).to_owned()));
    }
    out
}

fn key(directory: &Path) -> PathBuf {
    std::fs::canonicalize(directory).unwrap_or_else(|_| lexical(directory))
}

pub(crate) fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

thread_local! {
    static FEATURES: RefCell<BTreeMap<(PathBuf, String), BTreeSet<String>>> =
        const { RefCell::new(BTreeMap::new()) };
}

/// The features enabled for the package that owns `file`.
pub(crate) fn features_for_file(file: &Path, cargo: &Configuration) -> BTreeSet<String> {
    let Some(manifest) = nearest_manifest(file) else {
        return cargo.feature_names().clone();
    };
    let key = format!("{cargo}");
    FEATURES.with(|cache| {
        if let Some(features) = cache.borrow().get(&(manifest.clone(), key.clone())) {
            return features.clone();
        }
        let features = std::fs::read_to_string(&manifest)
            .ok()
            .and_then(|text| toml::from_str::<toml::Value>(&text).ok())
            .map_or_else(
                || cargo.feature_names().clone(),
                |value| {
                    let requested = manifest.parent().map(requested_for).unwrap_or_default();
                    cfg::enabled_features_with(&value, cargo, &requested)
                },
            );
        cache.borrow_mut().insert((manifest, key), features.clone());
        features
    })
}

/// The closest `Cargo.toml` above `file`.
pub(crate) fn nearest_manifest(file: &Path) -> Option<PathBuf> {
    let mut directory = file.parent();
    while let Some(current) = directory {
        let candidate = current.join("Cargo.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        directory = current.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_for_a_file_come_from_its_package_manifest() {
        let directory =
            std::env::temp_dir().join(format!("deslop-rust-cfg-features-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("Cargo.toml"),
            "[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n[features]\ndefault = [\"on\"]\non = []\noff = []\n",
        )
        .unwrap();
        let file = directory.join("src/lib.rs");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "").unwrap();
        let cargo = Configuration::default();
        assert_eq!(
            features_for_file(&file, &cargo)
                .into_iter()
                .collect::<Vec<_>>(),
            ["default", "on"]
        );
        // The cache answers the same way on the second call.
        assert!(features_for_file(&file, &cargo).contains("on"));
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
