//! What keeps the developer's logins from the checks, and local or secret text
//! from what is published.

use std::fs;
use std::path::{Path, PathBuf};

use crate::host::{Host, Step};

const SANDBOX: &str = "/usr/bin/sandbox-exec";
const LINES: usize = 60;

/// Parts the failure that names a request from what else failed in it. No other
/// run has confirmed that, so it stays on the Mac.
pub const ALSO: &str = "\n== failed as well:\n";

/// Variables that hold a login or lead to one.
const LOGINS: [&str; 9] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GH_CONFIG_DIR",
    "GITLAB_TOKEN",
    "SSH_AUTH_SOCK",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "XDG_CONFIG_HOME",
];

/// Where macOS keeps the sockets of its ssh agent, whatever `SSH_AUTH_SOCK` says.
const AGENTS: &str = r#" (regex #"^/private/(tmp|var/run)/com\.apple\.launchd\.")"#;

/// The path with its links followed, as the sandbox sees what is opened.
fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The path in a rule of the sandbox, as given and with its links followed.
fn rule(kind: &str, path: &Path) -> String {
    let mut paths = vec![path.to_owned(), canonical(path)];
    paths.dedup();
    let words = paths.iter().map(|path| {
        let path = path.display().to_string();
        let path = path.replace('\\', "\\\\").replace('"', "\\\"");
        format!(" ({kind} \"{path}\")")
    });
    words.collect()
}

/// The files, sockets and services that hold the logins with which a receipt is
/// pushed. It guards against accidents, not against malice: `ps` runs outside,
/// since macOS starts no setuid program in a sandbox, and it can show the
/// environment of the developer's processes.
///
/// `com.apple.SecurityServer` stays open: TLS clients get the root certificates
/// through it. A keychain is read from its file, so closing that is enough.
fn profile(variable: &dyn Fn(&str) -> Option<PathBuf>) -> Result<String, String> {
    let named = |name: &str| variable(name).and_then(|path| std::path::absolute(path).ok());
    let home = named("HOME").ok_or("HOME is not set, so no check can be kept from the logins")?;
    let mut places = vec![
        ("subpath", home.join(".config/gh")),
        ("subpath", home.join(".ssh")),
        ("subpath", home.join("Library/Keychains")),
        ("literal", home.join(".config/git/credentials")),
        ("literal", home.join(".git-credentials")),
        ("literal", home.join(".netrc")),
    ];
    places.extend(named("GH_CONFIG_DIR").map(|path| ("subpath", path)));
    if let Some(settings) = named("XDG_CONFIG_HOME") {
        places.push(("subpath", settings.join("gh")));
        places.push(("literal", settings.join("git/credentials")));
        // Git ends when it can't read its settings, so the directory where it
        // looks without the variable stays open but for the logins.
        if !canonical(&home.join(".config")).starts_with(canonical(&settings)) {
            places.push(("subpath", settings));
        }
    }
    let places: String = places.iter().map(|(kind, path)| rule(kind, path)).collect();
    let agent = named("SSH_AUTH_SOCK").map_or_else(String::new, |path| rule("literal", &path));
    Ok(format!(
        "(version 1)(allow default)(allow process-exec (with no-sandbox) (literal \"/bin/ps\"))\
         (deny file-read*{places})(deny network-outbound{AGENTS}{agent})\
         (deny mach-lookup (global-name \"com.apple.securityd.xpc\"))"
    ))
}

/// The step without the developer's logins. Only macOS has the sandbox, and
/// there no check runs without it.
pub fn closed(step: &Step) -> Result<Step, String> {
    if !cfg!(target_os = "macos") {
        return Ok(step.clone());
    }
    if !Path::new(SANDBOX).exists() {
        return Err(format!(
            "there is no {SANDBOX}, so no check can be kept from the logins"
        ));
    }
    let profile = profile(&|name| std::env::var_os(name).map(PathBuf::from))?;
    Ok(closed_by(step, &profile))
}

