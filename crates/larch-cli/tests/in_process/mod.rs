//! The commands that run in the test's process, through
//! [`crate::process_scope::tests::output`].
//!
//! `clean_install` starts the real program for each of these commands, with its
//! exit status and output streams. A case whose relative path or home only a
//! process of its own resolves stays in `tests/`.

#[path = "../support/recorded.rs"]
#[allow(dead_code, reason = "the integration tests use the rest")]
mod recorded_support;

mod redact_recorded;
mod rendering_recorded;
mod token;
mod voting;
