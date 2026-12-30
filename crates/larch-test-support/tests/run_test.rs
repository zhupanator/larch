//! `run-test.sh` and the compiled `run-test` isolate a test in the same way, and
//! start none that they can't isolate. `test_isolation.rs` of larch-adapters tests
//! what the isolation is good for, and the clean-up, which only the script has.
#![cfg(unix)]

use larch_test_support::write_program;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    os::unix::{
        ffi::OsStringExt as _,
        fs::{MetadataExt as _, PermissionsExt as _, symlink},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const ISOLATION: &str = "crates/larch-test-support/isolation";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Runner {
    Script,
    Compiled,
}
const RUNNERS: [Runner; 2] = [Runner::Script, Runner::Compiled];

/// A checkout with the runners alone, and a folder for temporary files beside it.
struct Checkout(tempfile::TempDir);

/// What a runner did: its test's exit code, what that wrote, and its pid.
struct Ran {
    code: Option<i32>,
    output: Vec<u8>,
    errors: String,
    pid: u32,
}

impl Checkout {
    fn new() -> Self {
        let checkout = Self(tempfile::tempdir().expect("a folder")); // lint-tempfile-dir: ok a disposable folder
        for folder in [
            &checkout.isolation(),
            &checkout.temporary(),
            &checkout.root().join("target"),
        ] {
            fs::create_dir_all(folder).expect("a folder");
        }
        for file in ["run-test.sh", "environment.txt"] {
            let from = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("isolation")
                .join(file);
            fs::copy(from, checkout.isolation().join(file)).expect("a copy");
        }
        checkout
    }

    /// As a program sees it: macOS has its temporary folders behind a symlink.
    fn root(&self) -> PathBuf {
        self.0.path().canonicalize().expect("the checkout")
    }

    fn isolation(&self) -> PathBuf {
        self.root().join(ISOLATION)
    }

    fn list(&self) -> PathBuf {
        self.isolation().join("environment.txt")
    }

    fn homes(&self) -> PathBuf {
        self.root().join("target/test-home")
    }

    fn temporary(&self) -> PathBuf {
        self.root().join("temporary")
    }

    fn runs(&self) -> PathBuf {
        let user = fs::metadata(self.0.path()).expect("the checkout").uid();
        self.temporary().join(format!("larch-test-runs-{user}"))
    }

    fn command(&self, runner: Runner) -> Command {
        let mut command = match runner {
            Runner::Script => Command::new(self.isolation().join("run-test.sh")), // lint-subprocess-via-runner: ok the program under test
            Runner::Compiled => {
                let mut command = Command::new(env!("CARGO_BIN_EXE_run-test")); // lint-subprocess-via-runner: ok the program under test
                command.arg(self.isolation());
                command
            }
        };
        command
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.root().join("developer"))
            .env("TMPDIR", self.temporary());
        command
    }

    /// The folders that a runner made, with their modes. `<process>` stands for the
    /// name of this one. The script marks in `<parent>` that this run has cleaned.
    fn made(&self, pid: u32) -> BTreeMap<String, u32> {
        let own = format!("{pid}-");
        let parent = std::process::id().to_string();
        let mut made = BTreeMap::new();
        for folder in [self.homes(), self.runs()] {
            let bits = |path: &Path| fs::symlink_metadata(path).expect("a folder").mode();
            let name = folder
                .file_name()
                .expect("a name")
                .to_string_lossy()
                .into_owned();
            made.insert(name.clone(), bits(&folder));
            for entry in fs::read_dir(&folder).expect("a folder") {
                let entry = entry.expect("an entry");
                let file = entry.file_name().to_string_lossy().into_owned();
                let shown = if file.starts_with(&own) {
                    "<process>"
                } else if file == parent {
                    "<parent>"
                } else {
                    &file
                };
                made.insert(format!("{name}/{shown}"), bits(&entry.path()));
                assert_eq!(
                    fs::read_dir(entry.path()).expect("a folder").count(),
                    0,
                    "{file}"
                );
            }
        }
        made
    }
}

fn run(command: &mut Command) -> Ran {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("a runner");
    let pid = child.id();
    let output = child.wait_with_output().expect("an end");
    Ran {
        code: output.status.code(),
        output: output.stdout,
        errors: String::from_utf8_lossy(&output.stderr).into_owned(),
        pid,
    }
}

