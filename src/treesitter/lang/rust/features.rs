//! Features that a workspace member asks of the members it depends on.
//!
//! Cargo builds a package once with the union of every request: its own
//! `[features]`, `features = [..]` on a dependency entry, and `dep/feature`
//! entries of a dependent. [`unify`] computes that union for the members of a
//! workspace, and [`requested_for`] reads it back for one package.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use toml::Value;

use super::cfg::{self, CfgContext};
use crate::configuration::Configuration;

static REQUESTED: Mutex<BTreeMap<PathBuf, BTreeSet<String>>> = Mutex::new(BTreeMap::new());

const DEPENDENCY_TABLES: [&str; 3] = ["dependencies", "build-dependencies", "dev-dependencies"];

struct Member<'a> {
    directory: PathBuf,
    manifest: &'a Value,
}

struct Spec<'a> {
    path: Option<&'a str>,
    package: Option<&'a str>,
    git: Option<&'a str>,
    registry: Option<&'a str>,
    optional: bool,
    features: Vec<&'a str>,
}

/// The directories of the packages that `manifest` reaches by `path`,
/// whether it writes the path itself or inherits it from the workspace, in
/// any of its dependency tables.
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
    // Cargo makes a member of a path dependency for any target, not only
    // the checked one.
    dependency_entries(manifest, &|_| true)
        .into_iter()
        .filter_map(|(dependency, entry)| {
            let (base, spec) = resolve_spec(root, directory, shared, dependency, entry);
            Some(base.join(spec.path?))
        })
        .collect()
}

/// The dependencies `manifest` renames with `package = ".."`, as the name
/// its code writes (with `-` normalised to `_`, as a crate name is) and
/// the package that name stands for, in any dependency table, target
/// tables included, and inherited from `[workspace.dependencies]` alike.
pub(crate) fn renamed_dependencies(
    root: &Path,
    root_manifest: &Value,
    directory: &Path,
    manifest: &Value,
) -> Vec<(String, String)> {
    let shared = root_manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Value::as_table);
    dependency_entries(manifest, &|_| true)
        .into_iter()
        .filter_map(|(dependency, entry)| {
            let (_, spec) = resolve_spec(root, directory, shared, dependency, entry);
            let package = spec.package?;
            Some((dependency.replace('-', "_"), package.to_owned()))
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
        })
        .collect();
    let by_directory: BTreeMap<PathBuf, usize> = members
        .iter()
        .enumerate()
        .map(|(index, member)| (key(&member.directory), index))
        .collect();
    let shared = root_manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("dependencies"))
        .and_then(Value::as_table);
    let patches = root_manifest.get("patch").and_then(Value::as_table);
    let context = CfgContext::new(configuration, BTreeSet::new());
    let per_target = resolves_per_target(root_manifest);
    let selected = |key: &str| !per_target || context.selects_target(configuration, key);

    // Which member each dependency entry names is fixed, so it is resolved
    // once, and a member is looked at again only when its requests grow: a
    // chain of several hundred members then costs one pass, not one per link.
    let edges: Vec<Vec<(&str, Spec, usize)>> = members
        .iter()
        .map(|member| {
            dependency_entries(member.manifest, &selected)
                .into_iter()
                .filter_map(|(dependency, entry)| {
                    let (base, spec) =
                        resolve_spec(root, &member.directory, shared, dependency, entry);
                    let directory = match spec.path {
                        Some(path) => base.join(path),
                        None => root.join(patched_path(patches, dependency, &spec)?),
                    };
                    let target = *by_directory.get(&key(&directory))?;
                    Some((dependency, spec, target))
                })
                .collect()
        })
        .collect();
    let mut requested = vec![BTreeSet::<String>::new(); members.len()];
    let mut queued = vec![true; members.len()];
    let mut queue: VecDeque<usize> = (0..members.len()).collect();
    while let Some(index) = queue.pop_front() {
        queued[index] = false;
        let manifest = members[index].manifest;
        let enabled = cfg::enabled_features_with(manifest, configuration, &requested[index]);
        for (dependency, spec, target) in &edges[index] {
            for feature in requests(manifest, &enabled, dependency, spec) {
                if requested[*target].insert(feature) && !queued[*target] {
                    queued[*target] = true;
                    queue.push_back(*target);
                }
            }
        }
    }
    if let Ok(mut store) = REQUESTED.lock() {
        for (member, features) in members.iter().zip(requested) {
            store.insert(key(&member.directory), features);
        }
    }
}

/// Whether Cargo's feature resolver 2 or later builds the workspace: it
/// leaves out what a dependency for another target asks for, which
/// resolver 1 unifies regardless. Resolver 2 is the default from edition
/// 2021 on, but a virtual workspace has no edition and defaults to 1.
fn resolves_per_target(root_manifest: &Value) -> bool {
    let package = root_manifest.get("package");
    let resolver = root_manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("resolver"))
        .or_else(|| package?.get("resolver"))
        .and_then(Value::as_str);
    if let Some(resolver) = resolver {
        return resolver != "1";
    }
    let edition = package.and_then(|package| package.get("edition"));
    let edition = match edition {
        Some(edition) if edition.get("workspace").is_some() => root_manifest
            .get("workspace")
            .and_then(|workspace| workspace.get("package"))
            .and_then(|package| package.get("edition")),
        other => other,
    };
    edition
        .and_then(Value::as_str)
        .and_then(|edition| edition.parse::<u32>().ok())
        .is_some_and(|edition| edition >= 2021)
}

