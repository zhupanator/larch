//! `scripts/larch.sh` of a local patched copy and of the release beside it, run by
//! Bash. Each copy is made here by the format that `larch patch` documents, and
//! `larch patch use`, which proves a copy, takes it. The unit tests of `larch patch`
//! hold that `build` makes copies which pass the same proof.

#![cfg(unix)]

use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
};

use larch_test_support::replace_program;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

const LAUNCHER: &str = include_str!("../../../scripts/larch.sh");
const VERSION: &str = "61.2.0";

fn sha(bytes: impl AsRef<[u8]>) -> String {
    larch_core::hex_lower(&Sha256::digest(bytes))
}

fn put(path: &Path, text: &str, mode: u32) {
    fs::create_dir_all(path.parent().expect("parent")).expect("directory");
    if mode == 0o755 {
        // No other test may hold it open when it runs, and a copy has no file more.
        replace_program(path, text);
        let mut beside = path.as_os_str().to_owned();
        beside.push(".text");
        fs::remove_file(beside).expect("the text beside it");
        return;
    }
    fs::write(path, text).expect("file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("mode");
}

/// The files of an installation. Its executable records each call in
/// `$HOME/calls`, answers what the launcher asks, and else prints `answer`.
fn files(answer: &str) -> BTreeMap<&'static str, (u32, String)> {
    let target = larch_adapters::build_metadata().target();
    let check = larch_core::bootstrap_self_check_of(VERSION, target);
    let executable = format!(
        "#!/bin/sh\necho \"$*\" >>\"$HOME/calls\"\ncase \"$*\" in\n--version) echo 'larch {VERSION}' ;;\n'bootstrap self-check') echo '{check}' ;;\n*) echo '{answer}' ;;\nesac\n"
    );
    let plugin = format!("{{\n  \"name\": \"larch\",\n  \"version\": \"{VERSION}\"\n}}\n");
    BTreeMap::from([
        (".claude-plugin/plugin.json", (0o644, plugin)),
        ("LICENSE", (0o644, "another license\n".to_owned())),
        ("bin/larch", (0o755, executable)),
        ("scripts/larch.sh", (0o755, LAUNCHER.to_owned())),
    ])
}

fn install(root: &Path, files: &BTreeMap<&str, (u32, String)>) {
    for (name, (mode, text)) in files {
        put(&root.join(name), text, *mode);
    }
}

/// A machine with an installed release and its own state directory.
struct Machine {
    home: TempDir,
}

impl Machine {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("home");
        let machine = Self { home };
        install(&machine.path("installed"), &files("division by zero"));
        fs::create_dir(machine.path("state")).expect("state");
        machine
    }

    /// By its real path, as the launcher wants it.
    fn path(&self, name: &str) -> PathBuf {
        self.home.path().canonicalize().expect("home").join(name)
    }

    fn release(&self) -> PathBuf {
        self.path("installed")
    }

    /// The plugin root of a copy whose executable prints `answer`.
    fn copy(&self, answer: &str) -> PathBuf {
        let files = files(answer);
        let listed: Vec<_> = files
            .iter()
            .map(|(name, (mode, text))| {
                format!(r#""{name}":{{"mode":{mode},"sha256":"{}"}}"#, sha(text))
            })
            .collect();
        let manifest = |id: &str| {
            format!(
                r#"{{"schema_version":1,"id":"{id}","base":{{"version":"{VERSION}","projection":"{}","source":"{}"}},"source":"{}","fixes":[],"target":"{}","files":{{{}}},"changed":{{"LICENSE":"read"}}}}"#,
                "1".repeat(40),
                "2".repeat(40),
                "3".repeat(40),
                larch_adapters::build_metadata().target(),
                listed.join(","),
            )
        };
        let id = format!("patch-{}", &sha(manifest(""))[..16]);
        let folder = self.path("state/larch/patches").join(&id);
        let root = folder.join("runtime");
        install(&root, &files);
        put(&root.join("patch.json"), &manifest(&id), 0o644);
        let receipt = format!(
            "larch-patch-receipt 1\nroot {}\n{}  patch.json\n{}  bin/larch\n",
            root.display(),
            sha(manifest(&id)),
            sha(&files["bin/larch"].1),
        );
        put(&folder.join("receipt"), &receipt, 0o600);
        root
    }

    /// `program` with nothing in its environment that could install a release.
    fn command(&self, program: impl AsRef<Path>, root: &Path) -> Command {
        let mut command = Command::new(program.as_ref());
        command
            .env_clear()
            .envs(larch_test_support::coverage_profile())
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOME", self.path(""))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("CLAUDE_PLUGIN_ROOT", root);
        command
    }

    /// `root`'s own launcher.
    fn launch(&self, root: &Path) -> Command {
        let mut command = self.command("/bin/bash", root);
        command.arg(root.join("scripts/larch.sh")).arg("anything");
        command
    }

    /// `larch patch use` of the copy at `root`: its lines.
    fn used(&self, root: &Path) -> Vec<String> {
        let mut command = self.command(env!("CARGO_BIN_EXE_larch"), &self.release());
        let said = stdout(command.args(["patch", "use"]).arg(root));
        said.lines().map(str::to_owned).collect()
    }

    /// The calls of any executable since the last time.
    fn calls(&self) -> String {
        let path = self.path("calls");
        let calls = fs::read_to_string(&path).unwrap_or_default();
        let _ = fs::remove_file(&path);
        calls
    }

    /// `command` is refused for `why`, and no executable ran at all.
    fn refuses(&self, command: &mut Command, why: &str) {
        self.calls();
        let Output {
            status,
            stdout,
            stderr,
        } = command.output().expect("run");
        let stderr = String::from_utf8_lossy(&stderr);
        assert_eq!(status.code(), Some(1), "{stderr}");
        assert!(stderr.contains(why), "{stderr}");
        assert!(stdout.is_empty(), "the candidate ran");
        assert_eq!(self.calls(), "", "the candidate ran");
    }
}