/// What `env -0` wrote, with `<process>` and `<pid>` for what names this one.
fn environment(ran: &Ran) -> BTreeMap<String, OsString> {
    assert_eq!(ran.code, Some(0), "{}", ran.errors);
    let mut environment = BTreeMap::new();
    for line in ran
        .output
        .split(|byte| *byte == 0)
        .filter(|line| !line.is_empty())
    {
        let at = line
            .iter()
            .position(|byte| *byte == b'=')
            .expect("a setting");
        let name = String::from_utf8(line[..at].to_vec()).expect("a name");
        let value = match std::str::from_utf8(&line[at + 1..]) {
            Ok(value) if name == "HOME" => {
                let (homes, process) = value.rsplit_once('/').expect("a home");
                let number = process
                    .strip_prefix(&format!("{}-", ran.pid))
                    .expect("its pid");
                // The clean-up takes a folder with another name for no home.
                assert!(!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
                format!("{homes}/<process>").into()
            }
            Ok(value) if ["USER", "LOGNAME"].contains(&name.as_str()) => {
                value.replace(&ran.pid.to_string(), "<pid>").into()
            }
            _ => OsString::from_vec(line[at + 1..].to_vec()),
        };
        assert!(environment.insert(name, value).is_none(), "a name twice");
    }
    environment
}

/// Nobody expects these. The first ones hold a credential, or lead to one.
const PLANTED: [&str; 31] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "LARCH_GH_TOKEN",
    "CARGO_REGISTRY_TOKEN",
    "CARGO_REGISTRIES_OWN_TOKEN",
    "RUST_TOKEN",
    "NEXTEST_TOKEN",
    "__TOKEN",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "CURSOR_API_KEY",
    "AWS_SECRET_ACCESS_KEY",
    "SSH_AUTH_SOCK",
    "GIT_ASKPASS",
    "GIT_CONFIG_GLOBAL",
    "NETRC",
    "XDG_CONFIG_HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "GH_CONFIG_DIR",
    "LARCH_ACCOUNT",
    "LARCH_LIVE_SMOKE",
    "LARCH_NOBODY_EXPECTS",
    "PLANTED_NOBODY_EXPECTS",
    "XCARGO",
    "LANGUAGE",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
    "NEXTEST_DOUBLE_SPAWN",
    "__LLVM_PROFILE_RT_INIT_ONCE",
    // No shell can use these two, the second of which looks like one that is kept.
    "BASH_FUNC_planted%%",
    "LC_PLANTED-NAME",
];

