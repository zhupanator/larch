//! What keeps the developer's logins from the checks, and local or secret text
//! from what is published.

use std::fs;
use std::path::Path;

use crate::host::{Host, Step};

const SANDBOX: &str = "/usr/bin/sandbox-exec";
/// The system's root certificates as a file. TLS clients otherwise ask the
/// keychain service for them, which the sandbox closes.
const CERTIFICATES: &str = "SSL_CERT_FILE=/etc/ssl/cert.pem";
const LINES: usize = 60;

/// Variables that hold a login or lead to one.
const LOGINS: [&str; 7] = [
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITLAB_TOKEN",
    "SSH_AUTH_SOCK",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
];

/// The files and services that hold the logins with which a receipt is pushed.
/// `ps` runs outside, since macOS starts no setuid program in a sandbox.
fn profile(home: &str) -> String {
    let home = home.replace('\\', "\\\\").replace('"', "\\\"");
    let mut places = String::new();
    for (kind, path) in [
        ("subpath", ".config/gh"),
        ("subpath", ".ssh"),
        ("subpath", "Library/Keychains"),
        ("literal", ".git-credentials"),
        ("literal", ".netrc"),
    ] {
        places = places + " (" + kind + " \"" + &home + "/" + path + "\")";
    }
    format!(
        "(version 1)(allow default)(allow process-exec (with no-sandbox) (literal \"/bin/ps\"))\
         (deny file-read*{places})(deny mach-lookup (global-name \"com.apple.SecurityServer\") \
         (global-name \"com.apple.securityd.xpc\"))"
    )
}

/// The step without the developer's logins. Only macOS has the sandbox.
pub fn closed(step: &Step) -> Step {
    let home = std::env::var("HOME").unwrap_or_default();
    if home.is_empty() || !Path::new(SANDBOX).exists() {
        return step.clone();
    }
    let mut argv = vec!["/usr/bin/env".to_owned()];
    for name in LOGINS {
        argv.extend(["-u".to_owned(), name.to_owned()]);
    }
    argv.push(CERTIFICATES.to_owned());
    argv.extend([SANDBOX.to_owned(), "-p".to_owned(), profile(&home)]);
    argv.extend(step.argv.iter().cloned());
    Step {
        argv,
        ..step.clone()
    }
}

/// The end of a failure as it may be published: without local paths, and
/// without the log when `gitleaks` finds a secret in it or can't look.
pub fn reason(host: &dyn Host, scratch: &Path, status: &str) -> String {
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
    fn a_log_that_gitleaks_refuses_stays_on_the_machine() {
        let host = FakeHost::default();
        host.answers(|_| Some((Some(1), "leaks found".to_owned())));
        let home = tempfile::tempdir().expect("home");
        let told = reason(&host, home.path(), "FAIL tests failed\nsomething secret\n");
        assert!(told.starts_with("tests failed\n"), "{told}");
        assert!(!told.contains("secret"), "{told}");
    }

    #[test]
    fn the_sandbox_closes_the_places_of_the_logins() {
        let text = profile("/Users/a");
        for place in [
            "/Users/a/.config/gh",
            "/Users/a/.ssh",
            "/Users/a/Library/Keychains",
        ] {
            assert!(text.contains(&format!("(subpath \"{place}\")")), "{text}");
        }
    }
}
