//! No release may contain `larch-test-support`, nor the native code of `git2`,
//! which only it uses (ARCHITECTURE.md, "Dependency policy"), nor the native code of
//! `larch-unit-test-starts`, which stands in for functions of libc. `Cargo.lock` holds
//! every edge of the graph, also those between crates that aren't larch's; the
//! manifests of larch's crates tell which edges are for tests alone.

use std::{collections::BTreeSet, fs, path::Path};

/// The packages of `lock` that depend on `name`.
fn dependents(lock: &str, name: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for package in lock.split("[[package]]").skip(1) {
        let mut lines = package.lines().map(str::trim);
        let user = lines
            .find_map(|line| line.strip_prefix("name = "))
            .expect("a name");
        // `"git2",`, or with its version where there are several.
        let needs = |line: &str| {
            line.strip_prefix('"')
                .and_then(|line| line.split(['"', ' ']).next())
                == Some(name)
        };
        if lines.any(needs) {
            found.insert(user.trim_matches('"').to_owned());
        }
    }
    found
}

/// The tables of `manifest`, also those of a target, that name `name`.
fn tables(manifest: &toml::Table, name: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (key, value) in manifest {
        let Some(table) = value.as_table() else {
            continue;
        };
        if key.ends_with("dependencies") {
            if table.contains_key(name) {
                found.push(key.clone());
            }
        } else {
            found.extend(tables(table, name));
        }
    }
    found
}

#[test]
fn only_tests_depend_on_the_native_git() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock = fs::read_to_string(root.join("Cargo.lock")).expect("Cargo.lock");
    let only = |name: &str| BTreeSet::from([name.to_owned()]);
    assert_eq!(dependents(&lock, "libgit2-sys"), only("git2"));
    assert_eq!(dependents(&lock, "git2"), only("larch-test-support"));
    assert!(dependents(&lock, "larch-test-support").contains("larch-cli"));
    only_for_tests(&root, &lock, "larch-test-support");
}

#[test]
fn only_the_tests_of_larch_cli_have_the_guard_of_starts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock = fs::read_to_string(root.join("Cargo.lock")).expect("Cargo.lock");
    let users = dependents(&lock, "larch-unit-test-starts");
    assert_eq!(users, BTreeSet::from(["larch-cli".to_owned()]));
    only_for_tests(&root, &lock, "larch-unit-test-starts");
}

/// Each crate that depends on `name` does so for its tests alone.
fn only_for_tests(root: &Path, lock: &str, name: &str) {
    for user in dependents(lock, name) {
        let manifest = root.join("crates").join(&user).join("Cargo.toml");
        let manifest = fs::read_to_string(manifest).expect("a crate of larch");
        let manifest = manifest.parse().expect("a manifest");
        let found = tables(&manifest, name);
        // None under its name means that it goes by another.
        assert!(!found.is_empty(), "{user}");
        assert!(
            found.iter().all(|table| table == "dev-dependencies"),
            "{user}: {found:?}"
        );
    }
}

#[test]
fn an_edge_through_another_crate_is_found() {
    let lock = "[[package]]\nname = \"between\"\ndependencies = [\n \"git2 0.22.0\",\n]\n\
                [[package]]\nname = \"larch-cli\"\ndependencies = [\n \"between\",\n \"git2x\",\n]\n";
    assert_eq!(
        dependents(lock, "git2"),
        BTreeSet::from(["between".to_owned()])
    );
}

#[test]
fn an_edge_for_one_target_is_found() {
    let manifest = "[dev-dependencies]\nx.workspace = true\n\
                    [target.'cfg(unix)'.dependencies]\n\"x\".workspace = true\n";
    let found = tables(&manifest.parse().expect("a manifest"), "x");
    assert_eq!(found, ["dev-dependencies", "dependencies"]);
}
