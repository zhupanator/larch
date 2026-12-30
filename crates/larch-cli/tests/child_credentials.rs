//! What a program that larch starts without its process runner gets of the
//! caller's credentials. A stand-in notes which of them it sees, by name. The
//! starts of `bgjob` have their test in `bgjob.rs`, and `larch lint rule
//! subprocess-via-runner` holds every place to the same.
#![cfg(unix)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

use larch_test_support::write_program;
use tempfile::TempDir;

/// Made-up credentials: one that larch has never heard of, GitHub's, one that a
/// nested larch signs in with, and Cargo's own. The last is an ordinary setting.
const CALLER: [&str; 5] = [
    "ODD_TOKEN",
    "GH_TOKEN",
    "OPENAI_API_KEY",
    "CARGO_REGISTRY_TOKEN",
    "PLAIN",
];
const NESTED_LARCH: &str = "OPENAI_API_KEY PLAIN";
const CARGO: &str = "CARGO_REGISTRY_TOKEN PLAIN";
const NOTHING: &str = "PLAIN";

struct Sandbox {
    _folder: TempDir,
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let folder = tempfile::Builder::new()
            .prefix("larch-credentials-")
            .tempdir_in("/tmp")
            .expect("folder");
        let root = folder.path().canonicalize().expect("path");
        Self {
            _folder: folder,
            root,
        }
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        fs::write(&path, text).expect("file");
        path
    }

    /// A program that notes its first two arguments and the names it sees, and
    /// goes on with `rest`.
    fn stand_in(&self, name: &str, rest: &str) -> PathBuf {
        let path = self.write(name, "");
        fs::remove_file(&path).expect("no file yet");
        let seen = CALLER.map(|name| format!("${{{name}+ {name}}}")).concat();
        let seen = format!("printf '%s\\n' \"$1 $2:{seen}\" >> '{}'", self.seen());
        write_program(&path, &format!("#!/bin/sh\n{seen}\n{rest}\n"));
        path
    }

    fn seen(&self) -> String {
        self.root.join("seen").display().to_string()
    }

    fn larch(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_larch"));
        command.args(arguments).current_dir(&self.root);
        for name in CALLER {
            command.env(name, "made-up");
        }
        command
    }

    /// Whether the programs were these, by their first two arguments, and each saw
    /// only `names`. The last one may outlive larch.
    fn assert_seen(&self, programs: &[&str], names: &str, output: &Output) {
        // The limit only ends a hang.
        let start = Instant::now();
        let seen = loop {
            let seen = fs::read_to_string(self.seen()).unwrap_or_default();
            if seen.lines().count() >= programs.len() || start.elapsed() > Duration::from_mins(1) {
                break seen;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let expected = programs.iter().map(|program| format!("{program}: {names}\n"));
        let expected: Vec<_> = expected.collect();
        let said = String::from_utf8_lossy(&output.stderr);
        assert_eq!(seen, expected.concat(), "{said}");
    }
}

fn text(path: &Path) -> &str {
    path.to_str().expect("UTF-8 path")
}

#[test]
fn a_hook_starts_larch_with_its_own_credentials_alone() {
    let sandbox = Sandbox::new();
    sandbox.stand_in("scripts/larch.sh", "");
    let output = sandbox
        .larch(&["hook", "cleanup-sessionstart"])
        .env("CLAUDE_PLUGIN_ROOT", &sandbox.root)
        .env("TMPDIR", &sandbox.root)
        .output()
        .expect("larch");
    sandbox.assert_seen(&["bgjob reap", "cleanup run"], NESTED_LARCH, &output);
}

#[test]
fn a_step_starts_larch_with_its_own_credentials_alone() {
    let sandbox = Sandbox::new();
    // The second log fails, so that the failure is logged too.
    let fails = "case \"$*\" in *parent-issue\\ --input-file*) exit 1 ;; esac";
    sandbox.stand_in("scripts/larch.sh", fails);
    sandbox.write("session-env.sh", "RUN_ID=testrun\n");
    sandbox.write("plan.txt", "a plan\n");
    sandbox.write("parent-issue.md", "an issue\n");
    let folder = text(&sandbox.root);
    let arguments = ["plan", "step1-log", "--implement-tmpdir", folder];
    let output = sandbox
        .larch(&arguments)
        .args(["--goal-text", "goal"])
        .env("CLAUDE_PLUGIN_ROOT", &sandbox.root)
        .output()
        .expect("larch");
    let started = [
        "plan compose-goals-test",
        "run-log write",
        "run-log write",
        "run-log append-failure",
    ];
    sandbox.assert_seen(&started, NESTED_LARCH, &output);
}

#[test]
fn a_steps_replacement_programs_get_no_credential() {
    let sandbox = Sandbox::new();
    sandbox.write("session-env.sh", "RUN_ID=testrun\n");
    sandbox.write("plan.txt", "a plan\n");
    let compose = sandbox.stand_in("compose.sh", "");
    let log = sandbox.stand_in("log.sh", "");
    let folder = text(&sandbox.root);
    let output = sandbox
        .larch(&["plan", "step1-log", "--implement-tmpdir", folder])
        .args(["--goal-text", "goal"])
        .env("CLAUDE_PLUGIN_ROOT", &sandbox.root)
        .env("RUN_STEP1_COMPOSE_CMD", &compose)
        .env("RUN_STEP1_LARCH_LOG_SH", &log)
        .output()
        .expect("larch");
    let composed = format!("--plan-file {}", text(&sandbox.root.join("plan.txt")));
    sandbox.assert_seen(&[&composed, "run-log write"], NOTHING, &output);
}

#[test]
fn the_lint_starts_git_and_cargo_without_a_credential() {
    let sandbox = Sandbox::new();
    let manifest = "[workspace]\nmembers = [\"crates/larch-core\"]\nresolver = \"3\"\n";
    sandbox.write("Cargo.toml", manifest);
    let package = "[package]\nname = \"larch-core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    sandbox.write("crates/larch-core/Cargo.toml", package);
    sandbox.write("crates/larch-core/src/lib.rs", "");
    // The lint wants its own records in every repository.
    let records = Path::new(env!("CARGO_MANIFEST_DIR")).join("../larch-lint/migration-ledger");
    let copy = sandbox.root.join("crates/larch-lint/migration-ledger");
    fs::create_dir_all(&copy).expect("folder");
    for record in fs::read_dir(records).expect("records") {
        let record = record.expect("record");
        fs::copy(record.path(), copy.join(record.file_name())).expect("copy");
    }
    let path = std::env::var("PATH").expect("PATH");
    for arguments in [&["init", "--quiet"][..], &["add", "."]] {
        let mut git = Command::new("git");
        let done = git.args(arguments).current_dir(&sandbox.root).status();
        assert!(done.expect("git").success());
    }
    let real = format!("PATH='{path}' exec git \"$@\"");
    let git = sandbox.stand_in("bin/git", &real);
    let real = format!("exec '{}' \"$@\"", env!("CARGO"));
    let cargo = sandbox.stand_in("bin/cargo", &real);
    let folder = text(git.parent().expect("folder"));
    let output = sandbox
        .larch(&["lint", "rule", "layering"])
        .env("PATH", format!("{folder}:{path}"))
        .env("CARGO", &cargo)
        .output()
        .expect("larch");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    let seen = fs::read_to_string(sandbox.seen()).expect("programs");
    let lines: Vec<_> = seen.lines().filter_map(|line| line.split_once(':')).collect();
    let started = |start: &str| lines.iter().any(|(program, _)| program.starts_with(start));
    assert!(started("-C ") && started("metadata "), "{seen}");
    assert!(lines.iter().all(|(_, names)| *names == " PLAIN"), "{seen}");
}

/// `scripts/larch.sh` of the repository in the sandbox, as the plugin's.
fn bootstrap(sandbox: &Sandbox) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/larch.sh");
    let script = sandbox.root.join("plugin/scripts/larch.sh");
    let folder = script.parent().expect("folder");
    fs::create_dir_all(folder).expect("folder");
    larch_test_support::install_script(&script, &fs::read_to_string(source).expect("script"));
    script
}

