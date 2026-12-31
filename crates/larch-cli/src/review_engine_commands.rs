//! The commands of the review engine (#10465). They make no use of an epic.

pub mod checks;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod child_rounds;
#[cfg(test)]
mod child_rounds_tests;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod confirming;
#[cfg(test)]
mod confirming_tests;
pub mod covering;
#[cfg(test)]
mod covering_tests;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the session's part of #9563 is its first caller")
)]
pub mod discovering;
#[cfg(test)]
mod discovering_tests;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod discussing;
#[cfg(test)]
mod discussing_tests;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod driving;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the session's part of #9563 is its first caller")
)]
pub mod grand;
#[cfg(test)]
mod grand_tests;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod keeping;
#[cfg(test)]
mod keeping_tests;
#[cfg(test)]
mod launching_tests;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod local_findings;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the session's part of #9563 is its first caller")
)]
pub mod records;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod repair_check;
#[cfg(test)]
mod repair_check_tests;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod searching;
#[cfg(test)]
mod searching_tests;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "protocol 3's one command, #9738, is its first caller"
    )
)]
pub mod sorting;
#[cfg(test)]
mod sorting_tests;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the session's part of #9563 is its first caller")
)]
pub mod verifying;
#[cfg(test)]
mod verifying_tests;