#[test]
fn both_runners_give_a_test_the_same_and_nothing_that_was_planted() {
    let mut given = Vec::new();
    for runner in RUNNERS {
        let checkout = Checkout::new();
        let mut command = checkout.command(runner);
        command.args(["/usr/bin/env", "-0"]);
        for name in PLANTED {
            command.env(name, "planted");
        }
        // What the list keeps, with values that a shell could take for its own.
        let kept: [(&str, OsString); 8] = [
            (
                "CARGO_PKG_DESCRIPTION",
                "a & b * $HOME @pid@ `x` \\1".into(),
            ),
            ("CARGO_LINES", "one\ntwo=2\n".into()),
            ("NEXTEST_TEST_NAME", "a::b".into()),
            ("LLVM_PROFILE_FILE", "/x/%4m.profraw".into()),
            ("RUST_BYTES", OsString::from_vec(b"\xff\xfe".to_vec())),
            ("LC_ALL", "C".into()),
            ("LARCH_FILE_COUNTS", "/x/counts".into()),
            ("CI", OsString::new()),
        ];
        for (name, value) in &kept {
            command.env(name, value);
        }
        // Set by the list, so the caller's values don't count.
        for name in [
            "USER",
            "LOGNAME",
            "GIT_TEMPLATE_DIR",
            "SSL_CERT_FILE",
            "LARCH_TEST_ISOLATED",
        ] {
            command.env(name, "planted");
        }
        let ran = run(&mut command);
        let environment = environment(&ran);
        let root = checkout.root();
        let below = |path: &str| root.join(path).into_os_string();
        let mut expected: BTreeMap<String, OsString> = [
            ("LARCH_TEST_ISOLATED", "1".into()),
            ("LARCH_TEST_RUN_FOLDER", checkout.runs().into_os_string()),
            ("HOME", below("target/test-home/<process>")),
            (
                "PATH",
                format!("{}/bin:/usr/bin:/bin", checkout.isolation().display()).into(),
            ),
            ("USER", "larch-test-<pid>".into()),
            ("LOGNAME", "larch-test-<pid>".into()),
            ("GIT_TEMPLATE_DIR", OsString::new()),
            ("GIT_CONFIG_COUNT", "1".into()),
            ("GIT_CONFIG_KEY_0", "maintenance.auto".into()),
            ("GIT_CONFIG_VALUE_0", "false".into()),
            ("LARCH_EXTERNAL_STARTUP_LOCK_DELAY", "0".into()),
            (
                "SSL_CERT_FILE",
                below(&format!("{ISOLATION}/no-authority.pem")),
            ),
            ("CARGO_HOME", below("developer/.cargo")),
            ("RUSTUP_HOME", below("developer/.rustup")),
            ("TMPDIR", checkout.temporary().into_os_string()),
        ]
        .map(|(name, value): (&str, OsString)| (name.to_owned(), value))
        .into();
        expected.extend(kept.map(|(name, value)| (name.to_owned(), value)));
        assert_eq!(environment, expected, "{runner:?}");

        // The same again, where the folders are there.
        let mut made = checkout.made(ran.pid);
        let marked = made.remove("test-home/<parent>").is_some();
        assert_eq!(marked, runner == Runner::Script);
        assert!(!checkout.root().join("developer").exists(), "{runner:?}");
        let again = run(&mut command);
        assert_eq!(
            names_of(&again),
            expected.keys().cloned().collect::<Vec<_>>()
        );
        let runs = checkout.runs();
        let runs = runs.file_name().expect("a name").to_string_lossy();
        assert_eq!(
            made.iter()
                .map(|(name, mode)| (name.as_str(), mode & 0o7777))
                .collect::<Vec<_>>(),
            [
                (&*runs, 0o700),
                ("test-home", 0o755),
                ("test-home/<process>", 0o500)
            ],
            "{runner:?}"
        );
        given.push(made);
    }
    assert_eq!(given[0], given[1]);
}

fn names_of(ran: &Ran) -> Vec<String> {
    environment(ran).into_keys().collect()
}

/// Something that is wrong with a checkout.
type Fault = (&'static str, fn(&Checkout));

const FAULTS: [Fault; 19] = [
    ("no list", |at| {
        fs::remove_file(at.list()).expect("the list");
    }),
    ("a list that can't be read", |at| mode(&at.list(), 0o000)),
    ("an empty list", |at| {
        fs::write(at.list(), "").expect("the list");
    }),
    ("a list cut before what is kept", |at| cut(at, "\nkeep ")),
    ("a list cut before what is dropped", |at| cut(at, "\ndrop ")),
    ("a list cut before the settings", |at| cut(at, "\nset ")),
    ("a list without a home", |at| without(at, "set HOME ")),
    ("a list without a path", |at| without(at, "set PATH ")),
    ("a list without a user", |at| without(at, "set USER ")),
    ("a list that makes no home", |at| without(at, "new ")),
    ("a list that drops nothing", |at| without(at, "drop ")),
    ("an unknown line", |at| replaced(at, "keep TZ", "allow TZ")),
    ("an unknown mark", |at| replaced(at, "@pid@", "@pdi@")),
    ("a mark without its end", |at| {
        replaced(at, "@cargo@", "@cargo");
    }),
    ("a pattern with another sign", |at| {
        replaced(at, "keep TZ", "keep TZ?");
    }),
    ("a symlink for the homes", |at| {
        symlink(at.temporary(), at.homes()).expect("a symlink");
    }),
    ("no homes can be made", |at| {
        mode(&at.root().join("target"), 0o500);
    }),
    ("a symlink for the folders", |at| {
        let elsewhere = at.root().join("elsewhere");
        fs::create_dir(&elsewhere).expect("a folder");
        symlink(elsewhere, at.runs()).expect("a symlink");
    }),
    ("no folders can be made", |at| mode(&at.temporary(), 0o500)),
];

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("a mode");
}