fn stdout(command: &mut Command) -> String {
    let output = command.output().expect("run");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn a_copy_runs_through_its_own_launcher_and_by_the_call_that_use_prints() {
    let machine = Machine::new();
    let first = machine.copy("one half");
    let second = machine.copy("one half, rounded");
    for (root, answer) in [
        (&first, "one half"),
        (&machine.release(), "division by zero"),
        (&second, "one half, rounded"),
        (&first, "one half"),
    ] {
        assert_eq!(stdout(&mut machine.launch(root)), answer);
    }

    let lines = machine.used(&first);
    let folder = first.display();
    assert!(lines.contains(&format!("folder\t{folder}")), "{lines:?}");
    assert!(
        lines.contains(&format!("read\t{folder}/LICENSE")),
        "{lines:?}"
    );
    let call = lines.iter().find_map(|line| line.strip_prefix("run\t"));
    let mut printed = machine.command("/bin/bash", &machine.release());
    printed.args(["-c", call.expect("call")]);
    printed.env("LARCH_BINARY", "/nowhere");
    assert_eq!(stdout(&mut printed), "one half");
}

#[test]
fn a_copy_below_a_linked_state_directory_runs() {
    let machine = Machine::new();
    let copy = machine.copy("one half");
    let linked = machine.path("linked");
    symlink(machine.path("state"), &linked).expect("link");
    let mut command = machine.launch(&copy);
    assert_eq!(stdout(command.env("XDG_STATE_HOME", linked)), "one half");
}

#[test]
fn sessions_on_a_copy_and_on_the_release_run_side_by_side_under_two_accounts() {
    let machine = Machine::new();
    let copy = machine.copy("one half");
    let release = machine.release();
    let mut running = Vec::new();
    for account in ["claude-private", "claude-corporate"] {
        for (root, answer) in [(&copy, "one half"), (&release, "division by zero")] {
            for _ in 0..2 {
                let child = machine
                    .launch(root)
                    .env("CLAUDE_CONFIG_DIR", machine.path(account))
                    .stdout(Stdio::piped())
                    .spawn();
                running.push((child, answer));
            }
        }
    }
    // Each has ended before one can fail the test.
    let ended: Vec<_> = running
        .into_iter()
        .map(|(child, answer)| (child.and_then(Child::wait_with_output), answer))
        .collect();
    for (output, answer) in ended {
        let output = output.expect("run");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), answer);
    }
}

