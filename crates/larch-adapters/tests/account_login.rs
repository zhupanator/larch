//! Each vendor's login by a scripted command and a scripted browser.
#![cfg(unix)]

use larch_adapters::{
    account_login::{
        ActionUnderWay, LoginFailure, LoginRequest, OperatorPort, PrivateBrowser, Told, sign_in,
    },
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{
    account_vendors,
    accounts::{
        AccountVendor,
        signin::{OperatorAction, SignInFault},
    },
};
use larch_test_support::Invented;
use std::{
    ffi::OsString,
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tempfile::TempDir;

/// Reads the page it is given, as a browser does, follows it by leaving a
/// file where the vendor's script waits, then stays open.
const BROWSER: &str = r#"#!/bin/sh
for last in "$@"; do :; done
page="${last#file://}"
profile="${page%/*}/profile"
echo "$*" > "$ROOT/arguments"
echo "$profile" >> "$ROOT/profiles"
[ -z "$(ls -A "$profile")" ] || touch "$ROOT/reused"
touch "$profile/cookies"
cp "$page" "$ROOT/page"
sleep 0.3
touch "$ROOT/signed-in"
exec sleep 60
"#;

const WAIT: &str = "while [ ! -e \"$ROOT/signed-in\" ]; do sleep 0.05; done\n";

struct World {
    root: TempDir,
}

impl World {
    fn new(vendor: &dyn AccountVendor, script: &str) -> Self {
        let world = Self {
            root: tempfile::tempdir().expect("root"),
        };
        fs::create_dir(world.path("bin")).expect("bin");
        fs::create_dir(world.path("account")).expect("account");
        world.script(vendor.executables()[0], &format!("#!/bin/sh\nWAIT() {{ {WAIT} }}\n{script}"));
        world.script("browser", BROWSER);
        world
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn script(&self, name: &str, text: &str) {
        let file = self.path("bin").join(name);
        let root = self.root.path().display();
        fs::write(&file, text.replace("$ROOT", &root.to_string())).expect("script");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).expect("mode");
    }

    fn login(
        &self,
        vendor: &'static dyn AccountVendor,
        operator: &dyn OperatorPort,
        timeout: Duration,
    ) -> Result<(), LoginFailure> {
        let mut vendors = account_vendors();
        vendors.push(&Invented);
        let path = format!("{}:/usr/bin:/bin", self.path("bin").display());
        let variable = |name: &str| match name {
            "PATH" => Some(OsString::from(&path)),
            // Must not reach the command.
            "ANTHROPIC_API_KEY" | "OPENAI_API_KEY" | "CURSOR_API_KEY" => Some("key".into()),
            _ => None,
        };
        let request = LoginRequest {
            vendors: &vendors,
            vendor,
            home: &self.path("account"),
            user_home: self.root.path(),
            variable: &variable,
            timeout,
        };
        let runtime = LarchRuntime::new().expect("runtime");
        runtime.block_on(sign_in(request, operator, &Cancellation::new()))
    }

    fn browser(&self) -> PrivateBrowser {
        PrivateBrowser::scripted(self.path("bin/browser"))
    }

    fn no_browser_left(&self) {
        let profiles = fs::read_to_string(self.path("profiles")).expect("profiles");
        for profile in profiles.lines() {
            assert!(!Path::new(profile).exists(), "{profile}");
        }
        assert!(!self.path("reused").exists());
        let arguments = fs::read_to_string(self.path("arguments")).expect("arguments");
        assert!(!arguments.contains("https://"), "{arguments}");
        assert!(arguments.contains("--incognito"), "{arguments}");
    }
}

fn vendor(key: &str) -> &'static dyn AccountVendor {
    let vendors = account_vendors();
    vendors.into_iter().find(|vendor| vendor.key() == key).expect(key)
}

const LONG: Duration = Duration::from_secs(20);

const CLAUDE: &str = r#"[ -z "$ANTHROPIC_API_KEY" ] && [ "$CLAUDE_CONFIG_DIR" = "$ROOT/account" ] || exit 9
echo 'visit https://claude.ai/oauth/authorize?redirect_uri=https%3A%2F%2Fvendor.example%2Fcode'
"$BROWSER" 'https://claude.com/cai/oauth/authorize?state=s&redirect_uri=http%3A%2F%2Flocalhost%3A4100%2Fcallback'
WAIT
"#;
const CURSOR: &str = r#"[ -z "$CURSOR_API_KEY" ] && [ "$HOME" = "$ROOT/account" ] && [ "$NO_OPEN_BROWSER" = 1 ] && [ "$AGENT_CLI_CREDENTIAL_STORE" = file ] || exit 9
echo 'Open this link: https://cursor.com/loginDeepControl?uuid=u&redirectTarget=cli'
WAIT
"#;
const CODEX: &str = r#"[ -z "$OPENAI_API_KEY" ] && [ "$CODEX_HOME" = "$ROOT/account" ] || exit 9
while read -r line; do case "$line" in *login/start*) break;; esac; done
echo '{"id":1,"result":{"type":"chatgpt","loginId":"one","authUrl":"https://auth.openai.com/oauth/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback"}}'
WAIT
echo '{"method":"account/login/completed","params":{"loginId":"LOGIN","success":true}}'
exec sleep 60
"#;

