// Integration modules share support helpers; keep the duplicate-module
// allowance while the aggregate target discovers every Rust-only contract,
// including the recorded Step 0, finalize, and redaction black-box suites.
#![allow(clippy::duplicate_mod)]

#[path = "support/based_repository.rs"]
mod based_repository;
#[path = "support/implement_repository.rs"]
mod implement_repository;

automod::dir!("tests");
