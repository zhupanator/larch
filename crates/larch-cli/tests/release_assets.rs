//! Black-box coverage for release asset construction and validation.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use assert_cmd::Command as AssertCommand;
use tempfile::TempDir;

#[path = "../../larch-adapters/tests/support/release_asset_checks.rs"]
mod checks;

use checks::{
    SOURCE_COMMIT, TAG, TARGETS, VERSION, collect_args, fixture, write_binary, write_inputs,
    write_license,
};

/// The program that these cases and the shared ones run.
fn larch() -> AssertCommand {
    AssertCommand::cargo_bin("larch").expect("larch binary")
}

#[test]
fn package_matches_golden_bytes_and_is_deterministic() {
    let root = TempDir::new().expect("temp");
    let (binary, license) = write_inputs(root.path());
    let first = root.path().join("first");
    let second = root.path().join("second");
    for output in [&first, &second] {
        larch()
            .args(package_args(&binary, &license, output, TARGETS[0]))
            .assert()
            .success();
    }
    let archive = first.join(format!("larch-v{VERSION}-{}.tar.gz", TARGETS[0]));
    let fragment = first.join(format!("larch-v{VERSION}-{}.asset.json", TARGETS[0]));
    assert_eq!(fs::read(&archive).expect("archive"), golden_archive_bytes());
    assert_eq!(
        fs::read(&fragment).expect("fragment"),
        fs::read(fixture("release-asset-golden.asset.json")).expect("golden")
    );
    assert_eq!(
        fs::read(&archive).expect("first"),
        fs::read(second.join(format!("larch-v{VERSION}-{}.tar.gz", TARGETS[0]))).expect("second")
    );
}

#[test]
fn package_rejects_wrong_version_and_unsupported_target() {
    let root = TempDir::new().expect("temp");
    let license = write_license(root.path());
    let binary = write_binary(root.path(), "9.9.9");
    larch()
        .args(package_args(
            &binary,
            &license,
            &root.path().join("out"),
            TARGETS[0],
        ))
        .assert()
        .failure()
        .stderr(predicates::str::contains("requested version"));
    let (binary, license) = write_inputs(root.path());
    larch()
        .args(package_args(
            &binary,
            &license,
            &root.path().join("bad-target"),
            "wasm32-unknown-unknown",
        ))
        .assert()
        .failure()
        .stderr(predicates::str::contains("unsupported release target"));
}

#[test]
fn package_rejects_unsafe_inputs_and_output_roots() {
    let root = TempDir::new().expect("temp");
    let (binary, license) = write_inputs(root.path());
    fs::write(&binary, "").expect("empty binary");
    larch()
        .args(package_args(
            &binary,
            &license,
            &root.path().join("empty-binary"),
            TARGETS[0],
        ))
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "release executable must not be empty",
        ));

    let (binary, license) = write_inputs(root.path());
    let empty_license = root.path().join("empty-license");
    fs::write(&empty_license, "").expect("empty license");
    larch()
        .args(package_args(
            &binary,
            &empty_license,
            &root.path().join("empty-license-output"),
            TARGETS[0],
        ))
        .assert()
        .failure()
        .stderr(predicates::str::contains("license must not be empty"));

    let output_file = root.path().join("output-file");
    fs::write(&output_file, "not a directory\n").expect("output file");
    larch()
        .args(package_args(&binary, &license, &output_file, TARGETS[0]))
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "asset output root must be a real directory",
        ));
}

/// A GitHub that serves the release under any name of the repository, as its
/// redirects do, and whose attestations name the repositories in `published`
/// (the immutable release) and `built` (the assets).
#[cfg(unix)]
struct SignedRelease {
    _temp: TempDir,
    root: PathBuf,
}