#[test]
fn each_vendor_signs_in_through_a_browser_of_its_own() {
    for (key, script, page) in [
        ("claude", CLAUDE, "localhost%3A4100"),
        ("cursor", CURSOR, "uuid=u&amp;redirectTarget=cli"),
        ("codex", &CODEX.replace("LOGIN", "one"), "localhost%3A1455"),
    ] {
        let vendor = vendor(key);
        let world = World::new(vendor, script);
        world.login(vendor, &world.browser(), LONG).expect(key);
        let shown = fs::read_to_string(world.path("page")).expect("page");
        assert!(shown.contains(page), "{key}: {shown}");
        world.no_browser_left();
    }
}

#[test]
fn a_login_that_does_not_complete_leaves_nothing_running() {
    let codex = vendor("codex");
    let world = World::new(codex, &CODEX.replace("LOGIN", "stale"));
    assert!(matches!(
        world.login(codex, &world.browser(), LONG),
        Err(LoginFailure::Vendor(SignInFault::Mismatched))
    ));
    world.no_browser_left();

    let cursor = vendor("cursor");
    let world = World::new(cursor, &format!("{CURSOR}exec sleep 60\n"));
    assert!(matches!(
        world.login(cursor, &world.browser(), Duration::from_secs(2)),
        Err(LoginFailure::TimedOut)
    ));
    world.no_browser_left();

    // An earlier login lets the command end well without a new one.
    let world = World::new(cursor, "echo 'Already signed in'");
    assert!(matches!(
        world.login(cursor, &world.browser(), LONG),
        Err(LoginFailure::Vendor(SignInFault::Incomplete))
    ));
    assert!(!world.path("arguments").exists(), "no browser was opened");
}

#[test]
fn a_link_of_someone_else_is_never_opened() {
    let cursor = vendor("cursor");
    let world = World::new(cursor, "echo 'https://cursor.example/loginDeepControl?redirectTarget=cli'; WAIT");
    let refused = world.login(cursor, &world.browser(), LONG).expect_err("refused");
    assert!(matches!(refused, LoginFailure::Vendor(SignInFault::Link)));
    assert!(!refused.to_string().contains("://"));
    assert!(!world.path("arguments").exists());
}

#[test]
fn a_vendor_without_a_browser_signs_in_by_the_same_procedure() {
    struct Reader(Mutex<Vec<&'static str>>);
    impl OperatorPort for Reader {
        fn act(&self, action: &OperatorAction) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
            let OperatorAction::Instruction(told) = action else {
                return Err(LoginFailure::NoBrowser);
            };
            self.0.lock().expect("told").push(told);
            Ok(Box::new(Told))
        }
    }
    let world = World::new(&Invented, "echo press; sleep 0.1; echo welcome; exec sleep 60");
    let reader = Reader(Mutex::default());
    world.login(&Invented, &reader, LONG).expect("signed in");
    assert_eq!(*reader.0.lock().expect("told"), ["Press the invented key."]);
}
