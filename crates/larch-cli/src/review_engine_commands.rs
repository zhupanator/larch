//! The commands of the review engine (#10465). They make no use of an epic.

pub mod checks;
pub mod child_rounds;
#[cfg(test)]
mod child_rounds_tests;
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
pub mod discussing;
#[cfg(test)]
mod discussing_tests;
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
        reason = "the posting of a child's records, #9738, is the first caller of the rest"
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
        reason = "the epic's final review, #9563, is its first caller"
    )
)]
pub mod local_findings;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the session's part of #9563 is its first caller")
)]
pub mod records;
pub mod repair_check;
#[cfg(test)]
mod repair_check_tests;
pub mod searching;
#[cfg(test)]
mod searching_tests;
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
