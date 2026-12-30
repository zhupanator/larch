//! The review engine (#10465): what a review by discussion needs, whatever is
//! reviewed.
//!
//! It gets its subject and its evidence from its caller, and reads no session,
//! state table or forge by itself. This module holds the records its parts
//! share, one type and one reader each (#9548):
//!
//! * [`call`]: the identity of one reviewer call.
//! * [`claims`]: a round's claims, their groups and the judge's decisions.
//! * [`position`]: one negotiator's positions in one exchange.
//! * [`settled`]: what the negotiators settled, item by item.
//! * [`left`]: what is left after the last round.
//! * [`landing`]: why a head may land.
//! * [`record`]: the form all of them are written in, and its reader.
//! * [`subject`]: what was reviewed, and the names the records use.

pub mod call;
pub mod claims;
pub mod landing;
pub mod left;
pub mod position;
pub mod record;
pub mod settled;
pub mod subject;

#[cfg(test)]
mod tests;
