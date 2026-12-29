//! Only a build with debug assertions leaves out forced flushes.

use larch_core::durable::RELEASE_ARGUMENTS;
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
        {
            command.env_remove(&name);
        }
    }
    let output = command
        .current_dir(package)
        // Nor may the developer's own configuration of Cargo decide.
        .env("CARGO_HOME", package.join("cargo-home"))
        .args(["run", "--quiet", "--offline"])
        .args(options)
        .output()
        .expect("cargo");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{options:?}: {errors}");
    String::from_utf8(output.stdout).expect("text")
}

/// A package named as larch's own, with its owner of flushes and its settings
/// of a release build, where it has any.
fn package() -> tempfile::TempDir {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest = fs::read_to_string(repository.join("Cargo.toml")).expect("a manifest");
    let manifest: toml_edit::DocumentMut = manifest.parse().expect("a manifest");
    let mut package: toml_edit::DocumentMut =
        "[package]\nname = \"larch-core\"\nedition = \"2024\"\n[workspace]\n"
            .parse()
            .expect("a manifest");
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
    directory
}

const ALL: &str = "[true, true, true]\n";
const NONE: &str = "[false, false, false]\n";

#[test]
fn a_release_build_asks_for_every_flush_and_a_debug_build_for_none() {
    let package = package();
    // `make release-driver` builds larch's own crates without optimization.
    let unoptimized = ["--release", "--config", "profile.release.opt-level=0"];
    assert_eq!(probe(package.path(), &["--release"]), ALL);
    assert_eq!(probe(package.path(), &unoptimized), ALL);
    assert_eq!(probe(package.path(), &[]), NONE);
}

#[test]
fn no_cargo_configuration_takes_the_flushes_from_what_ships() {
    let package = package();
    let configuration = package.path().join(".cargo/config.toml");
    fs::create_dir(package.path().join(".cargo")).expect("directory");
    for setting in ["release", "release.package.larch-core"] {
        let text = format!("[profile.{setting}]\ndebug-assertions = true\n");
        fs::write(&configuration, text).expect("configuration");
        // Without the arguments, this configuration does take them.
        assert_eq!(probe(package.path(), &["--release"]), NONE, "{setting}");
        let shipped = [&["--release"][..], &RELEASE_ARGUMENTS].concat();
        assert_eq!(probe(package.path(), &shipped), ALL, "{setting}");
    }
}
