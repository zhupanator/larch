//! Whether a child's review ended in agreement, and what has happened to its
//! PRs since a reviewer read them last (#9557).
//!
//! All of it follows from the records alone. What they say of commits, failed
//! jobs and conflicts is a claim until the caller has found it in the commits
//! and in larch's own records. Then [`Agreed::landing`] is the evidence for the
//! landing.

use super::{
    claims::Inventory,
    landing::{Accounted, Landing, LandingPr, Since},
    left::{Cause, Change, Left, Touched},
    posted::tells_private,
    record::{Record, RecordRef, write},
    repairs::{Answer, Push},
    rounds::{History, Next, ROUNDS},
    settled::Settlement,
    subject::{Digest, Place, Revision},
};

/// A review that ended in agreement.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Agreed {
    /// What the last round left.
    pub left: Left,
    /// The same for a project that anyone may read, where the review told of something
    /// about security: another text of it may do so in other words.
    pub shown: Left,
    /// What a reviewer read last.
    pub reviewed: Vec<Revision>,
    /// Where the PRs stood at each reading and each answer of the review, the
    /// oldest first.
    pub stood: Vec<Vec<Revision>>,
    /// The last round's pushes, in order, which no reviewer has read.
    pub pushes: Vec<Push>,
    /// Of each push, the failed jobs and conflicts it says it repaired that the
    /// round didn't ask for: they came up after it.
    pub outside: Vec<Vec<Cause>>,
    claims: Vec<RecordRef>,
    settlements: Vec<RecordRef>,
}

/// What may become of a change that nothing accounts for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Permitted {
    /// As the repair of what failed, it is checked in this round.
    Check { round: u8 },
    /// As the repair of what failed, it goes on record as a last repair: no
    /// round is left.
    LastRepair,
    /// Nothing failed that it could repair, so it is taken back.
    TakeBack,
}

impl Next {
    /// What the review still needs, `None` once it has ended.
    #[must_use]
    pub fn owed(&self) -> Option<String> {
        Some(match self {
            Self::Search => "nobody has reviewed it: the review's search is due".to_owned(),
            Self::Check { round } => {
                format!("its repairs aren't checked: the check of round {round} is due")
            }
            Self::Sort { round } => {
                format!("the claims of round {round} aren't sorted: the judge's call is due")
            }
            Self::Settle { round } => {
                format!("the claims of round {round} aren't settled: the discussion is due")
            }
            Self::Repair { round, due } => {
                let names: Vec<String> = due.iter().map(|due| due.cause.to_string()).collect();
                format!(
                    "what round {round} settled isn't repaired: {}",
                    names.join(", ")
                )
            }
            Self::Agree { .. } => return None,
        })
    }
}

fn named<T: Record>(record: &T) -> Result<RecordRef, String> {
    Ok(RecordRef::of(record, &write(record)?))
}