/// Every name of the list: the bootstrap has a copy of it.
#[test]
fn the_bootstrap_gives_every_credential_to_larch_alone() {
    let sandbox = Sandbox::new();
    let script = bootstrap(&sandbox);
    let version = env!("CARGO_PKG_VERSION");
    let plugin = format!("{{\n  \"name\": \"larch\",\n  \"version\": \"{version}\"\n}}\n");
    sandbox.write("plugin/.claude-plugin/plugin.json", &plugin);
    let list = include_str!("../../larch-core/data/credential-names.mk");
    let names: Vec<_> = list
        .lines()
        .filter_map(|line| line.strip_prefix("override CREDENTIAL_NAMES += "))
        .map(|name| name.replace('%', "odd"))
        .collect();
    assert!(names.len() > 20, "{names:?}");
    // Two that Bash has no variable for. Larch reads none such.
    let odd = ["1ST_TOKEN", "APP-X_TOKEN"];
    // The names alone. The test looks for those that it gives.
    let note = |who: &str| {
        let file = sandbox.root.join(who);
        let names = "awk 'BEGIN { for (name in ENVIRON) print name }'";
        format!("{names} > '{}'", file.display())
    };
    let system = match std::env::consts::OS {
        "macos" => "apple-darwin",
        _ => "unknown-linux-gnu",
    };
    let target = format!("{}-{system}", std::env::consts::ARCH);
    let checked =
        format!("{{\"schema_version\":1,\"version\":\"{version}\",\"target\":\"{target}\"}}");
    let larch = sandbox.root.join("larch");
    write_program(
        &larch,
        &format!(
            "#!/bin/sh\ncase \"$1\" in\n--version) {}; echo 'larch {version}' ;;\nbootstrap) {}; echo '{checked}' ;;\n*) {}; echo \"$1,$2\" ;;\nesac\n",
            note("version"),
            note("self-check"),
            note("larch-itself"),
        ),
    );
    let path = std::env::var("PATH").expect("PATH");
    fs::create_dir(sandbox.root.join("bin")).expect("folder");
    let real = format!("PATH='{path}' exec uname \"$@\"");
    let uname = format!("#!/bin/sh\n{}\n{real}\n", note("uname"));
    write_program(&sandbox.root.join("bin/uname"), &uname);

    let mut command = Command::new(&script);
    for name in names.iter().map(String::as_str).chain(odd) {
        command.env(name, "made-up");
    }
    let output = command
        .args(["status", "two words"])
        .env("PLAIN", "made-up")
        .env("LARCH_BINARY", &larch)
        .env("CLAUDE_PLUGIN_ROOT", sandbox.root.join("plugin"))
        .env("PATH", format!("{}/bin:{path}", text(&sandbox.root)))
        .current_dir(&sandbox.root)
        .output()
        .expect("the bootstrap");
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}");
    let saw = |who: &str| -> Vec<String> {
        let seen = fs::read_to_string(sandbox.root.join(who)).expect(who);
        let given = |name: &&str| {
            *name == "PLAIN" || odd.contains(name) || names.iter().any(|one| one == name)
        };
        let mut seen: Vec<_> = seen.lines().filter(given).map(str::to_owned).collect();
        seen.sort();
        seen
    };
    for who in ["uname", "version", "self-check"] {
        assert_eq!(saw(who), ["PLAIN"], "{who}");
    }
    let mut all = names.clone();
    all.push("PLAIN".to_owned());
    all.sort();
    assert_eq!(saw("larch-itself"), all);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "status,two words\n");
}