fn closed_by(step: &Step, profile: &str) -> Step {
    let mut argv = vec!["/usr/bin/env".to_owned()];
    for name in LOGINS {
        argv.extend(["-u".to_owned(), name.to_owned()]);
    }
    argv.extend([SANDBOX.to_owned(), "-p".to_owned(), profile.to_owned()]);
    argv.extend(step.argv.iter().cloned());
    Step {
        argv,
        ..step.clone()
    }
}

/// The end of a failure as it may be published: without local paths, and
/// without the log when `gitleaks` finds a secret in it or can't look.
pub fn reason(host: &dyn Host, scratch: &Path, status: &str) -> String {
    let status = status.split(ALSO).next().unwrap_or(status);
    let status = status.trim_start_matches("FAIL ").trim_end();
    let (first, log) = status.split_once('\n').unwrap_or((status, ""));
    let first = first.split(", see ").next().unwrap_or(first);
    let lines: Vec<&str> = log.lines().collect();
    let left_out = lines.len().saturating_sub(LINES);
    let log = without_paths(&lines[left_out..].join("\n"));
    let first = without_paths(first);
    let clean = !log.is_empty() && has_no_secret(host, scratch, &log);
    if clean {
        format!("{first}\n[{left_out} earlier lines are only on the Mac]\n{log}")
    } else {
        format!("{first}\nThe log stays on the Mac: run `make validate` to see it.")
    }
}

fn has_no_secret(host: &dyn Host, scratch: &Path, text: &str) -> bool {
    let directory = scratch.join(format!("publish-{}", std::process::id()));
    let looked = fs::create_dir_all(&directory)
        .and_then(|()| fs::write(directory.join("text"), text))
        .is_ok()
        && host
            .capture(&Step::new(
                "gitleaks",
                &directory,
                &[
                    "gitleaks",
                    "detect",
                    "--no-git",
                    "--redact",
                    "--no-banner",
                    "--source",
                    ".",
                ],
            ))
            .is_ok_and(|(code, _)| code == Some(0));
    let _ = fs::remove_dir_all(&directory);
    looked
}

