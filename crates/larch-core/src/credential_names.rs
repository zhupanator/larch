//! Which environment variables hold a credential, or name the file of one.
//!
//! `data/credential-names.txt` is larch's one list of them, with a `%` before an
//! ending as Make writes it. The Makefile reads the same file. This module needs
//! the standard library alone: `larch-validate`, which `rustc` builds without
//! Cargo, includes it by its path.

const NAMES: &str = include_str!("../data/credential-names.txt");

/// Whether a variable of this name holds a credential, whatever its value.
#[must_use]
pub fn is_credential(name: &str) -> bool {
    NAMES.lines().any(|known| {
        known
            .strip_prefix('%')
            .map_or(name == known, |ending| name.ends_with(ending))
    })
}

#[cfg(test)]
mod tests {
    use super::is_credential;

    #[test]
    fn a_credential_is_known_by_its_name() {
        for name in [
            "LARCH_GH_TOKEN",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "NOBODY_HAS_THOUGHT_OF_THIS_TOKEN",
            "OPENAI_API_KEY",
            "CURSOR_API_KEY_FILE",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_ACCESS_KEY_ID",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "AUTHORIZATION",
        ] {
            assert!(is_credential(name), "{name}");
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
