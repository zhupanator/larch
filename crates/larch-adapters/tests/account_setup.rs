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

struct World {
    root: TempDir,
    home: PathBuf,
    runtime: LarchRuntime,
}

impl World {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("root");
        let home = fs::canonicalize(root.path()).expect("home");
        for (name, text) in [("claude", CLAUDE), ("invented", INVENTED)] {
            let file = home.join("bin").join(name);
            fs::create_dir_all(home.join("bin")).expect("bin");
            fs::write(&file, text).expect("script");
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).expect("mode");
        }
        Self {
            root,
            home,
            runtime: LarchRuntime::new().expect("runtime"),
        }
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
        let host = account_vendors()
            .into_iter()
            .find(|vendor| vendor.key() == "claude")
            .expect("host");
        let vendors: [&'static dyn AccountVendor; 2] = [host, &Invented];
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

    /// Go on from `report` as the operator who gives `answers` by question
    /// id, and signs in as each of `users` in turn.
    fn go_on(
        &self,
        interface: Interface,
        mut report: SetupReport,
        answers: &[(&str, &[&str])],
        users: &[&str],
    ) -> SetupReport {
        let mut users = users.iter();
        for _ in 0..30 {
            let (id, revision) = (
                report.operation.clone().unwrap_or_default(),
                report.revision.clone().unwrap_or_default(),
            );
            report = match &report.next {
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
