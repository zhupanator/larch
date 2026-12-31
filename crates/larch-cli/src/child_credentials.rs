//! What a program gets of the caller's credentials when larch starts it without
//! the typed runner, which passes on none.
//!
//! A shell can hold a credential that larch has never heard of, and a child
//! inherits all of them unless it is started through [`without_credentials`].

use std::process::Command; // lint-subprocess-via-runner: ok it changes a command and starts none

use larch_core::credential_names::is_credential;

use crate::{process_scope::env, runtime_entrypoint::VERIFIED_LARCH_CONTEXT};

/// The credentials that a program can't work without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    Nothing,
    /// Another larch, which signs in to run-log storage and to the vendors with
    /// the documented variables of [`VERIFIED_LARCH_CONTEXT`].
    NestedLarch,
    /// Cargo, which reads crates from a consumer's private registries.
    Cargo,
}

impl Needs {
    fn keeps(self, name: &str) -> bool {
        match self {
            Self::Nothing => false,
            Self::NestedLarch => VERIFIED_LARCH_CONTEXT.iter().any(|key| key.name() == name),
            Self::Cargo => {
                name == "CARGO_REGISTRY_TOKEN"
                    || name.starts_with("CARGO_REGISTRIES_") && name.ends_with("_TOKEN")
            }
        }
    }
}

/// The names of the caller's variables, without what any of them holds.
pub fn caller_names() -> impl Iterator<Item = String> {
    env::vars_os().filter_map(|(name, _)| name.into_string().ok())
}

/// The names of the caller's credentials that such a program doesn't get.
pub fn withheld(needs: Needs) -> impl Iterator<Item = String> {
    caller_names().filter(move |name| is_credential(name) && !needs.keeps(name))
}

/// Keep the caller's credentials from a program, but for what it needs. What the
/// caller sets on the command afterwards stands.
pub fn without_credentials(mut command: Command, needs: Needs) -> Command {
    for name in withheld(needs) {
        command.env_remove(name);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::Needs;

    #[test]
    fn each_kind_of_program_keeps_only_what_it_needs() {
        for (needs, kept, not) in [
            (
                Needs::Nothing,
                &[][..],
                &["OPENAI_API_KEY", "CARGO_REGISTRY_TOKEN"][..],
            ),
            (
                Needs::NestedLarch,
                &[
                    "OPENAI_API_KEY",
                    "AWS_SESSION_TOKEN",
                    "GOOGLE_APPLICATION_CREDENTIALS",
                ],
                &[
                    "LARCH_GH_TOKEN",
                    "GH_TOKEN",
                    "GITHUB_TOKEN",
                    "CARGO_REGISTRY_TOKEN",
                    "LARCH_SLACK_WEBHOOK_URL",
                ],
            ),
            (
                Needs::Cargo,
                &["CARGO_REGISTRY_TOKEN", "CARGO_REGISTRIES_OWN_TOKEN"],
                &[
                    "OPENAI_API_KEY",
                    "LARCH_GH_TOKEN",
                    "CARGO_REGISTRIES_OWN_PASSWORD",
                ],
            ),
        ] {
            assert!(kept.iter().all(|name| needs.keeps(name)), "{needs:?}");
            assert!(!not.iter().any(|name| needs.keeps(name)), "{needs:?}");
        }
    }
}