#[test]
fn the_launcher_refuses_changed_evidence_before_it_runs_the_copy() {
    let machine = Machine::new();
    let folder = &machine.copy("one half");
    let receipt = folder.with_file_name("receipt");
    for file in [
        receipt.clone(),
        folder.join("patch.json"),
        folder.join("bin/larch"),
    ] {
        let kept = file.with_extension("kept");
        fs::rename(&file, &kept).expect("keep");
        machine.refuses(&mut machine.launch(folder), "is missing");
        let mut text = fs::read(&kept).expect("text");
        text.extend(b"# altered\n");
        fs::write(&file, text).expect("alter");
        fs::set_permissions(&file, fs::metadata(&kept).expect("mode").permissions()).expect("mode");
        machine.refuses(&mut machine.launch(folder), "has changed");
        fs::rename(&kept, &file).expect("restore");
    }
    let text = fs::read_to_string(&receipt).expect("receipt");
    for altered in [
        text.trim_end().to_owned(),
        format!("{text}\n"),
        format!("{text}\n\n"),
    ] {
        fs::write(&receipt, altered).expect("alter");
        machine.refuses(&mut machine.launch(folder), "has changed");
    }
    fs::write(&receipt, &text).expect("restore");
    for mode in [0o644, 0o400, 0o700] {
        fs::set_permissions(&receipt, fs::Permissions::from_mode(mode)).expect("mode");
        machine.refuses(&mut machine.launch(folder), "is not private");
    }
    fs::set_permissions(&receipt, fs::Permissions::from_mode(0o600)).expect("mode");
    assert_eq!(machine.calls(), "");
    assert_eq!(stdout(&mut machine.launch(folder)), "one half");
    // The launcher asks its two questions at once.
    let calls = machine.calls();
    let mut calls: Vec<_> = calls.lines().collect();
    calls[..2].sort_unstable();
    assert_eq!(calls, ["--version", "bootstrap self-check", "anything"]);
}

#[test]
fn the_launcher_refuses_an_override_and_a_foreign_root() {
    let machine = Machine::new();
    let folder = &machine.copy("one half");
    let release = machine.release();
    machine.refuses(
        machine
            .launch(folder)
            .env("LARCH_BINARY", release.join("bin/larch")),
        "LARCH_BINARY must be unset",
    );
    machine.refuses(
        machine.launch(folder).env("CLAUDE_PLUGIN_ROOT", &release),
        "must be of the same copy",
    );
    machine.refuses(
        machine.launch(&release).env("CLAUDE_PLUGIN_ROOT", folder),
        "must be of the same copy",
    );
    machine.refuses(
        machine.launch(folder).env("XDG_STATE_HOME", &release),
        "not in this machine's own patches directory",
    );
    // From a release, also when the copy has lost its evidence.
    let mut from_release = machine.launch(&release);
    from_release.env("LARCH_BINARY", folder.join("bin/larch"));
    machine.refuses(&mut from_release, "LARCH_BINARY must be unset");
    for file in [folder.with_file_name("receipt"), folder.join("patch.json")] {
        let kept = file.with_extension("kept");
        fs::rename(&file, &kept).expect("lose");
        machine.refuses(&mut from_release, "LARCH_BINARY must be unset");
        fs::rename(&kept, &file).expect("restore");
    }
    for (directory, script) in [
        (folder.clone(), "scripts/larch.sh"),
        (folder.join("scripts"), "./larch.sh"),
        (folder.join("scripts"), "larch.sh"),
    ] {
        let launch = |root: &Path| {
            let mut command = machine.command("/bin/bash", root);
            command.args([script, "anything"]).current_dir(&directory);
            command
        };
        machine.refuses(&mut launch(&release), "must be of the same copy");
        assert_eq!(stdout(&mut launch(folder)), "one half");
    }
    let foreign = machine.path("state/foreign");
    fs::rename(folder, &foreign).expect("move the copy");
    machine.refuses(
        &mut machine.launch(&foreign),
        "not in this machine's own patches directory",
    );
    machine.calls();
    let hook = machine
        .launch(&foreign)
        .env("LARCH_BOOTSTRAP_NO_INSTALL", "1")
        .output()
        .expect("run");
    assert_eq!(hook.status.code(), Some(97));
    assert!(hook.stdout.is_empty() && hook.stderr.is_empty());
    assert_eq!(machine.calls(), "");
}
