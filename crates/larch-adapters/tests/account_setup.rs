//! The whole account procedure over scripted vendors, one of them invented.
#![cfg(unix)]

use larch_adapters::{
    account_leftovers::LoginRecord,
    account_login::{ActionUnderWay, LoginFailure, OperatorPort, Told},
    account_setup::{Begin, SetupEngine, SetupReport},
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    account_vendors,
    accounts::{
        AccountVendor,
        setup::{Answers, Interface, Next},
        signin::OperatorAction,
    },
};
use larch_test_support::Invented;
use std::{
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Command, // lint-subprocess-via-runner: ok test-only launcher to run
    sync::Mutex,
};
use tempfile::TempDir;

/// Signs in whoever `next` names, and counts the logins.
const CLAUDE: &str = r#"#!/bin/sh
home="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
case "$*" in
  "auth status --json")
    if [ -s "$home/who" ]; then
      printf '{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"%s","orgId":"o"}' "$(cat "$home/who")"
    else
      echo '{"loggedIn":false}'
    fi ;;
  "auth login")
    echo claude >> "$HOME/logins"
    "$BROWSER" 'https://claude.com/cai/oauth/authorize?state=s&redirect_uri=http%3A%2F%2Flocalhost%3A4100%2Fcallback'
    sleep 0.3
    cp "$HOME/next" "$home/who" ;;
esac
"#;
const INVENTED: &str = r#"#!/bin/sh
case "$1" in
  whoami) [ ! -s "$INVENTED_HOME/who" ] || printf '%s' "$(cat "$INVENTED_HOME/who")" ;;
  enter)
    echo invented >> "$HOME/logins"
    echo press
    [ -s "$HOME/next" ] || exit 1
    cp "$HOME/next" "$INVENTED_HOME/who"
    printf login > "$INVENTED_HOME/login"
    echo welcome ;;
esac
"#;

struct NoBrowser;

impl OperatorPort for NoBrowser {
    fn act(&self, _: &OperatorAction, _: &LoginRecord) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        Ok(Box::new(Told))
    }
}

/// Cursor's command of a version that reads no login of its own directory.
const OLD_CURSOR: &str = r#"#!/bin/sh
echo '{"isAuthenticated":true,"userInfo":{"userId":7,"teamId":9}}'
"#;

/// Starts the same login once more while the first one waits for the operator.
struct Twice<'a> {
    world: &'a World,
    step: (String, String),
    second: Mutex<Option<String>>,
}

impl OperatorPort for Twice<'_> {
    fn act(&self, _: &OperatorAction, _: &LoginRecord) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        std::thread::scope(|scope| {
            let second = scope.spawn(|| self.world.login(&self.step, &NoBrowser));
            *self.second.lock().expect("second") = second.join().expect("joined").err();
        });
        Ok(Box::new(Told))
    }
}

