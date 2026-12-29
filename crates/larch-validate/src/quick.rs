//! `make validate-quick`: Clippy and tests of what a change affects. The
//! Makefile has run the linters by now, and this gives no receipt.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::children;
use crate::git::Git;
use crate::host::{Ended, Host, Step};
use crate::pins::TEST_THREADS;
use crate::worker::{last_lines, memory_kib};

/// Files that every package is built or tested with.
fn is_for_all(path: &str) -> bool {
    [
        "Cargo.toml",
        "Cargo.lock",
        "clippy.toml",
        "rust-toolchain.toml",
    ]
    .contains(&path)
        || [".cargo/", "fixtures/", "test_data/"]
            .iter()
            .any(|directory| path.starts_with(directory))
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The packages that the changed files affect, and the changed files that
/// affect none. A package is affected by its own files, by a file outside
/// `crates/` that its Rust files name, and by the packages it is built on.
/// `packages` is each package with the workspace packages it depends on, and
/// `named` is what `Git::named` found.
pub fn affected(
    changed: &[String],
    packages: &[(String, Vec<String>)],
    named: &[(String, String)],
) -> (BTreeSet<String>, Vec<String>) {
    let mut affected = BTreeSet::new();
    let mut untested = Vec::new();
    for path in changed {
        let outside = !path.starts_with("crates/");
        let before = untested.len();
        untested.push(path.clone());
        for (package, _) in packages {
            let directory = format!("crates/{package}/");
            // Where one name is a part of another, git reports the longer one.
            let is_named = || {
                named.iter().any(|(file, name)| {
                    file.starts_with(&directory) && name.contains(file_name(path))
                })
            };
            if is_for_all(path) || path.starts_with(&directory) || outside && is_named() {
                affected.insert(package.clone());
                untested.truncate(before);
            }
        }
    }
    loop {
        let before = affected.len();
        for (name, dependencies) in packages {
            if dependencies.iter().any(|one| affected.contains(one)) {
                affected.insert(name.clone());
            }
        }
        if affected.len() == before {
            return (affected, untested);
        }
    }
}

/// The packages of the workspace, from the manifests in `crates/`. Each names
/// a workspace package it depends on at the start of a line.
fn packages(root: &Path) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut packages = Vec::new();
    let entries = fs::read_dir(root.join("crates")).map_err(|error| error.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let Ok(manifest) = fs::read_to_string(entry.path().join("Cargo.toml")) else {
            continue;
        };
        let dependencies = manifest
            .lines()
            .filter(|line| line.starts_with("larch-"))
            .filter_map(|line| line.split(['.', ' ', '=']).next())
            .map(ToOwned::to_owned)
            .collect();
        packages.push((
            entry.file_name().to_string_lossy().into_owned(),
            dependencies,
        ));
    }
    Ok(packages)
}