#[test]
fn the_bootstrap_lets_gh_sign_in() {
    let sandbox = Sandbox::new();
    let script = bootstrap(&sandbox);
    let gh = sandbox.stand_in("bin/gh", "echo v1.2.3");
    let path = std::env::var("PATH").expect("PATH");
    let folder = text(gh.parent().expect("folder"));
    let mut command = Command::new(&script);
    for name in CALLER {
        command.env(name, "made-up");
    }
    let output = command
        .arg("--latest-stable-version")
        .env("PATH", format!("{folder}:{path}"))
        .output()
        .expect("the bootstrap");
    let version = String::from_utf8_lossy(&output.stdout).into_owned();
    assert_eq!(version, "LARCH_STABLE_VERSION=1.2.3\n");
    let started = ["api --help", "api repos/zhupanator/larch/releases/latest"];
    sandbox.assert_seen(&started, "GH_TOKEN PLAIN", &output);
}

#[test]
fn a_script_asked_for_its_help_gets_no_credential() {
    let sandbox = Sandbox::new();
    sandbox.stand_in("scripts/demo.sh", "echo 'usage: demo.sh --mode'");
    let plan = "## Test plan\n\n```bash\nscripts/demo.sh --mode\n```\n";
    let plan = sandbox.write("plan.txt", plan);
    let output = sandbox
        .larch(&["plan", "validate", "--plan-file", text(&plan)])
        .args(["--repo-root", text(&sandbox.root)])
        .env("CLAUDE_PLUGIN_ROOT", &sandbox.root)
        .output()
        .expect("larch");
    sandbox.assert_seen(&["--help "], NOTHING, &output);
}