#[cfg(unix)]
impl SignedRelease {
    fn new() -> Self {
        let temp = TempDir::new().expect("temp");
        // The bootstrap refuses a symlinked ancestor, as macOS's `/var` is.
        let root = fs::canonicalize(temp.path()).expect("root");
        let script = |path: &Path, text: &str| {
            use std::os::unix::fs::PermissionsExt;
            fs::write(path, text).expect("script");
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
        };
        let binary = root.join("larch");
        let identity = format!(
            r#"{{"schema_version":1,"version":"{VERSION}","target":"{}"}}"#,
            TARGETS[0]
        );
        script(
            &binary,
            &format!(
                "#!/bin/sh\ncase \"$1\" in --version) echo 'larch {VERSION}' ;; accounts) echo \"$*\" >> \"$HOME/accounts\"; exec '{}' \"$@\" ;; *) echo '{identity}' ;; esac\n",
                assert_cmd::cargo::cargo_bin("larch").display()
            ),
        );
        let license = write_license(&root);
        let (incoming, served) = (root.join("incoming"), root.join("served"));
        let package = package_args(&binary, &license, &incoming, TARGETS[0]);
        larch().args(package).assert().success();
        let collect = collect_args(&incoming, &served, &license);
        larch().args(collect).assert().success();

        let bin = root.join("bin");
        fs::create_dir(&bin).expect("bin");
        script(
            &bin.join("uname"),
            "#!/bin/sh\ncase \"$1\" in -sm) echo Darwin arm64 ;; *) exit 64 ;; esac\n",
        );
        script(
            &bin.join("gh"),
            &format!(
                r#"#!/bin/bash
all="$*" repo="" workflow="" dir="" patterns=()
while [ $# -gt 0 ]; do
  case "$1" in --repo) repo="$2" ;; --signer-workflow) workflow="$2" ;; --dir) dir="$2" ;; --pattern) patterns+=("$2") ;; esac
  shift
done
case "$all" in
  *--help) echo isImmutable ;;
  'release verify {TAG} '*) [ "$repo" = "$PUBLISHED" ] ;;
  'release view {TAG} '*)
    printf '%s\n' {TAG} true false false
    ls '{served}' ;;
  'release download {TAG} '*)
    for name in "${{patterns[@]}}"; do echo "$name" >> "$HOME/downloads"; cp '{served}'/"$name" "$dir"; done ;;
  'attestation verify '*' --source-ref refs/tags/{TAG} --source-digest {SOURCE_COMMIT} --deny-self-hosted-runners')
    if [ -f "$HOME/refused" ] && [[ "$all" == *"$(cat "$HOME/refused")"* ]]; then echo refused >&2; exit 1; fi
    [ "$repo" = "$BUILT" ] && [ "$workflow" = "$BUILT/.github/workflows/rust-release-assets.yaml" ] ;;
  'api repos/'*'/commits/{TAG} '*|'api repos/'*'/git/ref/heads/stable '*) echo {SOURCE_COMMIT} ;;
  *) echo "unexpected: gh $all" >&2; exit 64 ;;
esac
"#,
                served = served.display()
            ),
        );
        let manifest = root.join("plugin/.claude-plugin");
        fs::create_dir_all(&manifest).expect("plugin");
        fs::write(
            manifest.join("plugin.json"),
            format!("{{\n  \"version\": \"{VERSION}\"\n}}\n"),
        )
        .expect("manifest");
        Self { _temp: temp, root }
    }

    /// Run the bootstrap against attestations of these repositories.
    fn bootstrap(&self, published: &str, built: &str, arguments: &[&str]) -> std::process::Output {
        let path = std::env::join_paths(std::iter::once(self.root.join("bin")).chain(
            std::env::split_paths(&std::env::var_os("PATH").expect("PATH")),
        ))
        .expect("PATH");
        Command::new("/bin/bash")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/larch.sh"))
            .args(arguments)
            .env("PATH", path)
            .env("HOME", &self.root)
            .env("PUBLISHED", published)
            .env("BUILT", built)
            .env("CLAUDE_PLUGIN_ROOT", self.root.join("plugin"))
            .env("CLAUDE_PLUGIN_DATA", self.root.join("data"))
            .env_remove("LARCH_BINARY")
            .env_remove("LARCH_BOOTSTRAP_NO_INSTALL")
            .output()
            .expect("bootstrap")
    }
}

