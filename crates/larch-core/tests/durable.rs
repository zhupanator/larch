//! Only a build with debug assertions leaves out forced flushes.

use std::{fs, path::Path, process::Command};

/// Prints whether each flush of `/dev/null` was refused. No system can flush
/// it, so a refusal shows that the operating system was asked.
const PROBE: &str = r#"
#[path = "durable.rs"]
#[allow(dead_code)]
mod durable;

fn main() {
    let path = std::path::Path::new("/dev/null");
    let file = std::fs::File::open(path).expect("a file");
    let asked = [
        durable::flush(&file).is_err(),
        durable::flush_data(&file).is_err(),
        durable::flush_directory(path).is_err(),
    ];
    println!("{asked:?}");
}
"#;

/// What the probe prints, built and run by Cargo with `options`.
fn probe(package: &Path, options: &[&str]) -> String {
    let mut command = Command::new("cargo");
    // A coverage run's settings would write this program's counters to its own.
    for (name, _) in std::env::vars_os() {
        let text = name.to_string_lossy();
        if ["CARGO_", "RUSTFLAGS", "RUSTC", "LLVM_", "__CARGO"]
            .iter()
            .any(|prefix| text.starts_with(prefix))
            && text != "CARGO_HOME"
        {
            command.env_remove(&name);
        }
    }
    let output = command
        .current_dir(package)
        .args(["run", "--quiet", "--offline"])
        .args(options)
        .output()
        .expect("cargo");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{options:?}: {errors}");
    String::from_utf8(output.stdout).expect("text")
}

#[test]
fn a_release_build_asks_for_every_flush_whatever_the_environment_says() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest = fs::read_to_string(repository.join("Cargo.toml")).expect("a manifest");
    let manifest: toml_edit::DocumentMut = manifest.parse().expect("a manifest");
    let mut package: toml_edit::DocumentMut =
        "[package]\nname = \"probe\"\nedition = \"2024\"\n[workspace]\n"
            .parse()
            .expect("a manifest");
    // Larch's own settings of a release build, where it has any.
    if let Some(release) = manifest["profile"].get("release") {
        package["profile"]["release"] = release.clone();
    }
    let directory = tempfile::tempdir().expect("directory");
    let root = directory.path();
    fs::create_dir(root.join("src")).expect("directory");
    fs::write(root.join("Cargo.toml"), package.to_string()).expect("manifest");
    fs::write(root.join("src/main.rs"), PROBE).expect("probe");
    let owner = repository.join("crates/larch-core/src/durable.rs");
    fs::copy(owner, root.join("src/durable.rs")).expect("the owner");

    let all = "[true, true, true]\n";
    // `make release-driver` builds larch's own crates without optimization.
    let unoptimized = ["--release", "--config", "profile.release.opt-level=0"];
    assert_eq!(probe(root, &["--release"]), all);
    assert_eq!(probe(root, &unoptimized), all);
    assert_eq!(probe(root, &[]), "[false, false, false]\n");
}

/// The owner has no switch that a release build could read.
#[test]
fn the_owner_reads_no_setting() {
    let owner = include_str!("../src/durable.rs");
    assert!(!owner.contains("env"), "{owner}");
}
