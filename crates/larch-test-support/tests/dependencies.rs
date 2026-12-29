//! No release may contain `larch-test-support`, nor the native code of `git2`,
//! which only it uses (ARCHITECTURE.md, "Dependency policy"). `Cargo.lock` holds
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

/// The sections of `manifest` that name the dependency `name`.
fn sections(manifest: &str, name: &str) -> Vec<String> {
    let mut section = String::new();
    let mut found = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            line.trim_matches(['[', ']']).clone_into(&mut section);
        }
        let key = line.split(['.', '=', ' ']).next().unwrap_or_default();
        if key == name || section.ends_with(&format!("dependencies.{name}")) {
            found.push(section.clone());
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
    let users = dependents(&lock, "larch-test-support");
    assert!(users.contains("larch-cli"), "{users:?}");
    for user in users {
        let manifest = root.join("crates").join(&user).join("Cargo.toml");
        let manifest = fs::read_to_string(manifest).expect("a crate of larch");
        let found = sections(&manifest, "larch-test-support");
        // None under its name means that it goes by another.
        assert!(!found.is_empty(), "{user}");
        for section in found {
            let tests = section == "dev-dependencies" || section.ends_with(".dev-dependencies");
            assert!(tests, "{user}: {section}");
        }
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