#[test]
fn a_programs_replacement_gets_no_credential() {
    let sandbox = Sandbox::new();
    let plan = sandbox.write("plan.txt", "a plan\n");
    sandbox.write("validate-plan-commands.log", "prior\n");
    let dispatch = sandbox.stand_in("dispatch.sh", "");
    let validate = sandbox.stand_in("validate.sh", "echo VALIDATE_STATUS=ok");
    let output = sandbox
        .larch(&["plan", "auto-fix-commands", "--plan-file", text(&plan)])
        .args(["--design-tmpdir", text(&sandbox.root)])
        .args(["--codex-binary-found", "true"])
        .args(["--cursor-binary-found", "false", "--max-attempts", "1"])
        .args(["--timeout", "5", "--site", "site"])
        .env("LARCH_AUTOFIX_DISPATCH_SH", &dispatch)
        .env("LARCH_AUTOFIX_VALIDATE_PLAN_SH", &validate)
        .output()
        .expect("larch");
    let validated = format!("--plan-file {}", text(&plan));
    sandbox.assert_seen(&["--vendor codex", &validated], NOTHING, &output);
}

#[test]
fn cargo_keeps_the_tokens_of_its_registries() {
    let sandbox = Sandbox::new();
    let manifest = "[package]\nname = \"one\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    sandbox.write("Cargo.toml", manifest);
    let lock = "version = 4\n\n[[package]]\nname = \"one\"\nversion = \"0.1.0\"\n";
    sandbox.write("Cargo.lock", lock);
    sandbox.write("src/lib.rs", "");
    let git = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&sandbox.root)
        .status();
    assert!(git.expect("git").success());
    let real = format!("[ \"$1\" != metadata ] || exec '{}' \"$@\"", env!("CARGO"));
    let cargo = sandbox.stand_in("bin/cargo", &real);
    let path = std::env::var("PATH").expect("PATH");
    let folder = text(cargo.parent().expect("folder"));
    let output = sandbox
        .larch(&["checks", "rust-clippy", "--repo-root", text(&sandbox.root)])
        .arg("Cargo.toml")
        .env("PATH", format!("{folder}:{path}"))
        .env("CARGO", &cargo)
        .output()
        .expect("larch");
    let clippy = fs::read_to_string(sandbox.seen()).unwrap_or_default();
    let clippy = clippy.lines().last().and_then(|line| line.split_once(':'));
    let (clippy, _) = clippy.expect("Cargo was started");
    assert!(clippy.starts_with("clippy "), "{clippy}");
    sandbox.assert_seen(&["metadata --format-version", clippy], CARGO, &output);
}

