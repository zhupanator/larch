//! The commands that run in the test's process, through
//! [`crate::process_scope::tests::output`].
//!
//! `clean_install` starts the real program for each of these commands, with its
//! exit status and output streams. A case that needs a process of its own, for a relative
//! path, its home or the `PATH` of its children, stays in `tests/`.

#[path = "../support/recorded.rs"]
#[allow(dead_code, reason = "the integration tests use the rest")]
mod recorded_support;

mod design_dialectic_recorded;
mod design_gates_recorded;
mod design_oos_recorded;
mod design_router_recorded;
mod design_settle_recorded;
mod design_step0_recorded;
mod design_step1_recorded;
mod design_terminal_recorded;
mod difficulty_calibration_recorded;
mod fluff_analysis_recorded;
mod implement_finalize_recorded;
mod redact_recorded;
mod rendering_recorded;
mod token;
mod voter_calibration_recorded;
mod voting;
