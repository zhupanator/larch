//! No release may contain `larch-test-support`, nor the native code of `git2`,
//! which only it uses (ARCHITECTURE.md, "Dependency policy").

use std::{fs, path::Path};

/// The sections of `manifest` that name the dependency `name`.
fn sections(manifest: &str, name: &str) -> Vec<String> {
    let mut section = String::new();
    let mut found = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            line.trim_matches(['[', ']']).clone_into(&mut section);
        }
        let key = line.split(['.', '=', ' ']).next().unwrap_or_default();
        if key == name
            || section.ends_with(&format!("dependencies.{name}"))
            || line.contains(&format!("package = \"{name}\""))
        {
            found.push(section.clone());
        }
    }
    found
}

#[test]
fn only_tests_depend_on_the_native_git() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut users = 0;
    for entry in fs::read_dir(crates).expect("crates") {
        let entry = entry.expect("entry");
        let Ok(manifest) = fs::read_to_string(entry.path().join("Cargo.toml")) else {
            continue;
        };
        let name = entry.file_name();
        for section in sections(&manifest, "larch-test-support") {
            users += 1;
            let tests = section == "dev-dependencies" || section.ends_with(".dev-dependencies");
            assert!(tests, "{}: {section}", name.display());
        }
        let git = sections(&manifest, "git2");
        assert_eq!(
            !git.is_empty(),
            name == "larch-test-support",
            "{}",
            name.display()
        );
    }
    assert!(users >= 3, "the check found {users} users");
}