/// An upgrade's preflight and a clean installation take a release that
/// `zhupanator/larch` built and published, and refuse one of the repository's
/// earlier name although GitHub still serves it (#10126).
#[cfg(unix)]
#[test]
fn the_bootstrap_installs_only_releases_of_the_trusted_repository() {
    const NOW: &str = "zhupanator/larch";
    const BEFORE: &str = "zhupanov/larch";
    let release = SignedRelease::new();
    let installed = release.root.join("plugin/bin/larch");
    for (published, built) in [(BEFORE, BEFORE), (NOW, BEFORE), (BEFORE, NOW)] {
        for arguments in [&["--preflight-release", VERSION][..], &["--version"][..]] {
            let output = release.bootstrap(published, built, arguments);
            let case = format!("{published} {built} {arguments:?}: {output:?}");
            assert_eq!(output.status.code(), Some(1), "{case}");
            let said = String::from_utf8_lossy(&output.stdout);
            assert!(!said.contains(VERSION), "{case}");
            assert!(
                !String::from_utf8_lossy(&output.stderr).contains("unexpected"),
                "{case}"
            );
            assert!(!installed.exists(), "{case}");
        }
    }
    let preflight = release.bootstrap(NOW, NOW, &["--preflight-release", VERSION]);
    assert!(preflight.status.success(), "{preflight:?}");
    assert_eq!(
        String::from_utf8_lossy(&preflight.stdout),
        format!("LARCH_PREFLIGHT_PIN_VERIFIED=true\nLARCH_PREFLIGHT_VERSION={VERSION}\n")
    );
    assert!(!installed.exists(), "a preflight installs nothing");
    let install = release.bootstrap(NOW, NOW, &["--version"]);
    assert!(install.status.success(), "{install:?}");
    assert_eq!(
        String::from_utf8_lossy(&install.stdout),
        format!("larch {VERSION}\n")
    );
    assert!(installed.is_file());
    assert!(
        !release.root.join("accounts").exists(),
        "the plugin isn't in Claude's cache"
    );
}