/// Every place that lets a program keep some of the caller's credentials: its file,
/// as what the program keeps them, and how the code names the program there or in
/// the line before. Every other start keeps none.
const KEEPING: [(&str, &str, &str); 22] = [
    ("bgjob_commands.rs", "NestedLarch", "(executable)"),
    ("bgjob_commands.rs", "NestedLarch", "(executable)"),
    ("bgjob_commands.rs", "NestedLarch", "(executable)"),
    ("bgjob_commands.rs", "NestedLarch", "(&launch.program)"),
    ("checks_rust_clippy_commands.rs", "Needs::Cargo", "Command::new(program)"),
    ("checks_rust_clippy_commands.rs", "Needs::Cargo", "MetadataCommand::new()"),
    ("ci_selection.rs", "Needs::Cargo", "MetadataCommand::new()"),
    ("design_step0_commands.rs", "NestedLarch", "entrypoint(plugin_root)"),
    ("design_step0_commands.rs", "NestedLarch", "entrypoint(plugin_root)"),
    ("design_step1_commands.rs", "NestedLarch", "(compose, "),
    ("design_step1_commands.rs", "NestedLarch", "vec![entry.display()"),
    ("design_step1_commands.rs", "NestedLarch", "(&helper)"),
    ("design_step2b_commands.rs", "NestedLarch", "entrypoint(plugin_root)"),
    ("design_step2b_commands.rs", "NestedLarch", "entrypoint(plugin_root)"),
    ("design_step3_commands.rs", "NestedLarch", "entrypoint(plugin_root)"),
    ("hook_commands.rs", "NestedLarch", "(&entrypoint)"),
    ("hook_commands.rs", "NestedLarch", "(&entrypoint)"),
    ("implement_epic_commands/installation.rs", "NestedLarch", "join(\"scripts/larch.sh\")"),
    ("implement_epic_commands/installation.rs", "NestedLarch", "join(\"scripts/larch.sh\")"),
    ("implement_epic_commands/installation.rs", "NestedLarch", "join(\"bin/larch\")"),
    ("plan_quality_revise_commands.rs", "NestedLarch", "join(\"scripts/larch.sh\")"),
    ("release_steps.rs", "NestedLarch", "join(\"scripts/larch.sh\")"),
];

/// The policy at each place, for the starts that have no test of their own.
#[test]
fn only_the_known_places_let_a_program_keep_credentials() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut folders = vec![root.clone()];
    let mut found = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).expect("folder") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let file = text(path.strip_prefix(&root).expect("a file of larch")).to_owned();
            if file == "child_credentials.rs" || path.extension().is_none_or(|end| end != "rs") {
                continue;
            }
            let code = fs::read_to_string(&path).expect("code");
            let mut before = "";
            for (number, line) in code.lines().enumerate() {
                for needs in ["NestedLarch", "Needs::Cargo"] {
                    for (at, _) in line.match_indices(needs) {
                        let place = format!("{before}\n{}", &line[..at]);
                        found.push((file.clone(), number + 1, needs, place));
                    }
                }
                before = line;
            }
        }
    }
    found.sort();
    assert_eq!(found.len(), KEEPING.len(), "{found:#?}");
    for ((file, line, needs, place), known) in found.iter().zip(KEEPING) {
        assert_eq!((file.as_str(), *needs), (known.0, known.1), "line {line}");
        assert!(place.contains(known.2), "{file}:{line}: {place}");
    }
}

/// Bash 3.2 writes the text of a here-string to a file, and goes on without the text
/// where it can't.
#[test]
fn the_bootstrap_needs_no_file_to_withhold_credentials() {
    let script = include_str!("../../../scripts/larch.sh");
    let body = script.split_once("\nwithhold_credentials() {\n").expect("function").1;
    let body = body.split_once("\n}\n").expect("its end").0;
    assert!(!body.contains("<<"));
}

/// No name of a variable that Bash can't take may hide a credential.
#[test]
fn the_bootstrap_refuses_a_credential_with_a_line_break_in_its_name() {
    let sandbox = Sandbox::new();
    let output = Command::new(bootstrap(&sandbox))
        .arg("status")
        .env("ODD\nNAME_TOKEN", "made-up")
        .output()
        .expect("the bootstrap");
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("has a line break in its name"));
    assert!(!said.contains("NAME_TOKEN") && !said.contains("made-up"));
}