/// The path, relative to the workspace root, that a `[patch]` of the root
/// manifest puts in place of a dependency without a `path` of its own. Such
/// a dependency is a different package from a member of the same name
/// unless a patch for its source says otherwise. A patch whose version does
/// not fit the requirement goes unused in Cargo, which is not checked here.
fn patched_path<'a>(
    patches: Option<&'a toml::Table>,
    dependency: &str,
    spec: &Spec,
) -> Option<&'a str> {
    let source = spec.git.or(spec.registry).unwrap_or("crates-io");
    let name = spec.package.unwrap_or(dependency);
    patches?
        .get(source)?
        .as_table()?
        .iter()
        .find(|(key, patch)| patch.get("package").and_then(Value::as_str).unwrap_or(key) == name)?
        .1
        .get("path")?
        .as_str()
}

/// The entries of every dependency table of `manifest`, and of every
/// `[target.<key>]` table whose key `selected` accepts.
fn dependency_entries<'a>(
    manifest: &'a Value,
    selected: &dyn Fn(&str) -> bool,
) -> Vec<(&'a str, &'a Value)> {
    let mut tables: Vec<&Value> = Vec::new();
    for name in DEPENDENCY_TABLES {
        tables.extend(manifest.get(name));
    }
    if let Some(targets) = manifest.get("target").and_then(Value::as_table) {
        for (key, target) in targets {
            if !selected(key) {
                continue;
            }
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
    let field = |entry: &'a Value, name: &str| entry.get(name).and_then(Value::as_str);
    let own = Spec {
        path: field(entry, "path"),
        package: field(entry, "package"),
        git: field(entry, "git"),
        registry: field(entry, "registry"),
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
            path: field(base, "path"),
            package: field(base, "package"),
            git: field(base, "git"),
            registry: field(base, "registry"),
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
    // An optional dependency has a feature of its own name unless some
    // feature names it as `dep:<name>`; then a feature of that name, if
    // any, is an ordinary one that does not turn the dependency on.
    let implicit = !table.is_some_and(|table| {
        table
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .any(|entry| entry.as_str() == Some(enabling.as_str()))
    });
    let mut out = Vec::new();
    let mut active = !spec.optional || implicit && enabled.contains(dependency);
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

    fn manifest(text: &str) -> Value {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn a_feature_requested_down_a_long_chain_listed_backwards_reaches_its_end() {
        let root = std::env::temp_dir().join(format!("deslop-rust-chain-{}", std::process::id()));
        let length = 400;
        let members: Vec<(PathBuf, Value)> = (0..length)
            .rev()
            .map(|index| {
                let next = index + 1;
                let text = if next < length {
                    format!(
                        "[package]\nname = \"c{index}\"\n[features]\nf = [\"c{next}/f\"]\n\
                         [dependencies]\nc{next} = {{ path = \"../c{next}\" }}\n"
                    )
                } else {
                    format!("[package]\nname = \"c{index}\"\n[features]\nf = []\n")
                };
                (root.join(format!("c{index}")), manifest(&text))
            })
            .collect();
        let mut configuration = Configuration::default();
        configuration.features("f");
        unify(&root, &manifest("[workspace]\n"), &members, &configuration);
        let last = root.join(format!("c{}", length - 1));
        assert_eq!(requested_for(&last).into_iter().collect::<Vec<_>>(), ["f"]);
    }

    #[test]
    fn manifests_of_the_wrong_shape_request_nothing_and_do_not_panic() {
        let root = std::env::temp_dir().join(format!("deslop-rust-odd-{}", std::process::id()));
        let odd = [
            "dependencies = 3\ntarget = \"x\"\nfeatures = []\n",
            "[dependencies]\nb = 5\nc = { path = 7, features = \"gate\", optional = \"yes\" }\n",
            "[target.\"cfg(\"]\ndependencies = { b = { path = \"../b\", features = [1, \"x\"] } }\n",
            "[dependencies]\nb = { workspace = true }\nd = { workspace = \"yes\" }\n\
             [features]\ndefault = 4\nx = [\"b?/\", \"/\", \"dep:\"]\n",
            "[dependencies]\nb = { path = \"../../../../../../../../b\" }\n",
        ];
        let members: Vec<(PathBuf, Value)> = odd
            .iter()
            .enumerate()
            .map(|(index, text)| (root.join(format!("m{index}")), manifest(text)))
            .chain([(root.join("b"), manifest("[package]\nname = \"b\"\n"))])
            .collect();
        let root_manifest = manifest(
            "[workspace]\nresolver = 2\ndependencies = { b = 3 }\npatch = { crates-io = 1 }\n",
        );
        unify(&root, &root_manifest, &members, &Configuration::default());
        assert!(requested_for(&root.join("b")).is_subset(&["x".to_owned()].into()));
    }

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