fn changed(at: &Checkout, change: impl Fn(&str) -> String) {
    let list = fs::read_to_string(at.list()).expect("the list");
    let new = change(&list);
    assert_ne!(new, list);
    fs::write(at.list(), new).expect("the list");
}

fn cut(at: &Checkout, before: &str) {
    changed(at, |list| {
        list.split(before).next().expect("a start").to_owned()
    });
}

fn without(at: &Checkout, start: &str) {
    changed(at, |list| {
        let lines = list.lines().filter(|line| !line.starts_with(start));
        lines.collect::<Vec<_>>().join("\n")
    });
}

fn replaced(at: &Checkout, from: &str, to: &str) {
    changed(at, |list| list.replace(from, to));
}

#[test]
fn no_runner_starts_a_test_that_it_cant_isolate() {
    for (fault, make) in FAULTS {
        for runner in RUNNERS {
            let checkout = Checkout::new();
            make(&checkout);
            let started = checkout.root().join("started");
            let mut command = checkout.command(runner);
            let ran = run(command.arg("/usr/bin/touch").arg(&started));
            for folder in [checkout.root().join("target"), checkout.temporary()] {
                mode(&folder, 0o700);
            }
            assert!(!started.exists(), "{fault}: {runner:?} started the test");
            assert_ne!(ran.code, Some(0), "{fault}: {runner:?}");
            assert!(!ran.errors.is_empty(), "{fault}: {runner:?} says nothing");
        }
    }
}

/// The script gives a live test and `cargo run` the developer's own environment. The
/// compiled one is for the shards, where there is no developer.
#[test]
fn the_compiled_runner_isolates_whatever_it_starts() {
    let checkout = Checkout::new();
    // Beside a folder `build` stand the programs that `cargo run` starts.
    let program = checkout.root().join("debug/planted");
    fs::create_dir_all(program.with_file_name("build")).expect("a folder");
    write_program(&program, "#!/bin/sh\nexec /usr/bin/env -0\n");
    let isolated = |runner| {
        let mut command = checkout.command(runner);
        command.arg(&program).arg("--ignored");
        command
            .env("LARCH_LIVE_SMOKE", "1")
            .env("GH_TOKEN", "planted");
        run(&mut command)
    };
    let names = |ran: &Ran| {
        let output = String::from_utf8_lossy(&ran.output).into_owned();
        output
            .split('\0')
            .filter_map(|line| Some(line.split('=').next()?.to_owned()))
            .collect::<Vec<_>>()
    };
    let given = names(&isolated(Runner::Compiled));
    assert!(
        given.contains(&"LARCH_TEST_ISOLATED".to_owned()),
        "{given:?}"
    );
    assert!(
        !given
            .iter()
            .any(|name| name.starts_with("LARCH_LIVE") || name == "GH_TOKEN")
    );
    // So the case above is one that the script passes on.
    assert!(names(&isolated(Runner::Script)).contains(&"GH_TOKEN".to_owned()));
}

#[test]
fn the_compiled_runner_counts_no_starts_and_says_so() {
    let checkout = Checkout::new();
    let mut command = checkout.command(Runner::Compiled);
    let ran = run(command.arg("/usr/bin/env").env("LARCH_COUNT_STARTS", "/x"));
    assert_ne!(ran.code, Some(0));
    assert!(
        ran.output.is_empty() && ran.errors.contains("only run-test.sh"),
        "{}",
        ran.errors
    );
}

/// The runner becomes the test, so nextest sees how that ended.
#[test]
fn the_compiled_runner_passes_on_the_arguments_and_the_end_of_the_test() {
    let checkout = Checkout::new();
    let ends = |script: &str| {
        let mut command = checkout.command(Runner::Compiled);
        run(command.args(["/bin/sh", "-c", script, "sh", "a b", "", "--exact"]))
    };
    let ran = ends("printf '%s|' \"$@\"; exit 7");
    assert_eq!(
        (ran.code, &ran.output[..]),
        (Some(7), &b"a b||--exact|"[..])
    );
    let ran = ends("kill -9 $$");
    assert_eq!(ran.code, None, "ended by a signal");
}
