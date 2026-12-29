//! Which environment variables hold a credential, or name the file of one.
//!
//! `data/credential-names.mk` is larch's one list of them, which the Makefile
//! includes. This module needs the standard library alone: `larch-validate`, which
//! `rustc` builds without Cargo, includes it by its path.

const NAMES: &str = include_str!("../data/credential-names.mk");
const ENTRY: &str = "override CREDENTIAL_NAMES += ";

/// Whether a variable of this name holds a credential, whatever its value.
#[must_use]
pub fn is_credential(name: &str) -> bool {
    let mut names = NAMES.lines().filter_map(|line| line.strip_prefix(ENTRY));
    names.any(|known| {
        known
            .strip_prefix('%')
            .map_or(name == known, |ending| name.ends_with(ending))
    })
}

#[cfg(test)]
mod tests {
    use super::{ENTRY, NAMES, is_credential};

    #[test]
    fn a_credential_is_known_by_its_name() {
        for name in [
            "LARCH_GH_TOKEN",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GITLAB_ACCESS_TOKEN",
            "CLOUDSDK_AUTH_REFRESH_TOKEN",
            "CLOUDSDK_CONFIG",
            "ANTHROPIC_API_KEY",
            "AWS_SHARED_CREDENTIALS_FILE",
            "NOBODY_HAS_THOUGHT_OF_THIS_TOKEN",
            "OPENAI_API_KEY",
            "CURSOR_API_KEY_FILE",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_ACCESS_KEY_ID",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "AUTHORIZATION",
            "AWS_CONFIG_FILE",
            "SIGNING_PRIVATE_KEY",
            "TOKEN",
            "LARCH_SLACK_WEBHOOK_URL",
        ] {
            assert!(is_credential(name), "{name}");
        }
    }

    /// Make reads more spellings than this module does.
    #[test]
    fn every_line_of_the_list_is_read_by_both() {
        let lines = NAMES.lines().filter(|line| !line.starts_with('#'));
        for line in lines.skip_while(|line| *line == "override CREDENTIAL_NAMES :=") {
            let name = line.strip_prefix(ENTRY).expect(line);
            let ending = name.strip_prefix('%').unwrap_or(name);
            let plain = |one: char| one.is_ascii_uppercase() || one == '_';
            assert!(!ending.is_empty() && ending.chars().all(plain), "{line}");
        }
    }

    #[test]
    fn an_ordinary_setting_is_none() {
        for name in [
            "PATH",
            "HOME",
            "CARGO_HOME",
            "SSH_AUTH_SOCK",
            "AWS_PROFILE",
            "LARCH_TOKEN_SESSION_ID",
            "LARCH_TOKEN_LEDGER",
            "TOKEN_BUDGET",
        ] {
            assert!(!is_credential(name), "{name}");
        }
    }
}
