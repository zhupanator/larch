//! All that the final review of an epic has on record (#9567), by the names that its
//! projects have now. What is due next is computed from it, and nothing counts
//! beside it.
//!
//! The records are whole and private to this machine, like all of the review's
//! folder.

use super::{
    driving::{load, written},
    grand::{RESULT, round_dir},
    keeping::Keeper,
    local_findings::{Before, past},
    sorting::{CLAIMS, SORTED},
};
use larch_core::{
    implement_epic::{
        epic_snapshot::renamed,
        going_on::{LateChecked, Round, Verified, check_place, late_place},
        grand_result::GrandResult,
        grand_review::{Findings, new_defects, operation},
        resolution::{Resolution, carrying::Owing},
    },
    review_engine::{
        claims::{Inventory, Sorting},
        evidence::unit_name,
        subject::{LIMIT, Place, Unit},
    },
};
use std::path::{Path, PathBuf};

/// What a check came to, in its folder.
pub(super) const OUTCOME: &str = "outcome.json";
/// The folder of the resolution, and its ledger there.
pub const RESOLUTION: &str = "resolution";
pub const LEDGER: &str = "ledger.json";
/// What the check of one of its operations reads, in the check's folder.
pub const OWING: &str = "owing.json";

/// Where the records of an epic's review are.
#[derive(Clone, Copy)]
pub struct Records<'a> {
    /// The folder of the epic's review, with one for each cycle's snapshot.
    pub folder: &'a Path,
    /// As in [`Keeper::root`].
    pub root: &'a Path,
    /// Each project's change of name, old and new, in their order.
    pub moves: &'a [(String, String)],
    /// The epic, by its name of today.
    pub epic: &'a str,
}

/// Everything that is on record, from the first round on. A round or a check that
/// isn't done is none.
#[derive(Clone, Debug, Default)]
pub struct Read {
    pub rounds: Vec<Round>,
    pub findings: Vec<Findings>,
    pub verified: Vec<Verified>,
    pub late_checked: Vec<LateChecked>,
}

impl<'a> Records<'a> {
    /// The folder of the round or check at `place`.
    #[must_use]
    pub fn dir(&self, place: &Place) -> PathBuf {
        match place.unit {
            Unit::Epic { cycle } => {
                let cycle = self.folder.join(format!("cycle-{cycle}"));
                cycle.join(round_dir(place.round))
            }
            _ => self.folder.join(unit_name(&place.unit)),
        }
    }

    /// The folder of its discussion.
    #[must_use]
    pub fn discussion(&self, place: &Place) -> PathBuf {
        let keeper = Keeper {
            root: self.root,
            subject: &place.subject,
            unit: &place.unit,
        };
        keeper.discussion(place.round)
    }

    /// The claims of `place` as far as they are decided for good.
    ///
    /// # Errors
    /// A record that can't be read, or is another place's.
    pub fn claims(&self, place: &Place) -> Result<Option<Inventory>, String> {
        let dir = self.dir(place);
        if let Some(sorted) = load::<Inventory>(&dir, SORTED, place)? {
            return Ok(Some(sorted));
        }
        // Nobody sorts a round without a claim.
        let claims = load::<Inventory>(&dir, CLAIMS, place)?;
        Ok(claims.filter(|it| it.sorting != Sorting::Pending))
    }

    /// The file of the claims of `place`.
    #[must_use]
    pub fn claims_file(&self, place: &Place) -> PathBuf {
        let dir = self.dir(place);
        let sorted = dir.join(SORTED);
        if sorted.is_file() {
            sorted
        } else {
            dir.join(CLAIMS)
        }
    }

