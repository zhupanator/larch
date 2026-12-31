//! The installation a run keeps (#9735), by the built executable: a verb the
//! run's owner calls after an upgrade is run by the original installation
//! beside it, and refused once that one has changed. `scripts/larch.sh`
//! compares an executable with the run's pin before it runs or installs it.

use assert_cmd::{Command, cargo::cargo_bin};
use larch_test_support::install_script;
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use tempfile::TempDir;

/// The name of the loop directory of `a/app#1`.
const LOOP: &str = "loop-github.com_2fa_2fapp_231";
const BRIEF: &str = "skills/implement-epic/references/v2/own.md";

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    fs::write(path, bytes).expect("file");
}

fn sha(path: &Path) -> String {
    larch_core::hex_lower(&Sha256::digest(fs::read(path).expect("file")))
}

/// The hash of this build's larch, which has hundreds of megabytes.
static LARCH_SHA: LazyLock<String> = LazyLock::new(|| sha(&cargo_bin("larch")));

/// Log `text` for step `s1` of the run with the executable at `binary` of
/// the plugin at `root`; whether it did, and its stderr.
fn log(sandbox: &Path, binary: &Path, root: &Path, text: &str) -> (bool, String) {
    run(sandbox, binary, root, &["log", "--step", "s1", "--phase", "note", "--text", text])
}

/// Run a verb of the run with `binary`, larch's executable or its script.
fn run(sandbox: &Path, binary: &Path, root: &Path, verb: &[&str]) -> (bool, String) {
    let run = sandbox.join("run").display().to_string();
    run_alone(sandbox, binary, root, &[verb, &["--run", &run]].concat())
}

/// [`run`] for a verb that names no `--run`.
fn run_alone(sandbox: &Path, binary: &Path, root: &Path, verb: &[&str]) -> (bool, String) {
    let output = output(sandbox, binary, root, verb);
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn output(sandbox: &Path, binary: &Path, root: &Path, verb: &[&str]) -> std::process::Output {
    Command::new(binary)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", sandbox)
        .env("TMPDIR", sandbox)
        .env("CLAUDE_PLUGIN_ROOT", root)
        .current_dir(sandbox)
        .arg("implement-epic")
        .args(verb)
        .output()
        .expect("run larch")
}

/// Put `script` at `path`. The tests compare the installed files, so each has
/// the bytes of its own.
fn executable(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("dir");
    install_script(path, script);
}

/// A protocol-2 run with step `s1`, and the loop its `run.tsv` names.
fn make_run(sandbox: &Path) {
    let state = "step\tkind\tissue\tblocked_by\tmerge_after\tstate\tmr\thead\treview\trounds\tblocking\tother\tcapped\tred_after\tnote\n";
    let looped = format!("epic\ta/app#1\nloop\t{}\n", sandbox.join("loop").display());
    for (name, text) in [
        ("run/epic", "a/app#1\n"),
        ("run/session", "1 20260101T000000Z\n"),
        ("run/protocol", "2\n"),
        ("run/state.tsv", state),
        ("run/run.tsv", &looped),
        ("loop/epic", "a/app#1\n"),
        ("loop/protocol", "2\n"),
    ] {
        put(&sandbox.join(name), text.as_bytes());
    }
    fs::create_dir_all(sandbox.join("run/steps/s1")).expect("step");
}

/// The pin of the installation of `version` at `root`, holding `files`.
fn pin(root: &Path, version: &str, executable: &str, files: &[&str]) -> String {
    let files = files.iter().fold(String::new(), |all, path| {
        all + &format!("file\t{}\t{path}\n", sha(&root.join(path)))
    });
    format!(
        "installation\t1\nroot\t{}\nversion\t{version}\nprojection\t-\nsource\t-\nexecutable\t{executable}\n{files}",
        root.display()
    )
}

/// Hold the run of `epic` in `<sandbox>/run` to the installation this build's
/// larch runs at `<sandbox>/plugin`, for `CLAUDE_PLUGIN_ROOT`.
pub fn hold_run(sandbox: &Path, epic: &str) {
    let sandbox = fs::canonicalize(sandbox).expect("sandbox");
    let root = sandbox.join("plugin");
    put(&root.join(BRIEF), b"x\n");
    keep(
        &sandbox,
        &pin(&root, "-", &LARCH_SHA, &[BRIEF]),
    );
    put(&sandbox.join("loop/epic"), format!("{epic}\n").as_bytes());
    let looped = format!("loop\t{}\n", sandbox.join("loop").display());
    put(&sandbox.join("run/run.tsv"), looped.as_bytes());
}

/// Keep `text` as the loop's pin and the run's copy of it.
fn keep(sandbox: &Path, text: &str) {
    for dir in ["loop", "run"] {
        put(&sandbox.join(dir).join("installation.tsv"), text.as_bytes());
    }
}

/// [`record_of`] for `a/app#1`.
fn record(sandbox: &Path, key: &str, text: &str) {
    record_of(sandbox, "a/app#1", key, text);
}

/// The record `loop-start` leaves on this machine of the pin `text` of
/// `epic`'s loop `key`: its directory, or its id.
fn record_of(sandbox: &Path, epic: &str, key: &str, text: &str) {
    let hex = |text: &str| larch_core::hex_lower(&Sha256::digest(text));
    let dir = sandbox.join(".local/state/larch/implement-epic/installations");
    let kept = fs::read_to_string(dir.join(hex(epic))).unwrap_or_default();
    let line = format!("{kept}{key}\t{}\n", hex(text));
    put(&dir.join(hex(epic)), line.as_bytes());
}

#[test]
fn an_upgrade_runs_the_original_and_a_changed_one_stops() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let larch = cargo_bin("larch");
    let [old, new] = ["60.0.0", "61.0.0"].map(|version| {
        let root = sandbox.join("cache").join(version);
        let plugin = format!("{{\"name\": \"larch\", \"version\": \"{version}\"}}\n");
        put(&root.join(".claude-plugin/plugin.json"), plugin.as_bytes());
        put(&root.join(BRIEF), version.as_bytes());
        root
    });
    // The original's executable says that it ran before it goes on.
    let original = old.join("bin/larch");
    let mark = sandbox.join("ran");
    let script = format!(
        "#!/bin/bash\n{SANDBOX}\nprintf '%s\\n' \"$CLAUDE_PLUGIN_ROOT $*\" >> \"$at/ran\"\n"
    );
    executable(&original, &script);
    make_run(&sandbox);

    // No pin anywhere: refused, whatever runs.
    let (done, why) = log(&sandbox, &larch, &new, "unpinned");
    assert!(!done && why.contains("no installation record"), "{why}");

    let files = [".claude-plugin/plugin.json", BRIEF];
    let pinned = pin(&old, "60.0.0", &sha(&original), &files);
    // A run's copy, or a loop's pin `loop-start` never wrote, runs nothing.
    put(&sandbox.join("run/installation.tsv"), pinned.as_bytes());
    let (done, why) = log(&sandbox, &larch, &new, "forged copy");
    assert!(!done && why.contains("the loop's own installation record is missing"), "{why}");
    keep(&sandbox, &pinned);
    let (done, why) = log(&sandbox, &larch, &new, "forged pin");
    assert!(!done && why.contains("no record that `loop-start` wrote"), "{why}");
    assert!(!mark.exists(), "nothing ran");
    let looped = sandbox.join("loop").display().to_string();
    record(&sandbox, &looped, &pinned);
    let (done, why) = log(&sandbox, &larch, &new, "after the upgrade");
    assert!(done, "{why}");
    let ran = fs::read_to_string(&mark).expect("the original ran");
    assert!(ran.starts_with(&format!("{} implement-epic log", old.display())), "{ran}");
    assert!(ran.contains("after the upgrade"), "{ran}");

    put(&old.join(BRIEF), b"changed");
    let (done, why) = log(&sandbox, &larch, &new, "changed");
    assert!(!done && why.contains(&format!("has changed: {BRIEF}")), "{why}");
    assert_eq!(fs::read_to_string(&mark).expect("mark"), ran, "nothing ran");
    put(&old.join(BRIEF), b"60.0.0");

    // The pinned one itself does the work, until its own files change.
    keep(&sandbox, &pin(&old, "60.0.0", &LARCH_SHA, &files));
    let (done, why) = log(&sandbox, &larch, &old, "by itself");
    assert!(done, "{why}");
    let logged = fs::read_to_string(sandbox.join("run/steps/s1/log.md")).expect("log");
    assert!(logged.contains("by itself"), "{logged}");
    put(&old.join(BRIEF), b"changed");
    let (done, why) = log(&sandbox, &larch, &old, "changed");
    assert!(!done && why.contains(&format!("(changed: {BRIEF})")), "{why}");
}