pub fn run(host: &dyn Host, root: &Path, memory_limit_kib: u64) -> Result<(), String> {
    let git = Git::new(host, root);
    let changed = git.changed()?;
    let outside: BTreeSet<&str> = changed
        .iter()
        .filter(|path| !path.starts_with("crates/") && !is_for_all(path))
        .map(|path| file_name(path))
        .collect();
    let named = if outside.is_empty() {
        Vec::new()
    } else {
        git.named(&outside.into_iter().collect::<Vec<_>>())?
    };
    let (affected, untested) = affected(&changed, &packages(root)?, &named);
    if !untested.is_empty() {
        println!(
            "no test is run for these, which no package holds or names: {}",
            untested.join(", ")
        );
    }
    if affected.is_empty() {
        println!("PASS: no changed file affects a package, so there is nothing to compile");
        return Ok(());
    }
    let list: Vec<&str> = affected.iter().map(String::as_str).collect();
    println!("affected packages: {}", list.join(", "));
    let directory = root.join("target/validate/quick");
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    // What a quick run that was killed has left would hold the build directory.
    children::stop(host, &directory)?;
    let threads = TEST_THREADS.to_string();
    let selected: Vec<&str> = affected
        .iter()
        .flat_map(|name| ["--package", name.as_str()])
        .collect();
    let step = |name: &str, command: &str, end: &[&str]| {
        let mut argv: Vec<&str> = vec!["cargo", command];
        argv.extend(selected.iter().copied());
        argv.extend(end.iter().copied());
        Step::new(name, root, &argv)
    };
    let steps = [
        step(
            "clippy",
            "clippy",
            &[
                "--all-targets",
                "--all-features",
                "--locked",
                "--",
                "-D",
                "warnings",
            ],
        ),
        step(
            "tests",
            "test",
            &[
                "--all-features",
                "--locked",
                "--no-fail-fast",
                "--",
                "--test-threads",
                &threads,
            ],
        ),
    ];
    for step in &steps {
        let log = directory.join(format!("{}.log", step.name));
        println!("{} started, log {}", step.name, log.display());
        let ended = host.run(step, &log, &mut |root, processes| {
            let running = children::family(root, processes);
            if memory_kib(processes) <= memory_limit_kib {
                return children::record(&directory, &running).is_ok();
            }
            host.signal(
                "-KILL",
                &running.iter().map(|process| process.pid).collect(),
            );
            false
        });
        children::stop(host, &directory)?;
        match ended? {
            Ended::Passed => println!("{} passed", step.name),
            Ended::Failed(_) => return Err(format!("{} failed\n{}", step.name, last_lines(&log))),
            Ended::Stopped => {
                return Err(format!(
                    "{} was stopped to protect the machine, not for a fault of the code",
                    step.name
                ));
            }
        }
    }
    println!("PASS: this is no full validation and gives no receipt; run `make validate`");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;

    /// The affected packages, and the files that affect none.
    fn names(changed: &[&str]) -> (Vec<String>, Vec<String>) {
        let packages = [
            ("core".to_owned(), vec![]),
            ("adapters".to_owned(), vec!["core".to_owned()]),
            ("cli".to_owned(), vec!["adapters".to_owned()]),
            ("lint".to_owned(), vec![]),
        ];
        let changed: Vec<String> = changed.iter().map(|path| (*path).to_owned()).collect();
        let named = [
            ("crates/adapters/src/pins.rs", "Makefile"),
            ("crates/lint/tests/docs.rs", "rust-linting.md"),
        ]
        .map(|(file, name)| (file.to_owned(), name.to_owned()));
        let (affected, untested) = affected(&changed, &packages, &named);
        (affected.into_iter().collect(), untested)
    }

    #[test]
    fn a_change_affects_every_package_built_on_it() {
        assert_eq!(
            names(&["crates/core/src/lib.rs"]).0,
            ["adapters", "cli", "core"]
        );
        assert_eq!(names(&["crates/lint/src/lib.rs"]).0, ["lint"]);
        for path in ["Cargo.lock", "fixtures/plan.md", "test_data/git/refs.tar"] {
            assert_eq!(names(&[path]).0.len(), 4, "{path}");
        }
    }

    #[test]
    fn a_file_that_a_package_names_affects_it_and_what_is_built_on_it() {
        assert_eq!(names(&["Makefile"]).0, ["adapters", "cli"]);
        assert_eq!(names(&["docs/linting.md"]).0, ["lint"]);
        let (affected, untested) = names(&["docs/other.md", "Makefile"]);
        assert_eq!(affected, ["adapters", "cli"]);
        assert_eq!(untested, ["docs/other.md"]);
    }

    #[test]
    fn a_run_tests_the_package_that_embeds_a_changed_file() {
        let root = tempfile::tempdir().expect("root");
        for name in ["larch-a", "larch-b"] {
            let directory = root.path().join("crates").join(name);
            fs::create_dir_all(&directory).expect("directory");
            fs::write(directory.join("Cargo.toml"), "").expect("manifest");
        }
        let host = FakeHost::default();
        host.answers(|line| {
            let text = match line {
                _ if line.starts_with("git diff") => "ci/ci.yaml\n",
                _ if line.starts_with("git grep") && line.contains("-e ci.yaml --") => {
                    "crates/larch-a/src/pins.rs\0ci.yaml\n"
                }
                _ => "",
            };
            Some((Some(0), text.to_owned()))
        });
        run(&host, root.path(), 1).expect("a pass");
        assert!(host.was_asked("cargo test --package larch-a --all-features"));
        assert!(!host.was_asked("larch-b"));
    }

    #[test]
    fn a_search_that_was_interrupted_is_not_one_that_found_nothing() {
        let root = tempfile::tempdir().expect("root");
        fs::create_dir(root.path().join("crates")).expect("directory");
        let search = |code: Option<i32>| {
            let host = FakeHost::default();
            host.answers(move |line| match line {
                _ if line.starts_with("git diff") => Some((Some(0), "ci/ci.yaml\n".to_owned())),
                _ if line.starts_with("git grep") => Some((code, String::new())),
                _ => None,
            });
            run(&host, root.path(), 1)
        };
        assert_eq!(search(Some(1)), Ok(()));
        for code in [None, Some(2), Some(128)] {
            let why = search(code).expect_err("no search");
            assert!(why.starts_with("git grep failed with"), "{why}");
        }
    }
}
