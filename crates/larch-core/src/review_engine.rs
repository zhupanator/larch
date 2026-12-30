//! The review engine (#10465): what a review by discussion needs, whatever is
//! reviewed.
//!
//! It gets its subject and its evidence from its caller, and reads no session,
//! state table or forge by itself.
//!
//! * [`checks`]: which run of a check counts, and which demanded one is missing.

pub mod checks;
#[cfg(test)]
mod checks_tests;