/// The version this build's executable reports.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The shell's lines that set `at` to the sandbox, by the script's own path:
/// `cache/<version>/<folder>/<name>` or a patched copy's below `.local`. So the
/// same script serves every test, whatever the folders above the sandbox are.
const SANDBOX: &str = r#"at=${0%/*/*/*}
case "$at" in */cache) at=${at%/cache} ;; *) at=${0%/.local/*} ;; esac"#;

/// A script that notes in the sandbox's `replacement` that it ran, and goes on
/// with `rest`.
fn replacement(rest: &str) -> String {
    format!("#!/bin/bash\n{SANDBOX}\nprintf '%s\\n' \"$*\" >> \"$at/replacement\"\n{rest}")
}

/// An executable of `version` that `scripts/larch.sh` takes for larch and that
/// checks nothing: it notes that it ran, prints the sandbox's `say` and exits
/// with its `code`.
fn stand_in(version: &str) -> String {
    let target = match std::env::consts::OS {
        "macos" => "apple-darwin",
        _ => "unknown-linux-gnu",
    };
    let target = format!("{}-{target}", std::env::consts::ARCH);
    format!(
        "#!/bin/bash\n{SANDBOX}\ncase \"$1\" in --version) echo 'larch {version}'; exit;; bootstrap) printf '{{\"schema_version\":1,\"version\":\"{version}\",\"target\":\"{target}\"}}\\n'; exit;; esac\nprintf '%s\\n' \"{version} $CLAUDE_PLUGIN_ROOT $*\" >> \"$at/ran\"\n[ ! -f \"$at/say\" ] || cat \"$at/say\"\n[ ! -f \"$at/code\" ] || exit \"$(cat \"$at/code\")\"\n"
    )
}

/// This version as the plugin installed in the sandbox, with a [`stand_in`]
/// for larch: its root, its script and its executable.
fn plugin_here(sandbox: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let root = sandbox.join("cache").join(VERSION);
    let script = root.join("scripts/larch.sh");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/larch.sh");
    executable(&script, &fs::read_to_string(source).expect("script"));
    let plugin = format!("{{\n  \"name\": \"larch\",\n  \"version\": \"{VERSION}\"\n}}\n");
    put(&root.join(".claude-plugin/plugin.json"), plugin.as_bytes());
    let binary = root.join("bin/larch");
    executable(&binary, &stand_in(VERSION));
    (root, script, binary)
}

/// `loop-start` for `epic` by the plugin's script.
fn start_loop(sandbox: &Path, root: &Path, epic: &str, extra: &[&str]) -> (bool, String) {
    let scratch = sandbox.join("scratch").display().to_string();
    let verb = ["loop-start", "--scratch", &scratch, "--epic", epic];
    let script = root.join("scripts/larch.sh");
    run_alone(sandbox, &script, root, &[&verb, extra].concat())
}

/// The script at `root` runs the [`stand_in`] there to log `text`.
fn the_original_runs(sandbox: &Path, root: &Path, text: &str) {
    let (done, why) = log(sandbox, &root.join("scripts/larch.sh"), root, text);
    assert!(done, "{why}");
    let ran = ran(sandbox);
    let here = format!("{VERSION} {} implement-epic log", root.display());
    assert!(ran.starts_with(&here) && ran.contains(text), "{ran}");
}

/// `scripts/larch.sh` never runs, asks the version of, or installs an
/// executable in the place of the one a run is held to.
#[test]
fn the_script_compares_the_executable_before_it_runs_or_installs_one() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let (root, script, binary) = plugin_here(&sandbox);
    make_run(&sandbox);
    let files = [".claude-plugin/plugin.json", "scripts/larch.sh"];
    keep(&sandbox, &pin(&root, VERSION, &sha(&binary), &files));
    the_original_runs(&sandbox, &root, "the original");

    let mark = sandbox.join("replacement");
    let replacement = replacement(&format!("echo 'larch {VERSION}'\n"));
    let run_dir = sandbox.join("run");
    let step = format!("{}/steps/s1", run_dir.display());
    let looped = format!("--loop={}", sandbox.join("loop").display());
    let start = |epic: &str, extra: &[&str]| start_loop(&sandbox, &root, epic, extra);
    // The loop of `loop-start`, its session under way, and an earlier run.
    let own = sandbox.join("scratch/implement-epic").join(LOOP);
    let earlier = sandbox.join("scratch/implement-epic/earlier");
    let pairs = format!("epic\ta/app#1\nloop\t{}\n", own.display());
    put(&earlier.join("run.tsv"), pairs.as_bytes());
    let row = |verdict: &str| format!("session\n1\ti\tl\tt\tepic\t{verdict}\t-\n");
    for dir in [&own, &earlier] {
        put(&dir.join("epic"), b"a/app#1\n");
        fs::copy(run_dir.join("installation.tsv"), dir.join("installation.tsv")).expect("pin");
    }
    put(&earlier.join("deep/continue.md"), b"x\n");
    let continuation = earlier.join("deep/continue.md").display().to_string();
    for replaced in [true, false] {
        if replaced {
            executable(&binary, &replacement);
        } else {
            fs::remove_file(&binary).expect("removed");
        }
        let refused = |what: &str, (done, why): (bool, String)| {
            assert!(!done, "{what} ran");
            assert!(why.starts_with("refused "), "{what}: {why}");
            assert!(why.contains("the run of "), "{what}: {why}");
            let needs = format!("it needs larch {VERSION} (executable ");
            assert!(why.contains(&needs), "{what}: {why}");
            assert!(why.contains("approvals restore`"), "{what}: {why}");
            assert!(why.contains("claude --plugin-dir"), "{what}: {why}");
            assert!(!mark.exists(), "{what} ran the replacement");
            assert_eq!(binary.exists(), replaced, "{what} installed one");
        };
        refused("log", log(&sandbox, &script, &root, "replaced"));
        // How a run or an epic is found doesn't depend on what became of its
        // executable, so a removed one is asked for by one name of each kind.
        let names = if replaced { 5 } else { 1 };
        for verb in [
            vec!["settle", "--dir", &step, "--round", "1"],
            vec!["reports", "--step-dir", &step],
            vec!["loop-end", &looped],
        ]
        .into_iter()
        .take(names)
        {
            refused(verb[0], run_alone(&sandbox, &script, &root, &verb));
        }
        put(&own.join("sessions.tsv"), row("-").as_bytes());
        for epic in [
            "a/app#1",
            "1",
            "#1",
            "https://github.com/A/App/issues/1",
            "https://github.com/a/app/issues/1/?tab=x#note_2",
        ]
        .into_iter()
        .take(names)
        {
            let (done, why) = start(epic, &[]);
            // The session under way is ended first, by the kept larch.
            let end = format!("implement-epic loop-end --loop \"{}\"` first", own.display());
            assert!(why.contains("session 1 is not concluded") && why.contains(&end), "{why}");
            let limited = "after an `exhausted` or `unknown` line going on takes a new `--limit <n>` from the operator, and only when it prints none of the three, `/implement-epic a/app#1`";
            assert!(why.contains(limited), "{why}");
            assert_eq!(why.contains("does not say whose epic"), !epic.contains('/'), "{why}");
            refused(epic, (done, why));
        }
        // A stopped run resumes with what its last `loop-end` printed.
        put(&own.join("sessions.tsv"), row("tripwire").as_bytes());
        put(&own.join("resume"), b"/implement-epic a/app#1 /c.md --limit 2\n");
        let (_, why) = start("a/app#1", &[]);
        assert!(why.contains("and `/implement-epic a/app#1 /c.md --limit 2`"), "{why}");
        let (_, why) = start("a/app#1", &["--limit", "5"]);
        assert!(why.contains("and `/implement-epic a/app#1 /c.md --limit 5`"), "{why}");
        let (_, why) = start("a/app#1", &["--continuation", "/d.md"]);
        assert!(why.contains("and `/implement-epic a/app#1 /d.md --limit 2`"), "{why}");
        put(&own.join("sessions.tsv"), row("done").as_bytes());
        refused("continuation", start("a/app#1", &["--continuation", &continuation]));
    }
    // A run that ended holds no executable, nor does withdrawing a grant.
    executable(&binary, &replacement);
    start("a/app#1", &[]);
    assert!(mark.exists(), "a fresh run may take the replacement");
    fs::remove_file(&mark).expect("mark");
    put(&own.join("sessions.tsv"), row("-").as_bytes());
    for epic in ["a/app#11", "a/app2#1", "https://github.com/a/app2/issues/1"] {
        start(epic, &[]);
        assert!(mark.exists(), "{epic} is another epic");
        fs::remove_file(&mark).expect("mark");
    }
    run_alone(&sandbox, &script, &root, &["loop-hold", &looped, "--words", "x"]);
    assert!(mark.exists(), "loop-hold works with any larch");
    assert_eq!(ran(&sandbox), "", "the original ran without its executable");
    executable(&binary, &stand_in(VERSION));
    the_original_runs(&sandbox, &root, "restored");
}

/// The kept executable alone is no reason to install another.
#[test]
fn the_script_tells_a_broken_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let (root, script, binary) = plugin_here(&sandbox);
    make_run(&sandbox);
    let files = [".claude-plugin/plugin.json", "scripts/larch.sh"];
    let own = sandbox.join("scratch/implement-epic").join(LOOP);
    put(&own.join("epic"), b"a/app#1\n");
    put(&own.join("sessions.tsv"), b"session\n1\ti\tl\tt\tepic\t-\t-\n");
    let held = pin(&root, VERSION, &sha(&binary), &files);
    put(&own.join("installation.tsv"), held.as_bytes());
    let mark = sandbox.join("replacement");
    let start = |epic: &str, extra: &[&str]| start_loop(&sandbox, &root, epic, extra);
    executable(&binary, &replacement(""));
    assert!(!start("#1", &[]).0 && !mark.exists());

    // The kept executable that fails its checks is never installed over, and
    // a lost manifest gets the same refusal.
    executable(&binary, &replacement("exit 1\n"));
    keep(&sandbox, &pin(&root, VERSION, &sha(&binary), &files));
    let (done, why) = log(&sandbox, &script, &root, "broken");
    assert!(!done && why.contains("refused the run of a/app#1 "), "{why}");
    assert!(why.contains("does not run as the plugin's version"), "{why}");
    fs::remove_file(root.join(".claude-plugin/plugin.json")).expect("manifest");
    let (done, why) = log(&sandbox, &script, &root, "no manifest");
    assert!(!done && why.contains("its plugin manifest cannot be read"), "{why}");
    assert!(why.contains("refused the run of a/app#1"), "{why}");
}

/// A whole local patched copy of the installation at `root`: `files` and the
/// executable of it, a manifest and the receipt.
fn patched_copy(sandbox: &Path, root: &Path, files: &[&str]) -> PathBuf {
    let copy = sandbox.join(".local/state/larch/patches/patch-0123456789abcdef");
    let patched = copy.join("runtime");
    for file in files.iter().chain(&["bin/larch"]) {
        let to = patched.join(file);
        fs::create_dir_all(to.parent().expect("parent")).expect("dir");
        match fs::read_to_string(root.join(file)) {
            Ok(script) if script.starts_with("#!") => install_script(&to, &script),
            _ => {
                fs::copy(root.join(file), to).expect("copied");
            }
        }
    }
    put(&patched.join("patch.json"), b"{}\n");
    let receipt = format!(
        "larch-patch-receipt 1\nroot {}\n{}  patch.json\n{}  bin/larch\n",
        patched.display(),
        sha(&patched.join("patch.json")),
        sha(&patched.join("bin/larch")),
    );
    put(&copy.join("receipt"), receipt.as_bytes());
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    fs::set_permissions(copy.join("receipt"), private).expect("private receipt");
    patched
}

/// A run goes on with the release it was started by: a local patched copy of
/// that release (#9916) is refused, and changes nothing of the run. The release
/// and the copy each have this build's larch as a file of their own, as the
/// script demands, but only the copy's is ever started: macOS takes seconds to
/// check such a file first.
#[test]
fn a_patched_copy_is_refused_for_a_pinned_run() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let (root, script, binary) = plugin_here(&sandbox);
    fs::remove_file(&binary).expect("stand-in");
    fs::copy(cargo_bin("larch"), &binary).expect("larch");
    make_run(&sandbox);
    let files = [".claude-plugin/plugin.json", "scripts/larch.sh"];
    let pinned = pin(&root, VERSION, &LARCH_SHA, &files);
    keep(&sandbox, &pinned);
    let looped = sandbox.join("loop").display().to_string();
    record(&sandbox, &looped, &pinned);

    // The copy is whole: the same script and executable, and its receipt.
    let patched = patched_copy(&sandbox, &root, &files);
    let own = patched.join("scripts/larch.sh");
    let version = Command::new(&own)
        .env_clear()
        .envs(larch_test_support::coverage_profile())
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &sandbox)
        .env("CLAUDE_PLUGIN_ROOT", &patched)
        .arg("--version")
        .output()
        .expect("run the copy");
    assert_eq!(String::from_utf8_lossy(&version.stdout), format!("larch {VERSION}\n"));

    let (done, why) = log(&sandbox, &own, &patched, "by the copy");
    assert!(!done && why.contains("it is installed at another place"), "{why}");
    assert!(why.contains(&root.display().to_string()), "{why}");
    // Past the script, the executable refuses it too.
    let (done, why) = log(&sandbox, &patched.join("bin/larch"), &patched, "by its executable");
    assert!(!done && why.contains("refused the run of a/app#1"), "{why}");
    for dir in ["loop", "run"] {
        let kept = fs::read_to_string(sandbox.join(dir).join("installation.tsv")).expect("pin");
        assert_eq!(kept, pinned);
    }
    let logged = sandbox.join("run/steps/s1/log.md");
    assert!(!logged.exists(), "the run is unchanged");
    // The release's own file is as it was. The copy's takes its place: macOS has
    // checked that one, and a moved folder leaves it so.
    let meta = fs::symlink_metadata(&binary).expect("the release's own");
    let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions());
    assert!(meta.is_file() && mode & 0o100 != 0, "{meta:?}");
    assert_eq!(pin(&root, VERSION, &sha(&binary), &files), pinned);
    fs::remove_dir_all(root.join("bin")).expect("the release's own");
    fs::rename(patched.join("bin"), root.join("bin")).expect("the release's again");
    let (done, why) = log(&sandbox, &script, &root, "by the release");
    assert!(done, "{why}");
    let logged = fs::read_to_string(logged).expect("log");
    assert!(logged.contains("by the release"), "{logged}");
}

/// What a pin of an installation [`two_installed`] makes lists.
const FILES: [&str; 3] = [".claude-plugin/plugin.json", BRIEF, "scripts/larch.sh"];

/// Larch 60.0.0 and 61.0.0 in one plugin cache, each with this script and a
/// [`stand_in`] for its executable.
fn two_installed(sandbox: &Path) -> [PathBuf; 2] {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/larch.sh");
    let source = fs::read_to_string(source).expect("script");
    ["60.0.0", "61.0.0"].map(|version| {
        let root = sandbox.join("cache").join(version);
        let plugin = format!("{{\n  \"version\": \"{version}\"\n}}\n");
        put(&root.join(".claude-plugin/plugin.json"), plugin.as_bytes());
        put(&root.join(BRIEF), version.as_bytes());
        executable(&root.join("bin/larch"), &stand_in(version));
        executable(&root.join("scripts/larch.sh"), &source);
        root
    })
}

/// The pin of one of [`two_installed`].
fn pin_two(root: &Path) -> String {
    let version = root.file_name().and_then(|name| name.to_str()).expect("version");
    pin(root, version, &sha(&root.join("bin/larch")), &FILES)
}

/// What the executables noted since the last call.
fn ran(sandbox: &Path) -> String {
    let mark = sandbox.join("ran");
    let text = fs::read_to_string(&mark).unwrap_or_default();
    let _ = fs::remove_file(mark);
    text
}

/// The loop directory `name` of `epic` under the scratch directory, pinned to
/// `root` as `loop-start` does, its last session ended with `verdict`.
fn looped(sandbox: &Path, name: &str, epic: &str, root: &Path, verdict: &str) -> PathBuf {
    let dir = sandbox.join("scratch/implement-epic").join(name);
    let text = pin_two(root);
    for (file, text) in [
        ("epic", format!("{epic}\n")),
        ("loop", "l\n".to_owned()),
        ("installation.tsv", text.clone()),
        ("sessions.tsv", format!("session\n1\ti\tl\tt\tepic\t{verdict}\t-\n")),
    ] {
        put(&dir.join(file), text.as_bytes());
    }
    record_of(sandbox, epic, &dir.display().to_string(), &text);
    dir
}

/// The run `name` of `epic` that `of`, a loop [`looped`] made, began, with
/// its copy of the pin; its continuation file.
fn run_of(of: &Path, name: &str, epic: &str) -> String {
    let run = of.with_file_name(name);
    let pairs = format!("epic\t{epic}\nid\ti\nloop\t{}\nloop_id\tl\n", of.display());
    put(&run.join("epic"), format!("{epic}\n").as_bytes());
    put(&run.join("run.tsv"), pairs.as_bytes());
    put(&run.join("continue.md"), b"x\n");
    fs::copy(of.join("installation.tsv"), run.join("installation.tsv")).expect("copy");
    run.join("continue.md").display().to_string()
}

/// The `installation` line that names `root`.
fn handover(root: &Path) -> String {
    let root = root.display();
    format!("installation\t{root}\t{root}/skills/implement-epic/SKILL.md\n")
}

/// [`start_loop`], its stdout and its stderr.
fn start_said(sandbox: &Path, root: &Path, epic: &str, extra: &[&str]) -> (String, String) {
    let scratch = sandbox.join("scratch").display().to_string();
    let verb = ["loop-start", "--scratch", &scratch, "--epic", epic];
    let said = output(sandbox, &root.join("scripts/larch.sh"), root, &[&verb, extra].concat());
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (text(&said.stdout), text(&said.stderr))
}

/// After an upgrade, the upgrade's script runs the kept installation alone,
/// one that checks nothing itself included, once it has compared all of it.
#[test]
fn the_script_runs_only_the_kept_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let script = new.join("scripts/larch.sh");
    make_run(&sandbox);
    let pinned = pin_two(&old);
    keep(&sandbox, &pinned);
    let ran = || ran(&sandbox);
    let looped = sandbox.join("loop").display().to_string();
    let end = ["loop-end", "--loop", &looped];
    let (done, why) = run_alone(&sandbox, &script, &new, &end);
    assert!(!done && why.contains("no record that `loop-start` wrote"), "{why}");
    assert_eq!(ran(), "");
    record(&sandbox, &looped, &pinned);
    // Handed over from the upgrade, or guarded by its script: the same run.
    for root in [&new, &old] {
        let (done, why) = run_alone(&sandbox, &script, root, &end);
        assert!(done, "{why}");
        let text = ran();
        assert!(text.starts_with(&format!("60.0.0 {} ", old.display())), "{text}");
        for (file, text) in [(BRIEF, "x"), ("skills/added.md", "x")] {
            let file = old.join(file);
            let before = fs::read(&file).ok();
            put(&file, text.as_bytes());
            let (done, why) = run_alone(&sandbox, &script, root, &end);
            assert!(!done && why.contains("has changed: an installed file"), "{why}");
            assert_eq!(ran(), "", "nothing ran");
            match before {
                Some(before) => put(&file, &before),
                None => fs::remove_file(&file).expect("added"),
            }
        }
    }
    let (done, why) = log(&sandbox, &script, &new, "by the owner");
    assert!(done && ran().starts_with("60.0.0 "), "{why}");

    // An earlier run's copy needs its loop's id, recorded, and its session.
    let later = pinned.replace("60.0.0", "61.0.0");
    put(&sandbox.join("loop/installation.tsv"), later.as_bytes());
    put(&sandbox.join("loop/loop"), b"later\n");
    let pairs = format!("epic\ta/app#1\nid\ti\nloop\t{looped}\nloop_id\tl\n");
    put(&sandbox.join("run/run.tsv"), pairs.as_bytes());
    record(&sandbox, "l", &pinned);
    assert!(!log(&sandbox, &script, &new, "no session").0 && ran().is_empty());
    put(&sandbox.join("loop/sessions.tsv"), b"session\n1\ti\tl\tt\tepic\tdone\t-\n");
    let (done, why) = log(&sandbox, &script, &new, "an earlier run");
    assert!(done && ran().starts_with("60.0.0 "), "{why}");
}

/// A run's copy that names the running installation itself needs the record
/// of its loop's id as well.
#[test]
fn an_unrecorded_copy_never_chooses_the_running_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let own = looped(&sandbox, LOOP, "a/app#1", &new, "-");
    run_of(&own, "earlier", "a/app#1");
    let run = own.with_file_name("earlier");
    let pinned = pin_two(&old);
    put(&run.join("installation.tsv"), pinned.as_bytes());
    put(&own.join("loop"), b"later\n");
    let run = run.display().to_string();
    let show = || run_alone(&sandbox, &old.join("scripts/larch.sh"), &old, &["show", "--run", &run]);
    let (done, why) = show();
    assert!(!done && why.contains("no record that `loop-start` wrote"), "{why}");
    assert_eq!(ran(&sandbox), "");
    record(&sandbox, "l", &pinned);
    let (done, why) = show();
    assert!(done && ran(&sandbox).starts_with("60.0.0 "), "{why}");
}

/// A limit whose continuation the epic never got goes on with the
/// installation of the continuation's run, with no argument that names it.
#[test]
fn a_limit_with_an_unwritten_continuation_keeps_its_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let own = looped(&sandbox, LOOP, "a/app#1", &old, "limit");
    let file = run_of(&own, "earlier", "a/app#1");
    let start = |root: &Path| start_said(&sandbox, root, "a/app#1", &[]);
    put(&own.join("resume"), format!("/implement-epic a/app#1 {file}\n").as_bytes());
    assert_eq!(start(&new).0, handover(&old));
    let binary = old.join("bin/larch");
    let build = fs::read_to_string(&binary).expect("build");
    executable(&binary, &format!("{build}# replaced\n"));
    for replaced in [true, false] {
        if !replaced {
            fs::remove_file(&binary).expect("removed");
        }
        for root in [&old, &new] {
            let (said, why) = start(root);
            assert!(said.is_empty() && why.contains("needs larch 60.0.0"), "{said}{why}");
            assert!(why.contains(&format!("`/implement-epic a/app#1 {file}`")), "{why}");
            assert_eq!(ran(&sandbox), "", "nothing ran");
            assert_eq!(binary.exists(), replaced, "nothing is installed");
        }
    }
    // With the continuation on the epic, the run is over.
    put(&own.join("resume"), b"/implement-epic a/app#1\n");
    let (_, why) = start(&new);
    assert!(ran(&sandbox).starts_with("61.0.0 "), "{why}");
}

/// The `resume` line of a release that keeps none is kept by this script.
#[test]
fn the_script_keeps_the_resume_line_of_an_earlier_release() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let own = looped(&sandbox, LOOP, "a/app#1", &old, "-");
    let at = own.display().to_string();
    let resume = own.join("resume");
    let kept = || fs::read_to_string(&resume).unwrap_or_default();
    // Handed over from the upgrade, or guarded by its script.
    for root in [&new, &old] {
        let end = || output(&sandbox, &new.join("scripts/larch.sh"), root, &["loop-end", "--loop", &at]);
        let command = "/implement-epic a/app#1 /c d.md --limit 2";
        let said = format!("stop\ttripwire\tx\nresume\t{command}\ntable\n\n\n");
        put(&sandbox.join("say"), said.as_bytes());
        let ended = end();
        assert!(ended.status.success(), "{ended:?}");
        assert_eq!(ended.stdout, said.as_bytes());
        assert_eq!(kept(), format!("{command}\n"));
        assert!(ran(&sandbox).starts_with("60.0.0 "));
        if root == &old {
            // What is kept of an end doesn't depend on who handed it over.
            continue;
        }
        // A failed one keeps no command of an earlier stop.
        put(&sandbox.join("code"), b"7");
        let ended = end();
        assert_eq!(ended.status.code(), Some(7), "{ended:?}");
        assert_eq!(ended.stdout, said.as_bytes());
        assert_eq!(kept(), "");
        fs::remove_file(sandbox.join("code")).expect("code");
        end();
        put(&sandbox.join("say"), b"start\t/next.md\n");
        assert!(end().status.success());
        assert_eq!(fs::read_to_string(&resume).expect("resume"), "", "no command");
        // One that can't be kept is still printed.
        fs::remove_file(&resume).expect("resume");
        fs::create_dir(&resume).expect("unwritable");
        put(&sandbox.join("say"), said.as_bytes());
        let ended = end();
        assert!(ended.status.success() && ended.stdout == said.as_bytes(), "{ended:?}");
        assert!(String::from_utf8_lossy(&ended.stderr).contains("cannot be written"), "{ended:?}");
        // The next one finds no command to keep.
        fs::remove_dir(&resume).expect("resume");
        ran(&sandbox);
    }
    // The run it stopped resumes with what it printed.
    looped(&sandbox, LOOP, "a/app#1", &old, "tripwire");
    put(&old.join(BRIEF), b"changed");
    for (given, tail) in [
        (&[][..], "/c d.md --limit 2"),
        (&["--limit", "5"], "/c d.md --limit 5"),
        (&["--continuation", "/e.md"], "/e.md --limit 2"),
    ] {
        let (_, why) = start_said(&sandbox, &new, "a/app#1", given);
        assert!(why.contains(&format!("`/implement-epic a/app#1 {tail}`")), "{why}");
    }
}

/// A run started with `--asap` goes on with it, whatever else its command names.
#[test]
fn the_script_resumes_an_urgent_run_as_one() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let own = looped(&sandbox, LOOP, "a/app#1", &old, "tripwire");
    put(&old.join(BRIEF), b"changed");
    put(&own.join("loop"), b"L1\n");
    for (flag, resume, given, tail) in [
        ("L1\n", "/c.md --limit 2 --asap", &[][..], "/c.md --limit 2 --asap"),
        ("L1\n", "/c.md --limit 2 --asap", &["--limit", "5", "--asap"], "/c.md --limit 5 --asap"),
        ("L1\n", "/c.md --asap", &[], "/c.md --asap"),
        // Another loop of the epic had it.
        ("L0\n", "/c.md", &[], "/c.md"),
        ("L0\n", "/c.md", &["--asap"], "/c.md --asap"),
    ] {
        put(&own.join("asap"), flag.as_bytes());
        put(&own.join("resume"), format!("/implement-epic a/app#1 {resume}\n").as_bytes());
        let (_, why) = start_said(&sandbox, &new, "a/app#1", given);
        assert!(why.contains(&format!("and `/implement-epic a/app#1 {tail}`")), "{why}");
    }
}

/// The restoration a refusal names runs in the shell that got the refusal.
#[test]
fn the_restoration_command_names_its_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    looped(&sandbox, LOOP, "a/app#1", &old, "tripwire");
    let rejected = old.join("bin/larch");
    let mark = sandbox.join("replacement");
    executable(&rejected, &replacement(""));
    let refused = || start_said(&sandbox, &old, "a/app#1", &[]).1;
    let why = refused();
    let at = new.display();
    let command = format!(
        "CLAUDE_PLUGIN_ROOT=\"{at}\" env -u LARCH_BINARY \"{at}/scripts/larch.sh\" implement-epic approvals restore"
    );
    assert!(why.contains(&format!("`{command}`")), "{why}");
    Command::new("/bin/sh")
        .env("CLAUDE_PLUGIN_ROOT", &old)
        .env("LARCH_BINARY", &rejected)
        .args(["-c", &command])
        .assert()
        .success();
    assert_eq!(ran(&sandbox), format!("61.0.0 {at} implement-epic approvals restore\n"));
    assert!(!mark.exists(), "the rejected executable ran");
    // One with no script or no executable that may run is not named.
    for file in ["scripts/larch.sh", "bin/larch"] {
        let bytes = fs::read_to_string(new.join(file)).expect("file");
        fs::remove_file(new.join(file)).expect("file");
        put(&new.join(file), bytes.as_bytes());
        let why = refused();
        assert!(why.contains("`implement-epic approvals restore` with any larch"), "{why}");
        executable(&new.join(file), &bytes);
    }
}

/// The run of a continuation, its `run.tsv` and its loop are of the epic, or
/// its loop's pin chooses nothing.
#[test]
fn a_continuation_follows_its_own_epics_loop_alone() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let one = looped(&sandbox, LOOP, "a/app#1", &new, "done");
    let two = looped(&sandbox, "loop-github.com_2fb_2fapp_232", "b/app#2", &old, "done");
    let mine = run_of(&one, "one", "a/app#1");
    let theirs = run_of(&two, "two", "b/app#2");
    let start = |epic: &str, file: &str| start_said(&sandbox, &new, epic, &["--continuation", file]);
    assert_eq!(start("b/app#2", &theirs).0, handover(&old));
    assert_eq!(ran(&sandbox), "");
    // Another epic's run is larch's to refuse, by the running installation.
    for (epic, file) in [("a/app#1", &mine), ("a/app#1", &theirs), ("b/app#2", &mine)] {
        let (said, why) = start(epic, file);
        assert_eq!(said, "", "{why}");
        assert!(ran(&sandbox).starts_with("61.0.0 "), "{epic} {file}: {why}");
    }
    let run = one.with_file_name("one");
    let pairs = fs::read_to_string(run.join("run.tsv")).expect("run.tsv");
    for (from, to) in [
        (one.display().to_string(), two.display().to_string()),
        ("a/app#1".to_owned(), "b/app#2".to_owned()),
        (format!("loop\t{}\n", one.display()), String::new()),
    ] {
        put(&run.join("run.tsv"), pairs.replace(&from, &to).as_bytes());
        let (said, why) = start("a/app#1", &mine);
        assert_eq!(said, "");
        assert!(why.contains("do not name the same epic"), "{why}");
        assert_eq!(ran(&sandbox), "", "nothing ran");
    }
}

/// A full reference or a URL is matched with its host, and a number, whose
/// project this script does not resolve, never chooses an installation.
#[test]
fn a_number_never_chooses_an_installation() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [old, new] = two_installed(&sandbox);
    let other = looped(&sandbox, "loop-github.com_2fb_2fapp_231", "b/app#1", &old, "tripwire");
    let kept = fs::read(other.join("sessions.tsv")).expect("ledger");
    let start = |epic: &str| start_said(&sandbox, &new, epic, &[]);
    let refused = |epic: &str, named: &str| {
        let (said, why) = start(epic);
        assert_eq!(said, "", "{why}");
        // What the reference must say comes first (#10130): the commands after
        // it are those of the loop it matched.
        let first = format!("refused `{epic}` alone does not say whose epic it is. Give the full reference, ");
        assert!(why.starts_with(&first), "{why}");
        let matched = why.split("It matched the stopped run of ").nth(1).expect("the loops");
        let (matched, _) = matched.split_once(". ").expect("sentence");
        assert!(matched.split(", ").any(|epic| epic == named), "{why}");
        assert!(why.contains(&format!(": the run of {named} keeps")), "{why}");
        assert!(why.contains("`implement-epic loop-relocate --loop /"), "{why}");
        assert_eq!(ran(&sandbox), "", "nothing ran");
    };
    let git = sandbox.join(".git");
    let table = sandbox.join("tools-config.toml");
    for own_loop in [false, true] {
        if own_loop {
            looped(&sandbox, LOOP, "a/app#1", &new, "tripwire");
        }
        // No origin, an origin, a table of epic homes, a linked worktree.
        refused("1", "b/app#1");
        if own_loop {
            let (_, why) = start("a/app#1");
            assert!(ran(&sandbox).starts_with("61.0.0 "), "{why}");
            assert_eq!(start("b/app#1").0, handover(&old));
            assert_eq!(fs::read(other.join("sessions.tsv")).expect("ledger"), kept, "left as it was");
            continue;
        }
        put(&git.join("config"), b"[remote \"origin\"]\n\turl = git@github.com:a/app.git\n");
        refused("#1", "b/app#1");
        put(&table, b"[larch-epics]\nepic_repo = \"a/app\"\n");
        refused("01", "b/app#1");
        fs::remove_dir_all(&git).expect("git");
        put(&git, b"gitdir: /elsewhere/.git/worktrees/x\n");
        refused("1", "b/app#1");
        fs::remove_file(&git).expect("git");
        fs::remove_file(&table).expect("table");
        // The full reference says which.
        for epic in ["a/app#1", "https://github.com/a/app/issues/1", "2", "&1"] {
            let (_, why) = start(epic);
            assert!(ran(&sandbox).starts_with("61.0.0 "), "{epic}: {why}");
        }
        assert_eq!(start("b/app#1").0, handover(&old));
        assert_eq!(fs::read(other.join("sessions.tsv")).expect("ledger"), kept, "left as it was");
    }
    // A number goes on with the running installation when that is the one.
    fs::remove_dir_all(other).expect("other");
    let (_, why) = start("1");
    assert!(ran(&sandbox).starts_with("61.0.0 "), "{why}");

    // One reference on two hosts.
    looped(&sandbox, "loop-one.test_2fg_2fsub_261", "g/sub&1", &old, "tripwire");
    looped(&sandbox, "loop-two.test_3a8443_2fg_2fsub_261", "g/sub&1", &new, "tripwire");
    refused("g/sub&1", "g/sub&1");
    refused("&1", "g/sub&1");
    // One that ended at its limit counts too, by the continuation that this
    // machine alone holds.
    let limited = looped(&sandbox, "loop-github.com_2fc_2fapp_231", "c/app#1", &old, "limit");
    let held = run_of(&limited, "c-app-1", "c/app#1");
    put(&limited.join("resume"), format!("/implement-epic c/app#1 {held} --limit 2\n").as_bytes());
    looped(&sandbox, "loop-github.com_2fd_2fapp_231", "d/app#1", &old, "tripwire");
    for named in ["c/app#1", "d/app#1"] {
        let (said, why) = start("1");
        assert_eq!(said, "", "{why}");
        let matched = why.split("It matched the stopped run of ").nth(1).expect("the loops");
        let (matched, _) = matched.split_once(". ").expect("sentence");
        assert_eq!(matched.matches(named).count(), 1, "{matched}");
    }
    assert_eq!(start("https://one.test/groups/g/sub/-/epics/1").0, handover(&old));
    for url in ["https://Two.test:8443/groups/g/sub/-/work_items/1/", "https://three.test/groups/g/sub/-/epics/1"] {
        let (_, why) = start(url);
        assert!(ran(&sandbox).starts_with("61.0.0 "), "{url}: {why}");
    }
}

/// #9795: a `loop-end` that succeeds prints the `terminal` line last, once,
/// when it ends the invocation, and none when the loop goes on.
#[test]
fn loop_end_prints_the_terminal_command_of_the_end() {
    let row = |n: u32, verdict: &str| {
        let first = "20260102T030405Z-0001";
        format!("{n}\t20260102T03040{n}Z-0001\t{first}\t2026-01-02T03:04:05.678Z\tepic\t{verdict}\t-\n")
    };
    let head = "session\tid\tloop\tlaunched\tcontinuation\tverdict\twhy\n";
    for (rows, first, terminal) in [
        (row(5, "-"), "start\tbroken\t", None),
        (
            row(5, "broken") + &row(6, "-"),
            "stop\tbroken\t",
            Some("terminal\tlifecycle-failure"),
        ),
    ] {
        let temp = TempDir::new().expect("sandbox");
        let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
        make_run(&sandbox);
        hold_run(&sandbox, "a/app#1");
        put(&sandbox.join("loop/sessions.tsv"), format!("{head}{rows}").as_bytes());
        let looped = sandbox.join("loop").display().to_string();
        let end = |more: &[&str]| {
            let words = [&["loop-end", "--loop", &looped], more].concat();
            let ended = output(&sandbox, &cargo_bin("larch"), &sandbox.join("plugin"), &words);
            assert!(ended.status.success(), "{}", String::from_utf8_lossy(&ended.stderr));
            String::from_utf8(ended.stdout).expect("text")
        };
        // Nothing shows that the session's agent has ended (#10624).
        let printed = end(&[]);
        assert!(printed.starts_with("working\t") && printed.lines().count() == 1, "{printed}");
        let printed = end(&["--ended"]);
        assert!(printed.starts_with(first), "{printed}");
        let named = printed.lines().filter(|line| line.starts_with("terminal\t"));
        assert_eq!(Vec::from_iter(named), Vec::from_iter(terminal), "{printed}");
        assert!(terminal.is_none_or(|line| printed.lines().last() == Some(line)), "{printed}");
    }
}

/// The record of the moves of the epic whose loop is named `name`.
fn moves_of(sandbox: &Path, name: &str) -> PathBuf {
    sandbox.join(".local/state/larch/implement-epic/moves").join(name)
}

/// Record the move of `epic`'s loop in `of`, stopped after its session `i`,
/// from `from` to `to`, each an installation and the text of its pin, before
/// any that is recorded, and the evidence of it.
fn record_move(sandbox: &Path, epic: &str, of: &Path, from: (&Path, &str), to: (&Path, &str)) {
    let name = of.file_name().and_then(|name| name.to_str()).expect("name");
    let record = moves_of(sandbox, name);
    let hex = |text: &str| larch_core::hex_lower(&Sha256::digest(text));
    let side = |(root, pin): (&Path, &str)| {
        put(&record.with_file_name("pins").join(hex(pin)), pin.as_bytes());
        let patch = if root.ends_with("runtime") { "patch-0123456789abcdef" } else { "-" };
        format!("{}\t{}\t{patch}", root.display(), hex(pin))
    };
    let earlier = fs::read_to_string(&record).unwrap_or_default();
    let earlier: String = earlier.split_inclusive('\n').filter(|line| line.starts_with("move\t")).collect();
    let host = if epic.contains('&') { "g.example" } else { "github.com" };
    // The way back is of the session after.
    let session = if earlier.is_empty() { "1\ti\tl" } else { "2\tj\tj" };
    let text = format!(
        "moves\t1\nepic\t{epic}\nhost\t{host}\nmove\t{}\t{session}\t{}\t{}\t{}\t-\n{earlier}",
        of.display(),
        hex("x"),
        side(from),
        side(to)
    );
    put(&record, text.as_bytes());
    let known = sandbox.join(".local/state/larch/implement-epic/installations").join(hex(epic));
    let known = fs::read_to_string(known).unwrap_or_default();
    if !known.contains("moved:") {
        let line = format!("{known}moved:{name}\t{epic}\n");
        put(&sandbox.join(".local/state/larch/implement-epic/installations").join(hex(epic)), line.as_bytes());
    }
}

/// The session `j` of the copy at `copy` took the move of the loop `of`, and
/// has `verdict`; its run's directory.
fn taken(sandbox: &Path, epic: &str, of: &Path, copied: &str, verdict: &str) -> String {
    let own = of.display().to_string();
    let rows = format!("session\n1\ti\tl\tt\tepic\tblocked\t-\n2\tj\tj\tt\tepic\t{verdict}\t-\n");
    put(&of.join("sessions.tsv"), rows.as_bytes());
    put(&of.join("installation.tsv"), copied.as_bytes());
    put(&of.join("loop"), b"j\n");
    record_of(sandbox, epic, &own, copied);
    record_of(sandbox, epic, "j", copied);
    let moved = of.with_file_name("moved");
    let pairs = format!("epic\t{epic}\nid\tj\nloop\t{own}\nloop_id\tj\n");
    put(&moved.join("epic"), format!("{epic}\n").as_bytes());
    put(&moved.join("run.tsv"), pairs.as_bytes());
    put(&moved.join("continue.md"), b"x\n");
    put(&moved.join("installation.tsv"), copied.as_bytes());
    moved.display().to_string()
}

/// The script holds every command of a moved run to the move: the copy starts
/// it, nothing else of the epic goes on, and no root a pin names runs by that
/// alone (#9917).
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one move, followed through each of its stages"
)]
fn the_script_follows_a_move_to_a_patched_copy_and_no_other_root() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [release, later] = two_installed(&sandbox);
    let copy = patched_copy(&sandbox, &release, &FILES);
    let ran = || ran(&sandbox);
    let epic = "a/app#1";
    let of = looped(&sandbox, LOOP, epic, &release, "blocked");
    let held = run_of(&of, "stopped", epic);
    let stopped = of.with_file_name("stopped").display().to_string();
    let copied = pin(&copy, "60.0.0", &sha(&copy.join("bin/larch")), &FILES);
    record_move(&sandbox, epic, &of, (&release, &pin_two(&release)), (&copy, &copied));
    let own = of.display().to_string();
    let verb = |root: &Path, verb: &[&str]| {
        run_alone(&sandbox, &root.join("scripts/larch.sh"), root, verb)
    };
    let refused = |what: &str, says: &str, (done, why): (bool, String)| {
        assert!(!done && why.contains(says), "{what}: {why}");
        assert_eq!(ran(), "", "{what} ran something");
    };

    // Prepared: only the copy's own start goes on, however the epic is named.
    for root in [&release, &later] {
        let (said, why) = start_said(&sandbox, root, epic, &[]);
        assert_eq!(said, handover(&copy), "{why}");
        assert_eq!(ran(), "");
    }
    for name in [epic, "1", "https://github.com/a/app/issues/1"] {
        let (done, why) = start_loop(&sandbox, &copy, name, &[]);
        assert!(done, "{name}: {why}");
        assert!(ran().starts_with(&format!("60.0.0 {} ", copy.display())), "{name}");
    }
    for root in [&release, &later, &copy] {
        let waits = "its next session is not started";
        refused("log", waits, verb(root, &["log", "--run", &stopped, "--step", "s"]));
        refused("loop-end", waits, verb(root, &["loop-end", "--loop", &own]));
        if root == &later {
            continue;
        }
        for free in [
            vec!["stop-jobs", "--run", &stopped],
            vec!["loop-hold", "--loop", &own],
            vec!["approvals", "restore"],
        ] {
            let (done, why) = verb(root, &free);
            assert!(done && !ran().is_empty(), "{free:?}: {why}");
        }
    }
    let elsewhere = sandbox.join("other").display().to_string();
    let start = ["loop-start", "--epic", epic, "--scratch", &elsewhere];
    for root in [&release, &copy] {
        refused("another scratch directory", "goes on in ", verb(root, &start));
    }
    // Another epic, and the same reference on another host, go on as ever.
    for (name, other) in [("loop-github.com_2fa_2fapp_232", "a/app#2"), ("loop-g.example_2fa_2fapp_231", epic)] {
        let other = looped(&sandbox, name, other, &release, "blocked").display().to_string();
        let (done, why) = verb(&release, &["loop-end", "--loop", &other]);
        assert!(done && ran().starts_with("60.0.0 "), "{name}: {why}");
        fs::remove_dir_all(other).expect("removed");
    }
    // A changed copy, a changed pin of it and a lost receipt run nothing.
    let pins = sandbox.join(".local/state/larch/implement-epic/moves/pins");
    let kept = pins.join(larch_core::hex_lower(&Sha256::digest(&copied)));
    for (file, says) in [
        (copy.join(BRIEF), "has changed: an installed file"),
        (kept, "is missing or has changed"),
        (copy.with_file_name("receipt"), "its receipt, manifest or executable has changed"),
    ] {
        let before = fs::read(&file).expect("file");
        fs::write(&file, b"changed").expect("changed");
        refused(says, says, start_loop(&sandbox, &release, epic, &[]));
        fs::write(&file, before).expect("put back");
    }

    // Taken: the loop's pin names the copy, and its sessions are its own.
    let sessions = of.join("sessions.tsv");
    let rows = "session\n1\ti\tl\tt\tepic\tblocked\t-\n2\tj\tj\tt\tepic\t";
    let moved = taken(&sandbox, epic, &of, &copied, "-");
    record(&sandbox, "l", &pin_two(&release));
    for root in [&release, &later, &copy] {
        let (done, why) = verb(root, &["log", "--run", &moved]);
        assert!(done, "{why}");
        assert!(ran().starts_with(&format!("60.0.0 {} ", copy.display())));
        refused("the run before", "is superseded", verb(root, &["log", "--run", &stopped]));
        refused(
            "its continuation",
            "is superseded",
            start_loop(&sandbox, root, epic, &["--continuation", &held]),
        );
        refused("another scratch directory", "goes on in ", verb(root, &start));
    }
    // Without the record, or with a pin that disagrees with the move, nothing
    // runs, whichever installation is asked.
    let record_file = moves_of(&sandbox, LOOP);
    let recorded = fs::read_to_string(&record_file).expect("record");
    fs::remove_file(&record_file).expect("removed");
    for root in [&release, &copy] {
        refused("no record", "is missing", verb(root, &["log", "--run", &moved]));
        refused("no record", "is missing", start_loop(&sandbox, root, epic, &[]));
    }
    let digest = larch_core::hex_lower(&Sha256::digest(&copied));
    put(&record_file, recorded.replace(&digest, &"0".repeat(64)).as_bytes());
    refused("another pin", "is not the record of larch at", verb(&release, &["log", "--run", &moved]));
    put(&record_file, recorded.as_bytes());
    let own_pin = of.join("installation.tsv");
    put(&own_pin, copied.replace("version\t60.0.0", "version\t60.0.9").as_bytes());
    for root in [&release, &copy] {
        refused("another pin", "is not the record of larch at", verb(root, &["log", "--run", &moved]));
        refused("another pin", "is not the record of larch at", start_loop(&sandbox, root, epic, &[]));
    }
    put(&own_pin, copied.as_bytes());

    // The moved run is over: the next start is a fresh one, on any larch.
    put(&sessions, format!("{rows}done\t-\n").as_bytes());
    let (done, why) = start_loop(&sandbox, &later, epic, &[]);
    assert!(done && ran().starts_with("61.0.0 "), "{why}");
    refused("the run before", "is superseded", verb(&copy, &["log", "--run", &stopped]));

    // A record or a ledger that does not fit it stops everything of the epic.
    for (file, text) in [(&record_file, "moves\t1\nepic\ta/app#1\nhost\tgithub.com\nmove\t/x\n"), (&sessions, "session\n")] {
        let before = fs::read(file).expect("file");
        put(file, text.as_bytes());
        let tell = "larch cannot tell which installation it moved to";
        refused("a start", tell, start_loop(&sandbox, &copy, epic, &[]));
        refused("a verb", tell, verb(&copy, &["log", "--run", &moved]));
        put(file, &before);
    }
}

/// A session that was handed over still has the other installation's
/// `CLAUDE_PLUGIN_ROOT`, by which the skill words each command: that script
/// takes a root the epic's move names, there and back, and no other (#9917).
#[test]
fn either_script_hands_a_moved_run_over() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [release, later] = two_installed(&sandbox);
    let copy = patched_copy(&sandbox, &release, &FILES);
    let copied = pin(&copy, "60.0.0", &sha(&copy.join("bin/larch")), &FILES);
    let epic = "a/app#1";
    let of = looped(&sandbox, LOOP, epic, &release, "blocked");
    let scratch = sandbox.join("scratch").display().to_string();
    // `CLAUDE_PLUGIN_ROOT="<root>" "${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" …`
    let by = |script: &Path, root: &Path, verb: &[&str]| {
        let (done, why) = run_alone(&sandbox, &script.join("scripts/larch.sh"), root, verb);
        (done, why, ran(&sandbox))
    };
    let start = ["loop-start", "--scratch", &scratch, "--epic", epic];
    let same = "must be of the same copy";
    let (done, why, _) = by(&release, &copy, &start);
    assert!(!done && why.contains(same), "no move: {why}");

    record_move(&sandbox, epic, &of, (&release, &pin_two(&release)), (&copy, &copied));
    // A number does not say whose epic it is, and its move names the root.
    let numbered = ["loop-start", "--scratch", &scratch, "--epic", "1"];
    for (verb, root) in [(&start[..], &copy), (&numbered, &copy), (&["approvals", "restore"], &release)] {
        let script = if root == &copy { &release } else { &copy };
        let (done, why, ran) = by(script, root, verb);
        assert!(done && ran.starts_with(&format!("60.0.0 {} ", root.display())), "{verb:?}: {why}");
    }
    let moved = taken(&sandbox, epic, &of, &copied, "blocked");
    let (done, why, ran_by) = by(&release, &copy, &["log", "--run", &moved]);
    assert!(done && ran_by.starts_with(&format!("60.0.0 {} ", copy.display())), "{why}");
    // Another epic, another command and another root go on as ever.
    for (script, root, verb) in [
        (&release, &copy, vec!["loop-start", "--scratch", &scratch, "--epic", "a/app#2"]),
        (&release, &copy, vec!["move-check"]),
        (&copy, &later, start.to_vec()),
        (&later, &copy, vec!["loop-start", "--scratch", &scratch, "--epic", "2"]),
    ] {
        let (done, why, ran) = by(script, root, &verb);
        assert!(!done && why.contains(same) && ran.is_empty(), "{verb:?}: {why}");
    }
    let brief = copy.join(BRIEF);
    let text = fs::read(&brief).expect("brief");
    fs::write(&brief, b"changed").expect("changed");
    assert!(by(&release, &copy, &start).1.contains(same));
    fs::write(&brief, text).expect("put back");

    // A move back by its folder is cancelled by `--undo`.
    record_move(&sandbox, epic, &of, (&copy, &copied), (&release, &pin_two(&release)));
    let record = moves_of(&sandbox, LOOP);
    let undo = format!("patch use --undo --epic {epic}");
    let (_, why, _) = by(&release, &release, &["log", "--run", &moved]);
    assert!(why.contains(&undo), "{why}");
    // The one `--undo` prepared is cancelled by the copy it leaves.
    let text = fs::read_to_string(&record).expect("record");
    for (mark, says) in [("back", "larch cannot tell which installation it moved to"), ("undo", "its next session is not started")] {
        put(&record, text.replacen("\t-\n", &format!("\t{mark}\n"), 1).as_bytes());
        let (_, why, _) = by(&release, &release, &["log", "--run", &moved]);
        assert!(why.contains(says), "{mark}: {why}");
    }
    for start in [&start, &numbered] {
        let (done, why, ran) = by(&copy, &release, start);
        assert!(done && ran.starts_with(&format!("60.0.0 {} ", release.display())), "{why}");
    }
    let (_, why, _) = by(&release, &release, &["log", "--run", &moved]);
    assert!(why.contains(&format!("patch use \"{}\" --epic {epic}", copy.display())), "{why}");
    // Taken back, a move to the same copy again is a move forward.
    let rows = "session\n1\ti\tl\tt\tepic\tblocked\t-\n2\tj\tj\tt\tepic\tblocked\t-\n3\tk\tk\tt\tepic\tblocked\t-\n";
    put(&of.join("sessions.tsv"), rows.as_bytes());
    record_move(&sandbox, epic, &of, (&release, &pin_two(&release)), (&copy, &copied));
    let text = fs::read_to_string(&record).expect("record").replacen("\t2\tj\tj\t", "\t3\tk\tk\t", 1);
    put(&record, text.as_bytes());
    let (_, why, _) = by(&release, &release, &["log", "--run", &moved]);
    assert!(why.contains(&undo), "{why}");
}

/// What the script judges by every recorded move, and by the loop that each
/// one names, wherever the command's own scratch directory is (#9917).
#[test]
fn the_script_judges_a_run_by_every_move_of_its_epic() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [release, _] = two_installed(&sandbox);
    let copy = patched_copy(&sandbox, &release, &FILES);
    let copied = pin(&copy, "60.0.0", &sha(&copy.join("bin/larch")), &FILES);
    let epic = "a/app#1";
    let of = looped(&sandbox, LOOP, epic, &release, "blocked");
    let held = run_of(&of, "stopped", epic);
    let stopped = of.with_file_name("stopped").display().to_string();
    record_move(&sandbox, epic, &of, (&release, &pin_two(&release)), (&copy, &copied));
    let verb = |verb: &[&str]| {
        let (done, why) = run_alone(&sandbox, &release.join("scripts/larch.sh"), &release, verb);
        (done, why, ran(&sandbox))
    };
    let refused = |says: &str, argv: &[&str]| {
        let (done, why, ran) = verb(argv);
        assert!(!done && why.contains(says) && ran.is_empty(), "{argv:?}: {why}");
    };
    let scratch = sandbox.join("scratch").display().to_string();
    let elsewhere = sandbox.join("elsewhere").display().to_string();
    let migrate = ["migrate", "--epic", epic, "--scratch", &elsewhere];
    let record = ["record-session", "--epic", epic, "--session", "1", "--key", "i"];
    refused("its next session is not started", &migrate);
    refused("its next session is not started", &record);
    let moved = taken(&sandbox, epic, &of, &copied, "limit");
    refused("is superseded", &record);
    assert!(verb(&migrate).0);

    // The limit ended the run: its owner is found from any scratch directory,
    // for the continuation that is given and the one `loop-end` left.
    let start = |scratch: &str, extra: &[&str]| {
        [&["loop-start", "--scratch", scratch, "--epic", epic], extra].concat().join("\n")
    };
    let split = |line: &str| line.split('\n').map(str::to_owned).collect::<Vec<_>>();
    for scratch in [&scratch, &elsewhere] {
        let line = split(&start(scratch, &["--continuation", &held]));
        refused("is superseded", &line.iter().map(String::as_str).collect::<Vec<_>>());
    }
    let own = format!("{moved}/continue.md");
    for scratch in [&scratch, &elsewhere] {
        let line = split(&start(scratch, &["--continuation", &own]));
        let argv: Vec<&str> = line.iter().map(String::as_str).collect();
        let said = output(&sandbox, &release.join("scripts/larch.sh"), &release, &argv);
        assert_eq!(String::from_utf8_lossy(&said.stdout), handover(&copy), "{said:?}");
    }
    put(&of.join("resume"), format!("/implement-epic {epic} {held} --limit 2\n").as_bytes());
    refused("is superseded", &["loop-start", "--scratch", &scratch, "--epic", epic]);
    fs::remove_file(of.join("resume")).expect("no command");

    // A second move, of a loop in another scratch directory.
    let second = sandbox.join("elsewhere/implement-epic").join(LOOP);
    let first_record = fs::read_to_string(moves_of(&sandbox, LOOP)).expect("record");
    let line = first_record.lines().last().expect("move").to_owned();
    let newest = line.replace(&of.display().to_string(), &second.display().to_string());
    let both = first_record.replace(&line, &format!("{newest}\n{line}"));
    let ledger = "session\n1\ti\tl\tt\tepic\tblocked\t-\n2\tk\tk\tt\tepic\t-\t-\n";
    put(&second.join("sessions.tsv"), ledger.replace("\ti\t", "\tm\t").as_bytes());
    put(&second.join("epic"), b"a/app#1\n");
    put(&second.join("installation.tsv"), copied.as_bytes());
    let both = both.replacen("\t1\ti\t", "\t1\tm\t", 1);
    put(&moves_of(&sandbox, LOOP), both.as_bytes());
    refused("is superseded", &["log", "--run", &stopped]);

    // An older move that says it is over needs its loop no more; one that does
    // not stops everything of its run.
    let (before, last) = both.trim_end().rsplit_once('\n').expect("moves");
    let over = format!("{before}\n{}over\n", last.strip_suffix('-').expect("going"));
    fs::remove_file(of.join("sessions.tsv")).expect("lost");
    refused("cannot tell which installation", &["log", "--run", &stopped]);
    put(&moves_of(&sandbox, LOOP), over.as_bytes());
    refused("is superseded", &["log", "--run", &stopped]);
    // The newest one is lost: the way out is named, and works.
    fs::remove_file(second.join("sessions.tsv")).expect("lost");
    refused("patch use --give-up", &["loop-start", "--scratch", &scratch, "--epic", epic]);
    let ended = over.replacen("\t-\nmove", "\tover\nmove", 1);
    put(&moves_of(&sandbox, LOOP), ended.as_bytes());
    fs::remove_dir_all(&of).expect("lost");
    assert!(verb(&["loop-start", "--scratch", &scratch, "--epic", epic]).0);
    refused("is superseded", &["log", "--run", &stopped]);
}

/// Once a moved run is over and its ledger is lost, a key is judged by the loop
/// that this machine bound it to (#9917).
#[test]
fn the_script_judges_a_key_by_its_binding() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let [release, _] = two_installed(&sandbox);
    let copy = patched_copy(&sandbox, &release, &FILES);
    let copied = pin(&copy, "60.0.0", &sha(&copy.join("bin/larch")), &FILES);
    let epic = "a/app#1";
    let of = looped(&sandbox, LOOP, epic, &release, "blocked");
    record_move(&sandbox, epic, &of, (&release, &pin_two(&release)), (&copy, &copied));
    let [before, stopped, after] = [1, 2, 3].map(|day| format!("2026010{day}T000000Z-000{day}"));
    let record = moves_of(&sandbox, LOOP);
    let text = fs::read_to_string(&record).expect("record");
    let text = text.replace("\t1\ti\tl\t", &format!("\t1\t{stopped}\t{stopped}\t"));
    let going = text.trim_end().strip_suffix('-').expect("going");
    put(&record, format!("{going}over\n").as_bytes());
    for key in [&before, &after] {
        let text = format!("epic\t{epic}\nloop\t{}\nsession\t{key}\nloop_id\t{key}\n", of.display());
        put(&sandbox.join(".local/state/larch/implement-epic/bindings").join(key), text.as_bytes());
    }
    fs::remove_dir_all(&of).expect("lost");
    for (key, superseded) in [(&before, true), (&stopped, true), (&after, false)] {
        let argv = ["record-session", "--epic", epic, "--session", "1", "--key", key];
        let (done, why) = run_alone(&sandbox, &release.join("scripts/larch.sh"), &release, &argv);
        assert_eq!((done, why.contains("is superseded")), (!superseded, superseded), "{key}: {why}");
        assert_eq!(ran(&sandbox).is_empty(), superseded, "{key}");
    }
}

/// The record of a GitLab run's moves is named after its loop, so a verb needs
/// no GitLab checkout to find it (#9917).
#[test]
fn a_verb_of_a_gitlab_run_works_outside_a_checkout() {
    let temp = TempDir::new().expect("sandbox");
    let sandbox = fs::canonicalize(temp.path()).expect("sandbox");
    let (root, script, binary) = plugin_here(&sandbox);
    let larch = cargo_bin("larch");
    let epic = "g&3";
    let files = [".claude-plugin/plugin.json", "scripts/larch.sh"];
    // The script judges for itself, and so does larch: each by a run held to the
    // executable that it runs.
    for (by, held) in [(&script, &sha(&binary)), (&larch, &*LARCH_SHA)] {
        make_run(&sandbox);
        let pinned = pin(&root, VERSION, held, &files);
        let of = sandbox.join("implement-epic/loop-g.example_2fg_263");
        let own = of.display().to_string();
        for (name, text) in [("epic", "g&3\n"), ("protocol", "2\n"), ("installation.tsv", pinned.as_str())] {
            put(&of.join(name), text.as_bytes());
        }
        put(&sandbox.join("run/epic"), b"g&3\n");
        put(&sandbox.join("run/run.tsv"), format!("epic\t{epic}\nid\tj\nloop\t{own}\nloop_id\tj\n").as_bytes());
        put(&sandbox.join("run/installation.tsv"), pinned.as_bytes());
        record_of(&sandbox, epic, &own, &pinned);
        let logs = |text: &str| {
            let (done, why) = log(&sandbox, by, &root, text);
            assert!(done, "{why}");
            let logged = if by == &script {
                ran(&sandbox)
            } else {
                fs::read_to_string(sandbox.join("run/steps/s1/log.md")).expect("log")
            };
            assert!(logged.contains(text), "{logged}");
        };
        logs("never moved");
        let from = pin(&root, "1.0.0", held, &files);
        let rows = "session\tid\tloop\tlaunched\tcontinuation\tverdict\twhy\n1\ti\tl\tt\tepic\tblocked\t-\n2\tj\tj\tt\tepic\t-\t-\n";
        put(&of.join("sessions.tsv"), rows.as_bytes());
        record_move(&sandbox, epic, &of, (&sandbox.join("old"), &from), (&root, &pinned));
        logs("after the move");
        put(&of.join("sessions.tsv"), rows.split_inclusive('\n').take(2).collect::<String>().as_bytes());
        let (done, why) = log(&sandbox, by, &root, "prepared");
        assert!(!done && why.contains("its next session is not started"), "{why}");
        assert_eq!(ran(&sandbox), "", "nothing ran");
        for left in ["run", "loop", "implement-epic", ".local"] {
            fs::remove_dir_all(sandbox.join(left)).expect("the next one's");
        }
    }
}