struct World {
    root: TempDir,
    home: PathBuf,
    runtime: LarchRuntime,
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("root");
        let home = fs::canonicalize(root.path()).expect("home");
        let world = Self {
            root,
            home,
            runtime: LarchRuntime::new().expect("runtime"),
        };
        world.script("bin/claude", CLAUDE);
        world.script("bin/invented", INVENTED);
        world
    }

    fn script(&self, name: &str, text: &str) {
        self.write(name, text);
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(self.home.join(name), mode).expect("mode");
    }

    fn write(&self, name: &str, text: &str) {
        let file = self.home.join(name);
        fs::create_dir_all(file.parent().expect("parent")).expect("directory");
        fs::write(file, text).expect("file");
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.home.join(name)).unwrap_or_default()
    }

    fn with<T>(&self, interface: Interface, run: impl FnOnce(&SetupEngine<'_>) -> T) -> T {
        // Cursor takes part where the test gave it a command.
        let shipped = account_vendors().into_iter().filter(|vendor| {
            vendor.key() == "claude"
                || vendor.key() == "cursor" && self.home.join("bin/cursor-agent").exists()
        });
        let invented: &'static dyn AccountVendor = &Invented;
        let vendors: Vec<_> = shipped.chain([invented]).collect();
        let variable = |name: &str| match name {
            "PATH" => Some(OsString::from(format!(
                "{}:/usr/bin:/bin",
                self.home.join("bin").display()
            ))),
            "HOME" => Some(self.home.clone().into_os_string()),
            _ => None,
        };
        run(&SetupEngine {
            vendors: &vendors,
            user_home: &self.home,
            variable: &variable,
            interface,
            in_use: &|label| Ok((label == "busy").then(|| "an epic needs it".to_owned())),
        })
    }

    fn plan(&self, interface: Interface, begin: Begin) -> Result<SetupReport, String> {
        self.with(interface, |engine| self.runtime.block_on(engine.plan(begin)))
    }

    fn login(&self, step: &(String, String), operator: &dyn OperatorPort) -> Result<SetupReport, String> {
        let runtime = LarchRuntime::new().expect("runtime");
        self.with(Interface::Terminal, |engine| {
            let cancellation = Cancellation::new();
            runtime.block_on(engine.login(&step.0, &step.1, operator, &cancellation))
        })
    }

    /// Go on from `report` as the operator who gives `answers` by question
    /// id, and signs in as each of `users` in turn.
    fn go_on(
        &self,
        interface: Interface,
        report: SetupReport,
        answers: &[(&str, &[&str])],
        users: &[&str],
    ) -> SetupReport {
        self.until(interface, report, answers, users, &Next::Nothing)
    }

    /// [`Self::go_on`], up to where `end` is next.
    fn until(
        &self,
        interface: Interface,
        mut report: SetupReport,
        answers: &[(&str, &[&str])],
        users: &[&str],
        end: &Next,
    ) -> SetupReport {
        let mut users = users.iter();
        for _ in 0..30 {
            let (id, revision) = (
                report.operation.clone().unwrap_or_default(),
                report.revision.clone().unwrap_or_default(),
            );
            report = match &report.next {
                next if next == end => return report,
                Next::Nothing => return report,
                Next::Apply => self.plan(interface, Begin::Continue).expect("applied"),
                Next::Login { .. } => {
                    let Some(user) = users.next() else {
                        return report;
                    };
                    self.write("next", user);
                    self.with(interface, |engine| {
                        let cancellation = Cancellation::new();
                        let login = engine.login(&id, &revision, &NoBrowser, &cancellation);
                        self.runtime.block_on(login).expect("login")
                    })
                }
                Next::Ask { questions } => {
                    let given: Answers = questions
                        .iter()
                        .map(|question| {
                            let known = answers.iter().find(|(id, _)| *id == question.id);
                            let given = known.map_or(&["yes"] as &[&str], |(_, given)| given);
                            let given = given.iter().map(|answer| (*answer).to_owned());
                            (question.id.clone(), given.collect())
                        })
                        .collect();
                    self.with(interface, |engine| {
                        let confirm = engine.confirm(&id, &revision, &given);
                        self.runtime.block_on(confirm).expect("taken")
                    })
                }
            };
        }
        panic!("no end: {report:?}")
    }

    fn states(&self) -> Vec<(String, &'static str, &'static str)> {
        let report = self.with(Interface::Session, |engine| {
            self.runtime.block_on(engine.check()).expect("checked")
        });
        let states = report.accounts.into_iter();
        states
            .map(|state| (state.label, state.vendor, state.state))
            .collect()
    }
}

const BOTH: &[(&str, &[&str])] = &[
    ("claude", &["private", "corporate"]),
    ("invented", &["corporate"]),
    ("disclose", &["here"]),
    ("place", &["private"]),
];

