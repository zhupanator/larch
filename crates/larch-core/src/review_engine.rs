//! The review engine (#10465): what a review by discussion needs, whatever is
//! reviewed.
//!
//! It gets its subject and its evidence from its caller, and reads no session,
//! state table or forge by itself. This module holds the records its parts
//! share, one type and one reader each (#9548):
//!
//! * [`call`]: the identity of one reviewer call.
//! * [`checks`]: which run of a check counts, and which demanded one is missing
//!   (#10467), no record of its own.
//! * [`claims`]: a round's claims, their groups and the judge's decisions.
//! * [`evidence`]: what one reviewer found, and the names of its files,
//!   comments and findings (#9550).
//! * [`panel`]: who the reviewers are, what each may do and runs on (#9549).
//! * [`position`]: one negotiator's positions in one exchange.
//! * [`settled`]: what the negotiators settled, item by item.
//! * [`left`]: what is left after the last round.
//! * [`landing`]: why a head may land.
//! * [`record`]: the form all of them are written in, and its reader.
//! * [`subject`]: what was reviewed, and the names the records use.

pub mod call;
pub mod checks;
#[cfg(test)]
mod checks_tests;
pub mod claims;
pub mod evidence;
#[cfg(test)]
mod evidence_tests;
pub mod landing;
pub mod left;
pub mod panel;
#[cfg(test)]
mod panel_tests;
pub mod position;
pub mod record;
pub mod settled;
pub mod subject;

#[cfg(test)]
mod tests;
