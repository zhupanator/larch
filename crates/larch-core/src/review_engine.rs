//! The review engine (#10465): what a review by discussion needs, whatever is
//! reviewed.
//!
//! It gets its subject and its evidence from its caller, and reads no session,
//! state table or forge by itself. This module holds the records its parts
//! share, one type and one reader each (#9548):
//!
//! * [`asking`]: what a negotiator is asked, and how its answer is read (#9554).
//! * [`call`]: the identity of one reviewer call.
//! * [`checks`]: which run of a check counts, and which demanded one is missing
//!   (#10467), no record of its own.
//! * [`checked`]: a checker's verdict on each repair, and the claims it raises
//!   (#9830).
//! * [`claims`]: a round's claims, their groups and the judge's decisions.
//! * [`conversation`]: one reviewer's conversation in one review, its sessions,
//!   calls and usage (#9830).
//! * [`costs`]: what each launch of a reviewer cost (#9551).
//! * [`decision`]: the lines by which a judge decides claims (#9990).
//! * [`discussion`]: who takes positions on a round's claims, and what they
//!   settle (#9554).
//! * [`evidence`]: what one reviewer found, and the names of its files and
//!   findings (#9550).
//! * [`examined`]: what a finder of an epic says of each thing that it was
//!   assigned (#9564).
//! * [`figures`]: what the repairs of a review cost (#9830).
//! * [`gate`]: whether a child's review ended in agreement, and what came after
//!   it (#9557).
//! * [`material`]: what a checker of repairs gets (#9830).
//! * [`panel`]: who the reviewers are, what each may do and runs on (#9549).
//! * [`position`]: one negotiator's positions in one exchange.
//! * [`localizing`]: what each project of an epic is told of a defect (#9565).
//! * [`remainder`]: what a child's review left, as the file on its PR (#9556).
//! * [`rounds`]: which operation a child's review needs next (#9556).
//! * [`settled`]: what the negotiators settled, item by item.
//! * [`grouping`]: which findings one child of an epic repairs (#9566).
//! * [`ledger`]: every line of an epic's sources, what it demands, and what
//!   shows that it is met (#9710).
//! * [`left`]: what is left after the last round.
//! * [`landing`]: why a head may land.
//! * [`posted`]: the reviewers' records in comments, and their way back (#9550).
//! * [`record`]: the form all of them are written in, and its reader.
//! * [`repairs`]: what a push has to repair, and its author's answers (#9830).
//! * [`searching`]: what each finder is asked, and its answer (#9553).
//! * [`sorting`]: the judge's work on new claims (#9553).
//! * [`subject`]: what was reviewed, and the names the records use.

pub mod asking;
pub mod call;
pub mod checked;
#[cfg(test)]
mod checked_tests;
pub mod checks;
#[cfg(test)]
mod checks_tests;
pub mod claims;
pub mod confirmed;
#[cfg(test)]
mod confirmed_tests;
pub mod conversation;
#[cfg(test)]
mod conversation_tests;
pub mod costs;
#[cfg(test)]
mod costs_tests;
pub mod decision;
pub mod discussion;
#[cfg(test)]
mod discussion_tests;
pub mod division;
pub mod evidence;
#[cfg(test)]
mod evidence_tests;
pub mod examined;
pub mod figures;
pub mod fixed;
pub mod gate;
#[cfg(test)]
mod gate_tests;
pub mod grouping;
#[cfg(test)]
mod grouping_tests;
pub mod landing;
pub mod ledger;
pub mod left;
pub mod localizing;
pub mod material;
pub mod panel;
#[cfg(test)]
mod panel_tests;
pub mod position;
pub mod posted;
pub mod record;
pub mod remainder;
pub mod remedies;
#[cfg(test)]
mod remedies_tests;
pub mod repairs;
#[cfg(test)]
mod repairs_tests;
pub mod rounds;
#[cfg(test)]
mod rounds_tests;
pub mod searching;
#[cfg(test)]
mod searching_tests;
pub mod settled;
pub mod sorting;
#[cfg(test)]
mod sorting_tests;
pub mod subject;

#[cfg(test)]
mod tests;