/// The first setup: the ordinary Claude login is there, two are to be made.
fn set_up(interface: Interface) -> World {
    let world = World::new();
    world.write(".claude/who", "me");
    world.write(".claude/settings.json", r#"{"model":"opus"}"#);
    let unrelated = "# mine\n[storage]\nprovider = \"none\"\n";
    world.write(".config/larch/larch.toml", unrelated);
    let first = world.plan(interface, Begin::Continue).expect("planned");
    let done = world.go_on(interface, first, BOTH, &["work", "work"]);
    assert!(done.accounts.is_empty(), "{done:?}");
    let written = world.read(".config/larch/larch.toml");
    assert!(written.contains(unrelated), "{written}");
    world
}

#[test]
fn a_session_and_a_terminal_make_the_same_accounts() {
    let worlds = [Interface::Session, Interface::Terminal].map(set_up);
    for world in &worlds {
        assert_eq!(world.read("logins"), "claude\ninvented\n");
        let file = world.read(".config/larch/larch.toml");
        for home in ["~/.claude\"", "~/.claude-corporate\"", "~/.invented-corporate\""] {
            assert!(file.contains(home), "{file}");
        }
        assert_eq!(
            world.states(),
            [
                ("corporate".to_owned(), "claude", "healthy"),
                ("corporate".to_owned(), "invented", "healthy"),
                ("private".to_owned(), "claude", "healthy"),
            ]
        );
        let settings = world.read(".claude/settings.json");
        assert!(settings.contains("\"model\": \"opus\"") && settings.contains("larch@larch-local"));
        let corporate = world.read(".local/bin/claude-corporate");
        assert!(corporate.contains("/.claude-corporate'\n"), "{corporate}");
        assert!(!world.read(".local/bin/claude-private").contains("CLAUDE_CONFIG_DIR="));
        assert!(world.read(".local/bin/larch-accounts").contains("accounts wizard"));
        // No one's name is kept, and nothing is asked again.
        let state = world.read(".local/state/larch/account-setup.json");
        assert!(!state.contains("work"), "{state}");
        let again = world.plan(Interface::Session, Begin::Continue).expect("again");
        assert_eq!(again.next, Next::Nothing);
    }
    let files = worlds.each_ref().map(|world| world.read(".config/larch/larch.toml"));
    assert_eq!(files[0], files[1]);
}

#[test]
fn a_repair_takes_the_same_user_alone_and_a_replacement_another() {
    let world = set_up(Interface::Terminal);
    let who = ".invented-corporate/who";
    world.write(who, "");
    world.write(".invented-corporate/login", "");
    let offered = world.plan(Interface::Session, Begin::Continue).expect("offered");
    assert_eq!(offered.accounts.iter().filter(|state| state.repair).count(), 1);
    let answers: &[(&str, &[&str])] =
        &[("repair", &["corporate/invented"]), ("disclose", &["here"])];
    let refused = world.go_on(Interface::Session, offered, answers, &["other"]);
    assert!(matches!(refused.next, Next::Login { .. }));
    assert!(refused.notes[0].contains("another user"), "{refused:?}");
    // The operation goes on after a new command, with the right user.
    let resumed = world.plan(Interface::Session, Begin::Continue).expect("resumed");
    assert_eq!(resumed.operation, refused.operation);
    world.go_on(Interface::Session, resumed, answers, &["work"]);
    assert_eq!(world.read(who), "work");

    let replace = || Begin::Replace {
        label: "corporate".to_owned(),
        vendor: "invented".to_owned(),
    };
    let file = ".config/larch/larch.toml";
    let before = world.read(file);
    let started = world.plan(Interface::Terminal, replace()).expect("started");
    // The login fails, so the earlier one stays the account's.
    let failed = world.go_on(Interface::Terminal, started, &[], &[""]);
    assert!(matches!(failed.next, Next::Login { .. }), "{failed:?}");
    assert_eq!(world.read(file), before);
    let resumed = world.plan(Interface::Terminal, replace()).expect("resumed");
    world.go_on(Interface::Terminal, resumed, &[], &["new"]);
    assert!(world.read(file).contains("~/.invented-corporate-2\""));
    assert_eq!(world.read(who), "work", "the earlier directory stays");
    assert!(world.states().iter().all(|(_, _, state)| *state == "healthy"));
}

#[test]
fn a_change_of_the_file_makes_an_answer_stale_and_repeats_no_login() {
    let world = World::new();
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let answers: &[(&str, &[&str])] = &[("claude", &["private", "corporate"]), ("invented", &[])];
    let waiting = world.go_on(Interface::Terminal, first, answers, &["me"]);
    assert!(matches!(waiting.next, Next::Login { .. }));
    world.write(".config/larch/larch.toml", "[storage]\nprovider = \"none\"\n");
    let (id, revision) = (waiting.operation.expect("id"), waiting.revision.expect("revision"));
    let cancel: Answers = [("login".to_owned(), vec!["cancel".to_owned()])].into();
    world.with(Interface::Terminal, |engine| {
        let stale = world.runtime.block_on(engine.confirm(&id, &revision, &cancel));
        assert!(stale.expect_err("stale").contains("earlier state"));
    });
    let resumed = world.plan(Interface::Terminal, Begin::Continue).expect("resumed");
    world.go_on(Interface::Terminal, resumed, answers, &["work"]);
    assert_eq!(world.read("logins"), "claude\nclaude\n");
    assert!(world.read(".config/larch/larch.toml").contains("[storage]"));
}

#[test]
fn removal_leaves_what_larch_did_not_write() {
    let world = set_up(Interface::Terminal);
    let remove = |label: &str| Begin::Remove {
        label: label.to_owned(),
    };
    assert!(world.plan(Interface::Terminal, remove("busy")).is_err());
    let changed = ".local/bin/claude-private";
    world.write(changed, "mine");
    for (label, launcher) in [("private", changed), ("corporate", ".local/bin/claude-corporate")] {
        let started = world.plan(Interface::Terminal, remove(label)).expect("started");
        let done = world.go_on(Interface::Terminal, started, &[], &[]);
        assert_eq!(done.notes.len(), usize::from(label == "private"), "{done:?}");
        assert_eq!(world.home.join(launcher).exists(), label == "private");
    }
    assert_eq!(
        world.read(".config/larch/larch.toml"),
        "# mine\n[storage]\nprovider = \"none\"\n"
    );
    assert_eq!(world.read(".invented-corporate/who"), "work");
    assert!(world.root.path().join(Path::new(".claude/who")).exists());
}

fn step(report: &SetupReport) -> (String, String) {
    let step = report.operation.clone().zip(report.revision.clone());
    step.expect("an operation")
}

const ONE_INVENTED: &[(&str, &[&str])] = &[
    ("claude", &["private"]),
    ("invented", &["private"]),
    ("disclose", &["here"]),
    ("place", &["private"]),
];

/// Up to the first login of a machine with a Claude sign-in alone.
fn at_a_login(world: &World) -> SetupReport {
    world.write(".claude/who", "me");
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let waiting = world.go_on(Interface::Terminal, first, ONE_INVENTED, &[]);
    assert!(matches!(waiting.next, Next::Login { .. }), "{waiting:?}");
    waiting
}

#[test]
fn a_second_login_at_once_is_refused_and_the_first_one_counts() {
    let world = World::new();
    let waiting = at_a_login(&world);
    world.write("next", "me");
    let twice = Twice {
        world: &world,
        step: step(&waiting),
        second: Mutex::new(None),
    };
    let first = world.login(&twice.step, &twice).expect("signed in");
    let second = twice.second.into_inner().expect("second").expect("refused");
    assert!(second.contains("another sign-in is under way"), "{second}");
    assert!(matches!(first.next, Next::Ask { .. }), "{first:?}");
    assert_eq!(world.read("logins"), "invented\n");
    // The step the login was for is over, so it can't be run again.
    assert!(world.login(&twice.step, &NoBrowser).is_err());
}

#[test]
fn a_login_changed_after_its_confirmation_is_not_enrolled() {
    let world = World::new();
    let waiting = at_a_login(&world);
    let (interface, end) = (Interface::Terminal, Next::Apply);
    let ready = world.until(interface, waiting, ONE_INVENTED, &["me"], &end);
    world.write(".invented-private/who", "someone else");
    let refused = world.plan(interface, Begin::Continue).expect("rechecked");
    assert!(refused.notes[0].contains("changed after it was confirmed"), "{refused:?}");
    assert!(matches!(refused.next, Next::Login { .. }), "{refused:?}");
    assert_ne!(refused.revision, ready.revision);
    assert_eq!(world.read(".config/larch/larch.toml"), "");
    world.go_on(interface, refused, ONE_INVENTED, &["me"]);
    assert_eq!(world.states().len(), 2);
}

#[test]
fn a_cursor_that_keeps_no_login_apart_is_reported_and_not_signed_in() {
    let world = World::new();
    world.script("bin/cursor-agent", OLD_CURSOR);
    let entry = "[accounts.work]\nclaude = \"~/.claude\"\ncursor = { home = \"~/.cursor-work\" }\n";
    world.write(".config/larch/larch.toml", entry);
    world.write(".claude/who", "me");
    let states = world.states();
    assert!(states.contains(&("work".to_owned(), "cursor", "unsupported")), "{states:?}");
    let repair = Begin::Repair {
        label: "work".to_owned(),
        vendor: "cursor".to_owned(),
    };
    let waiting = world.plan(Interface::Terminal, repair).expect("planned");
    let waiting = world.go_on(Interface::Terminal, waiting, &[], &[]);
    let refused = world.login(&step(&waiting), &NoBrowser).expect("reported");
    assert!(refused.notes[0].contains("update Cursor"), "{refused:?}");
    assert!(matches!(refused.next, Next::Login { .. }));
}

#[test]
fn a_vendor_without_its_command_is_named_before_and_at_its_login() {
    let world = World::new();
    world.write(".claude/who", "me");
    fs::remove_file(world.home.join("bin/invented")).expect("removed");
    let first = world.plan(Interface::Terminal, Begin::Continue).expect("planned");
    let missing = "the Invented command isn't installed";
    assert!(first.notes[0].contains(missing), "{first:?}");
    let waiting = world.go_on(Interface::Terminal, first, ONE_INVENTED, &[]);
    let refused = world.login(&step(&waiting), &NoBrowser).expect("reported");
    assert!(refused.notes[0].contains(missing), "{refused:?}");
}

/// The JSON a session is given, by which the skill acts.
#[test]
fn a_session_is_given_the_invented_vendor_and_no_hidden_text() {
    let world = World::new();
    world.write(".claude/who", "me");
    let json = |report: &SetupReport| serde_json::to_value(report).expect("JSON");
    let first = world.plan(Interface::Session, Begin::Continue).expect("planned");
    let shown = json(&first);
    assert_eq!(shown["next"]["do"], "ask");
    let questions = shown["next"]["questions"].as_array().expect("questions");
    assert!(questions.iter().any(|question| question["id"] == "invented"
        && question["multiple"] == true
        && question["choices"][0]["answer"] == "private"));
    let waiting = world.go_on(Interface::Session, first, ONE_INVENTED, &[]);
    let shown = json(&waiting);
    assert_eq!(shown["next"]["do"], "login");
    let instruction = shown["next"]["instruction"].as_str().expect("instruction");
    assert!(instruction.contains("Sign in to Private Invented"), "{instruction}");
    world.write("next", "\u{1b}[31mme\u{202e}\u{7} `rm`");
    let asked = world.login(&step(&waiting), &NoBrowser).expect("signed in");
    let shown = json(&world.plan(Interface::Terminal, Begin::Continue).expect("asked"));
    let text = shown["next"]["questions"][0]["text"].as_str().expect("text");
    assert!(text.contains("[31mme `rm`"), "{text}");
    assert!(!text.contains(['\u{1b}', '\u{202e}', '\u{7}']), "{text}");
    assert!(matches!(asked.next, Next::Ask { .. }));
}

/// What a launcher gives its command, as the scripted `claude` prints it.
#[test]
fn the_launchers_start_the_account_and_the_installed_larch() {
    let world = set_up(Interface::Terminal);
    let plugins = world.home.join(".claude/plugins");
    let root = plugins.join("cache/larch-local/larch/9.9.9");
    let entry = |scope: &str, path: &Path| {
        format!(r#"{{"id":"larch@larch-local","scope":"{scope}","installPath":"{}"}}"#, path.display())
    };
    let list = |entries: &[String]| world.write("list.json", &format!("[{}]", entries.join(",")));
    list(&[entry("project", Path::new("/other")), entry("user", &root)]);
    let shown = "echo \"$* config=${CLAUDE_CONFIG_DIR-none} key=${ANTHROPIC_API_KEY-none} invented=${INVENTED_HOME-none} cache=$CLAUDE_CODE_PLUGIN_CACHE_DIR\"";
    world.script(
        "bin/claude",
        &format!("#!/bin/sh\n[ \"$*\" != 'plugin list --json' ] || exec cat \"$HOME/list.json\"\n{shown}\n"),
    );
    let larch = root.join("scripts/larch.sh");
    let larch = larch.strip_prefix(&world.home).expect("below").to_string_lossy();
    world.script(&larch, "#!/bin/sh\necho \"$* root=$CLAUDE_PLUGIN_ROOT data=$CLAUDE_PLUGIN_DATA inside=${CLAUDECODE-none}\"\n");
    let run = |name: &str| {
        let output = Command::new(world.home.join(".local/bin").join(name)) // lint-subprocess-via-runner: ok test-only launcher to run
            .args(["check", "a b"])
            .env_clear()
            .env("HOME", &world.home)
            .env("PATH", format!("{}:{}", world.home.join("bin").display(), std::env::var("PATH").expect("PATH")))
            .envs([("ANTHROPIC_API_KEY", "x"), ("INVENTED_HOME", "/x"), ("CLAUDE_CONFIG_DIR", "/x"), ("CLAUDECODE", "1")])
            .output()
            .expect("run");
        let text = [output.stdout, output.stderr].concat();
        (output.status.success(), String::from_utf8(text).expect("text"))
    };
    let (home, cache) = (world.home.display(), plugins.display());
    for (name, config) in [
        ("claude-private", "none".to_owned()),
        ("claude-corporate", format!("{home}/.claude-corporate")),
    ] {
        let expected = format!("check a b config={config} key=none invented=none cache={cache}\n");
        assert_eq!(run(name), (true, expected));
    }
    let expected = format!(
        "accounts wizard check a b root={} data={cache}/data/larch-larch-local inside=none\n",
        root.display()
    );
    assert_eq!(run("larch-accounts"), (true, expected));
    // A release that takes its place needs no new launcher; a root elsewhere,
    // two of them or none is refused.
    let elsewhere = entry("user", Path::new("/elsewhere"));
    for entries in [vec![elsewhere], vec![entry("user", &root), entry("user", &root)], Vec::new()] {
        list(&entries);
        let (success, text) = run("larch-accounts");
        assert!(!success && text.contains("larch is not installed for this user"), "{text}");
    }
}
