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

/// The packages that hold a changed file, and every package built on one.
/// `packages` is each package with the workspace packages it depends on.
pub fn affected(changed: &[String], packages: &[(String, Vec<String>)]) -> BTreeSet<String> {
    let whole = |path: &String| {
        ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"].contains(&path.as_str())
            || path.starts_with(".cargo/")
    };
    let everything = changed.iter().any(whole);
    let mut affected: BTreeSet<String> = packages
        .iter()
        .filter(|(name, _)| {
            let directory = format!("crates/{name}/");
            everything || changed.iter().any(|path| path.starts_with(&directory))
        })
        .map(|(name, _)| name.clone())
        .collect();
    loop {
        let before = affected.len();
        for (name, dependencies) in packages {
            if dependencies.iter().any(|one| affected.contains(one)) {
                affected.insert(name.clone());
            }
        }
        if affected.len() == before {
            return affected;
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
    let changed = Git::new(host, root).changed()?;
    let affected = affected(&changed, &packages(root)?);
    if affected.is_empty() {
        println!("PASS: no changed file belongs to a package, so there is nothing to compile");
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
            Ended::Failed => return Err(format!("{} failed\n{}", step.name, last_lines(&log))),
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

    fn names(changed: &[&str]) -> Vec<String> {
        let packages = [
            ("core".to_owned(), vec![]),
            ("adapters".to_owned(), vec!["core".to_owned()]),
            ("cli".to_owned(), vec!["adapters".to_owned()]),
            ("lint".to_owned(), vec![]),
        ];
        let changed: Vec<String> = changed.iter().map(|path| (*path).to_owned()).collect();
        affected(&changed, &packages).into_iter().collect()
    }

    #[test]
    fn a_change_affects_every_package_built_on_it() {
        assert_eq!(
            names(&["crates/core/src/lib.rs"]),
            ["adapters", "cli", "core"]
        );
        assert_eq!(names(&["crates/lint/src/lib.rs"]), ["lint"]);
        assert_eq!(names(&["docs/linting.md"]), Vec::<String>::new());
        assert_eq!(names(&["Cargo.lock"]).len(), 4);
    }
}