/// Replace each absolute path below a home or a temporary directory.
fn without_paths(text: &str) -> String {
    let mut clean = String::new();
    let mut rest = text;
    while let Some(at) = ["/Users/", "/private/", "/var/folders/", "/tmp/", "/home/"]
        .iter()
        .filter_map(|start| rest.find(start))
        .min()
    {
        clean.push_str(&rest[..at]);
        clean.push_str("<path>");
        let path = &rest[at..];
        let end = path.find(|one: char| one.is_whitespace() || "\"'`:,;()<>|".contains(one));
        rest = end.map_or("", |end| &path[end..]);
    }
    clean + rest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeHost;

    #[test]
    fn a_published_reason_has_no_local_path() {
        let host = FakeHost::default();
        let home = tempfile::tempdir().expect("home");
        let status =
            "FAIL tests failed, see /Users/a/log\npanicked at /Users/a/x.rs:3\nin /tmp/b\n";
        assert_eq!(
            reason(&host, home.path(), status),
            "tests failed\n[0 earlier lines are only on the Mac]\npanicked at <path>:3\nin <path>"
        );
    }

    #[test]
    fn a_reason_names_only_the_failure_that_was_confirmed() {
        let host = FakeHost::default();
        let home = tempfile::tempdir().expect("home");
        let status = format!("FAIL clippy failed, see /a\none{ALSO}build failed, see /b\ntwo\n");
        assert_eq!(
            reason(&host, home.path(), &status),
            "clippy failed\n[0 earlier lines are only on the Mac]\none"
        );
    }

    #[test]
    fn a_log_that_gitleaks_refuses_stays_on_the_machine() {
        let host = FakeHost::default();
        host.answers(|_| Some((Some(1), "leaks found".to_owned())));
        let home = tempfile::tempdir().expect("home");
        let told = reason(&host, home.path(), "FAIL tests failed\nsomething secret\n");
        assert!(told.starts_with("tests failed\n"), "{told}");
        assert!(!told.contains("secret"), "{told}");
    }

    fn settings(all: &[(&'static str, PathBuf)]) -> impl Fn(&str) -> Option<PathBuf> {
        let all = all.to_vec();
        move |name| {
            let found = all.iter().find(|(one, _)| *one == name)?;
            Some(found.1.clone())
        }
    }

    #[test]
    fn the_sandbox_closes_the_places_of_the_logins() {
        let text = profile(&settings(&[
            ("HOME", "/Users/a".into()),
            ("GH_CONFIG_DIR", "/x/hub".into()),
            ("XDG_CONFIG_HOME", "/x/settings".into()),
            ("SSH_AUTH_SOCK", "/x/agent".into()),
        ]))
        .expect("a profile");
        for (kind, place) in [
            ("subpath", "/Users/a/.config/gh"),
            ("subpath", "/Users/a/.ssh"),
            ("subpath", "/Users/a/Library/Keychains"),
            ("literal", "/Users/a/.config/git/credentials"),
            ("literal", "/Users/a/.git-credentials"),
            ("literal", "/Users/a/.netrc"),
            ("subpath", "/x/hub"),
            ("subpath", "/x/settings"),
            ("literal", "/x/agent"),
        ] {
            assert!(text.contains(&format!("({kind} \"{place}\")")), "{text}");
        }
        assert!(text.contains(&format!("(deny network-outbound{AGENTS}")));
    }

    #[test]
    fn the_directory_of_every_programs_settings_stays_open() {
        let text = profile(&settings(&[
            ("HOME", "/Users/a".into()),
            ("XDG_CONFIG_HOME", "/Users/a/.config".into()),
        ]))
        .expect("a profile");
        assert!(!text.contains("(subpath \"/Users/a/.config\")"), "{text}");
        assert!(text.contains("(subpath \"/Users/a/.config/gh\")"), "{text}");
    }

    #[test]
    fn no_check_runs_without_a_home() {
        let why = profile(&settings(&[])).expect_err("no home");
        assert!(why.contains("HOME is not set"), "{why}");
    }

    /// Made-up files and sockets, of which one place is a link. It needs real
    /// programs: only the sandbox itself shows that they are closed.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_check_reads_no_login_and_reaches_no_agent() {
        use crate::fake::starts;
        use crate::host::{CALL, Machine};
        use std::os::unix::fs::symlink;
        use std::os::unix::net::UnixListener;

        let _alone = starts();
        // A full validation runs the tests in the sandbox already, and macOS puts
        // no other inside it. `make validate-quick` and `cargo test` show this.
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let argv = [SANDBOX, "-p", "(version 1)(allow default)", "/usr/bin/true"];
        let free = host.capture(&Step::new("probe", Path::new("/"), &argv));
        if free.expect("an end").0 != Some(0) {
            println!("skipped: this runs in a sandbox already");
            return;
        }
        // The name of a socket has 104 characters at most.
        let home = tempfile::tempdir_in("/tmp").expect("home");
        let at = |name: &str| home.path().join(name);
        for place in [".config/gh", "kept"] {
            fs::create_dir_all(at(place)).expect("directory");
        }
        for file in [".config/gh/hosts.yml", "kept/key", "open"] {
            fs::write(at(file), "made up").expect("file");
        }
        symlink(at("kept"), at(".ssh")).expect("link");
        let _sockets = ["agent", "other"].map(|name| UnixListener::bind(at(name)).expect(name));
        let text = profile(&settings(&[
            ("HOME", home.path().to_owned()),
            ("SSH_AUTH_SOCK", at("agent")),
        ]))
        .expect("a profile");
        let passes = |argv: &[&str]| {
            let step = closed_by(&Step::new("probe", home.path(), argv), &text);
            host.capture(&step).expect("an end").0 == Some(0)
        };
        for (file, open) in [
            ("open", true),
            (".config/gh/hosts.yml", false),
            (".ssh/key", false),
            ("kept/key", false),
        ] {
            assert_eq!(passes(&["cat", file]), open, "{file}");
        }
        for (socket, open) in [("other", true), ("agent", false)] {
            assert_eq!(passes(&["nc", "-U", "-w", "1", socket]), open, "{socket}");
        }
    }
}
