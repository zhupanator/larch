//! The commands that run in the test's process, through
//! [`crate::process_scope::tests::output`].
//!
//! `clean_install` starts the real program for each of these commands, with its
//! exit status and output streams. A case that needs a process of its own, for a relative
//! path, its home or the `PATH` of its children, stays in `tests/`.

#[path = "../../tests/support/recorded.rs"]
#[allow(dead_code, reason = "the integration tests use the rest")]
mod recorded_support;

mod redact_recorded;
mod rendering_recorded;
mod token;
mod voting;