    /// The changes of name that lie between `then`, a place as it was written, and
    /// `now`. The latest that do are the names of today.
    fn moved(&self, then: &Place, now: &Place) -> Result<&'a [(String, String)], String> {
        for count in (0..=self.moves.len()).rev() {
            let moves = &self.moves[..count];
            if renamed(then, moves)? == *now {
                return Ok(moves);
            }
        }
        Err(format!("a record is of {then}, not of {now}"))
    }

    /// The settled rounds and checks before `until`, or all of them but those of the
    /// resolution, in their order.
    ///
    /// # Errors
    /// A round of the cycle of `until` before it that isn't done, and records that
    /// are gone or don't fit.
    pub fn before(&self, until: Option<&Place>) -> Result<Vec<Before<'a>>, String> {
        let mut all = Vec::new();
        for cycle in 1..=LIMIT {
            for round in 1..=LIMIT {
                let place = Place {
                    subject: self.epic.to_owned(),
                    unit: Unit::Epic { cycle },
                    round,
                };
                if until == Some(&place) {
                    return Ok(all);
                }
                let done = written::<GrandResult>(&self.dir(&place).join(RESULT))?;
                let Some(done) = done else {
                    // An earlier cycle can have ended with an open round.
                    if until.is_some_and(|it| it.unit == place.unit) {
                        return Err(format!("{place} is not done"));
                    }
                    break;
                };
                all.push(self.settled(&place, &done.place, None)?);
            }
            let place = check_place(self.epic, cycle);
            if until == Some(&place) {
                return Ok(all);
            }
            if let Some(done) = written::<Verified>(&self.dir(&place).join(OUTCOME))? {
                let then = done.place.clone();
                all.push(self.settled(&place, &then, Some(done))?);
            }
        }
        let late = |it: &Place| matches!(it.unit, Unit::Resolution { .. } | Unit::Closing { .. });
        if until.is_some_and(late) {
            let ledger = written::<Resolution>(&self.folder.join(RESOLUTION).join(LEDGER))?;
            for number in ledger.iter().flat_map(Resolution::checked) {
                let place = operation(self.epic, number);
                if until == Some(&place) {
                    continue;
                }
                let owing = written::<Owing>(&self.dir(&place).join(OWING))?;
                let owing = owing.ok_or_else(|| format!("what {place} read is gone"))?;
                all.push(self.settled(&place, &owing.place, None)?);
            }
        }
        Ok(all)
    }

    /// The check of the repairs of `cycle`, once it is done.
    ///
    /// # Errors
    /// A record that can't be read or is another epic's.
    pub fn verified(&self, cycle: u8) -> Result<Option<Verified>, String> {
        let place = check_place(self.epic, cycle);
        let done = written::<Verified>(&self.dir(&place).join(OUTCOME))?;
        done.map(|it| renamed(&it, self.moved(&it.place, &place)?))
            .transpose()
    }

    fn settled(
        &self,
        place: &Place,
        then: &Place,
        verified: Option<Verified>,
    ) -> Result<Before<'a>, String> {
        let moves = self.moved(then, place)?;
        let claims = self.claims(then)?;
        let claims = claims.ok_or_else(|| format!("the claims of {place} are gone"))?;
        Ok(Before {
            dir: self.discussion(then),
            claims,
            verified,
            moves,
        })
    }

    /// The focused checks that are done, each with its claims.
    ///
    /// # Errors
    /// Records that are gone or don't fit.
    pub fn late(&self) -> Result<Vec<(LateChecked, Inventory)>, String> {
        let mut all = Vec::new();
        loop {
            let place = late_place(self.epic, all.len() + 1);
            let Some(done) = written::<LateChecked>(&self.dir(&place).join(OUTCOME))? else {
                return Ok(all);
            };
            let moves = self.moved(&done.place, &place)?;
            let claims = self.claims(&done.place)?;
            let claims = claims.ok_or_else(|| format!("the claims of {place} are gone"))?;
            all.push((renamed(&done, moves)?, renamed(&claims, moves)?));
        }
    }

    /// Every settled round and check, the focused ones and those of the resolution
    /// included.
    ///
    /// # Errors
    /// As [`Self::before`].
    pub fn every(&self) -> Result<Vec<Before<'a>>, String> {
        // No remedy has this number, so each comes before it.
        let mut all = self.before(Some(&operation(self.epic, u16::MAX)))?;
        for number in 1.. {
            let place = late_place(self.epic, number);
            let Some(done) = written::<LateChecked>(&self.dir(&place).join(OUTCOME))? else {
                break;
            };
            all.push(self.settled(&place, &done.place, None)?);
        }
        Ok(all)
    }

    /// Everything, for [`going_on`](larch_core::implement_epic::going_on).
    ///
    /// # Errors
    /// Records that are gone or don't fit.
    pub fn read(&self) -> Result<Read, String> {
        let mut read = Read::default();
        for one in past(&self.before(None)?)? {
            read.findings.extend(one.findings);
            if let Some(verified) = one.verified {
                read.verified.push(verified);
                continue;
            }
            read.rounds.push(Round {
                place: one.settlement.place.clone(),
                new: new_defects(&one.settlement)?,
                back: one.back.into_keys().collect(),
            });
        }
        read.late_checked = self.late()?.into_iter().map(|(one, _)| one).collect();
        Ok(read)
    }
}