/// The installation after a preflight verifies and unpacks the archive that the
/// preflight kept, and downloads its own when there is no such file.
#[cfg(unix)]
#[test]
fn an_installation_uses_the_archive_of_its_preflight_again() {
    use std::os::unix::fs::PermissionsExt;
    type Change = fn(&Path);
    const TRUSTED: &str = "zhupanator/larch";
    let archive = format!("larch-v{VERSION}-{}.tar.gz", TARGETS[0]);
    let downloads = |release: &SignedRelease| {
        let said = fs::read_to_string(release.root.join("downloads")).expect("downloads");
        said.lines().filter(|name| *name == archive).count()
    };
    let changes: [(&str, Change, usize); 6] = [
        ("unchanged", |_| {}, 1),
        ("another archive", |kept| fs::write(kept, "another").expect("write"), 2),
        ("no archive", |kept| fs::remove_file(kept).expect("remove"), 2),
        (
            "far too large",
            |kept| {
                let file = fs::File::options().write(true).open(kept).expect("open");
                file.set_len(1 << 40).expect("grow");
            },
            2,
        ),
        (
            "a link to the archive",
            |kept| {
                let real = kept.with_extension("real");
                fs::rename(kept, &real).expect("rename");
                std::os::unix::fs::symlink(real, kept).expect("link");
            },
            2,
        ),
        (
            "a link to the directory",
            |kept| {
                let directory = kept.parent().expect("directory");
                let real = directory.with_extension("real");
                fs::rename(directory, &real).expect("rename");
                std::os::unix::fs::symlink(real, directory).expect("link");
            },
            2,
        ),
    ];
    let release = SignedRelease::new();
    let (data, installed) = (release.root.join("data"), release.root.join("plugin/bin/larch"));
    let directory = data.join("preflighted");
    let preflight = || {
        let output = release.bootstrap(TRUSTED, TRUSTED, &["--preflight-release", VERSION]);
        assert!(output.status.success(), "{output:?}");
    };
    // A preflight replaces what the one before it kept.
    fs::create_dir_all(&directory).expect("directory");
    fs::write(directory.join("earlier"), "").expect("earlier");
    for (case, change, expected) in changes {
        fs::write(release.root.join("downloads"), "").expect("reset");
        preflight();
        assert_eq!(fs::read_dir(&directory).expect("kept").count(), 1);
        let mode = fs::metadata(&directory).expect("mode").permissions().mode();
        assert_eq!(mode & 0o777, 0o700);

        change(&directory.join(&archive));
        let install = release.bootstrap(TRUSTED, TRUSTED, &["--version"]);
        assert!(install.status.success(), "{case}: {install:?}");
        assert_eq!(String::from_utf8_lossy(&install.stdout), format!("larch {VERSION}\n"));
        assert_eq!(downloads(&release), expected, "{case}");
        fs::remove_file(&installed).expect("remove the installation");
    }

    // The kept archive needs its attestation as a downloaded one does.
    fs::write(release.root.join("downloads"), "").expect("reset");
    preflight();
    fs::write(release.root.join("refused"), format!("/download/{archive} ")).expect("refuse");
    let install = release.bootstrap(TRUSTED, TRUSTED, &["--version"]);
    assert_eq!(install.status.code(), Some(1), "{install:?}");
    assert!(String::from_utf8_lossy(&install.stderr).contains("refused"), "{install:?}");
    assert_eq!(downloads(&release), 1, "the refused archive was the kept one");
    assert!(!installed.exists());
}

/// The release before it makes the upgrade, and doesn't know this one's
/// launchers (#10229).
#[cfg(unix)]
#[test]
fn an_installed_release_brings_the_account_launchers_up_to_date_once() {
    let release = SignedRelease::new();
    let cache = release.root.join(".claude/plugins/cache/larch-local/larch");
    fs::create_dir_all(&cache).expect("cache");
    std::os::unix::fs::symlink(release.root.join("plugin"), cache.join(VERSION))
        .expect("installed there");
    // As 61.3.0 wrote it, in the environment that release's upgrade gives.
    let launcher = release.root.join(".local/bin/claude-own");
    fs::create_dir_all(launcher.parent().expect("directory")).expect("directory");
    fs::write(&launcher, crate::upgrade_larch::EARLIER_LAUNCHER).expect("launcher");
    for _ in 0..2 {
        let trusted = "zhupanator/larch";
        let output = release.bootstrap(trusted, trusted, &["--version"]);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("larch {VERSION}\n")
        );
    }
    let calls = fs::read_to_string(release.root.join("accounts")).expect("called");
    assert_eq!(calls, "accounts refresh-launchers\n");
    let refuses = fs::read_to_string(&launcher).expect("launcher");
    assert!(refuses.contains("[ . -ef \"$HOME\" ]"), "{refuses}");
}

fn package_args(binary: &Path, license: &Path, output: &Path, target: &str) -> Vec<String> {
    vec![
        "release".into(),
        "package-asset".into(),
        "--version".into(),
        VERSION.into(),
        "--tag".into(),
        TAG.into(),
        "--source-commit".into(),
        SOURCE_COMMIT.into(),
        "--target".into(),
        target.into(),
        "--binary".into(),
        binary.display().to_string(),
        "--license".into(),
        license.display().to_string(),
        "--output-dir".into(),
        output.display().to_string(),
    ]
}

fn golden_archive_bytes() -> Vec<u8> {
    let hex = fs::read_to_string(fixture("release-asset-golden.tar.gz.hex")).expect("golden hex");
    let hex = hex.trim();
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
        .collect()
}