impl Agreed {
    /// Read `history` as a review that ended.
    ///
    /// # Errors
    /// What the review still needs, or what is wrong with its records.
    pub fn of(history: &History<'_>) -> Result<Self, String> {
        if let Some(owed) = history.next(&[])?.owed() {
            return Err(owed);
        }
        let last = history.rounds.last().ok_or("nobody reviewed anything")?;
        let read = last.claims.as_ref().ok_or("nobody reviewed anything")?;
        let round = read.place.round;
        let settled = history.due(round, last)?;
        let mut outside = Vec::new();
        for (at, push) in last.repairs.iter().enumerate() {
            let fixed = (push.repairs.due.iter().zip(&push.repairs.answers))
                .filter(|(_, answer)| matches!(answer, Answer::Fixed(_)))
                .filter(|(due, _)| at > 0 || !settled.contains(due));
            let own: Vec<Cause> = fixed.map(|(due, _)| due.cause.clone()).collect();
            if let Some(item) = own.iter().find(|it| matches!(it, Cause::Item(_))) {
                return Err(format!(
                    "{item} is called repaired after round {round}, which didn't settle it so"
                ));
            }
            outside.push(own);
        }
        let stood = history.rounds.iter().flat_map(|round| {
            let read = round.claims.iter().map(|it| &it.revisions);
            read.chain(round.repairs.iter().map(|it| &it.repairs.revisions))
        });
        let claims = history.rounds.iter().filter_map(|it| it.claims.as_ref());
        let settlements = (history.rounds.iter()).filter_map(|it| it.settlement.as_ref());
        let mut private = history.rounds.iter().any(|it| {
            tells_private(&it.claims)
                || tells_private(&it.checked)
                || tells_private(&it.settlement)
                || it.repairs.iter().any(tells_private)
        });
        for named in (history.rounds.iter())
            .flat_map(|it| &it.settlement)
            .flat_map(|it| &it.positions)
        {
            let given = (history.positions)(named).map_err(|fault| fault.to_string())?;
            private |= tells_private(&given);
        }
        let left = history.left()?;
        Ok(Self {
            shown: if private {
                left.without_words()
            } else {
                left.clone()
            },
            left,
            reviewed: read.revisions.clone(),
            stood: stood.cloned().collect(),
            pushes: last.repairs.clone(),
            outside,
            claims: claims.map(named::<Inventory>).collect::<Result<_, _>>()?,
            settlements: settlements
                .map(named::<Settlement>)
                .collect::<Result<_, _>>()?,
        })
    }

    /// The last round.
    #[must_use]
    pub const fn place(&self) -> &Place {
        &self.left.place
    }

    /// Where the review left `pr`.
    #[must_use]
    pub fn at(&self, pr: &str) -> Option<&Revision> {
        self.left.revisions.iter().find(|it| it.of == pr)
    }

    /// What may become of a change after the review, by whether something
    /// `failed` where the review left the PR.
    #[must_use]
    pub const fn permitted(&self, failed: bool) -> Permitted {
        let round = self.left.place.round;
        if !failed {
            Permitted::TakeBack
        } else if round < ROUNDS {
            Permitted::Check { round: round + 1 }
        } else {
            Permitted::LastRepair
        }
    }

    /// The evidence for landing the PRs where the review left them or, for one
    /// of `moved`, at its new head, which the caller has proven to make the same
    /// change.
    ///
    /// # Errors
    /// A change that nothing accounts for.
    pub fn landing(&self, moved: &[(Revision, Digest)]) -> Result<Landing, String> {
        let mut prs = Vec::new();
        for read in &self.reviewed {
            let own = |it: &&Touched| it.change.pr == read.of;
            let mut since = Vec::new();
            for push in &self.pushes {
                let now = push.repairs.revisions.iter().find(|it| it.of == read.of);
                if let (Some(now), Some(it)) = (now, push.changes.iter().find(own)) {
                    since.push(Since {
                        change: it.change.clone(),
                        by: if it.equivalent {
                            Accounted::Equivalent {
                                onto: now.base.clone(),
                            }
                        } else {
                            Accounted::LastRepair
                        },
                    });
                }
            }
            let mut lands = &self.at(&read.of).unwrap_or(read).head;
            if let Some((now, digest)) = moved.iter().find(|(now, _)| now.of == read.of) {
                since.push(Since {
                    change: Change {
                        pr: read.of.clone(),
                        from: lands.clone(),
                        to: now.head.clone(),
                        digest: digest.clone(),
                    },
                    by: Accounted::Equivalent {
                        onto: now.base.clone(),
                    },
                });
                lands = &now.head;
            }
            prs.push(LandingPr {
                pr: read.of.clone(),
                reviewed: read.head.clone(),
                lands: lands.clone(),
                since,
            });
        }
        let landing = Landing {
            place: self.place().clone(),
            claims: self.claims.clone(),
            settlements: self.settlements.clone(),
            left: named(&self.left)?,
            prs,
        };
        landing.check()?;
        Ok(landing)
    }
}
