//! An epic's settled findings on disk (#9565): the driver's words for each
//! project, where there are several, and then each project's record.
//!
//! Nothing here reaches a forge. The records are whole and private to this
//! machine, what is about security included.

use super::{
    discussing::{Held, Step, unchanged},
    driving::{load, save},
};
use crate::run_and_debug_commands::review::held_in_turn;
use larch_core::{
    implement_epic::{
        epic_check::{Confirmed, confirmed},
        epic_snapshot::{kept_private, renamed},
        fell_short,
        going_on::Verified,
        grand_review::{
            Finding, Findings, FindingsId, back, earlier, findings, keep_open, named, private_item,
            projects,
        },
    },
    review_engine::{
        asking::Request,
        claims::Inventory,
        discussion::{Earlier, Given, Sources},
        left::Carried,
        localizing::{Audience, Locals, as_name, request, take},
        position::Positions,
        record::{Fault, RecordRef},
        rounds::disagreements,
        settled::{Settlement, smaller_beside},
        subject::ItemId,
    },
};
use std::{collections::BTreeMap, path::PathBuf};

const LOCALS: &str = "locals.json";
const LOCALS_REQUEST: &str = "request-locals-lead.md";

/// What a settled round of an epic's review needs next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Told {
    /// The driver words the findings for each project, in answer to this request.
    Word(PathBuf),
    /// Each project's findings, whole.
    Findings(Vec<Findings>),
}

fn named_in(given: &[Given], named: &RecordRef) -> Result<Positions, Fault> {
    let own = given.iter().find(|it| it.record == *named);
    own.map(|it| it.positions.clone())
        .ok_or_else(|| Fault::Unreadable {
            name: named.to_string(),
            why: "it isn't there".to_owned(),
        })
}

/// Ask `then` something that needs the texts of the positions `given`.
fn with<T>(held: &Held<'_>, given: &[Given], then: impl FnOnce(&Sources<'_>) -> T) -> T {
    let positions = |named: &RecordRef| named_in(given, named);
    then(&Sources {
        inventory: held.inventory,
        positions: &positions,
    })
}

impl Held<'_> {
    /// The settlement.
    ///
    /// # Errors
    /// The round isn't settled.
    pub(super) fn is_settled(&self) -> Result<Settlement, String> {
        match self.next()? {
            Step::Settled(settlement) => Ok(*settlement),
            Step::Ask { .. } | Step::Choose(_) => Err("the round isn't settled".to_owned()),
        }
    }

    fn words(&self, settlement: &Settlement) -> Result<Option<Request>, String> {
        let projects = projects(&self.inventory.revisions)?;
        with(self, &self.given()?, |it| {
            request(settlement, it, self.audience(&projects))
        })
    }

    fn audience<'a>(&'a self, projects: &'a [String]) -> Audience<'a> {
        Audience {
            projects,
            closed: &self.discussion.closed,
        }
    }

    /// The findings of the settled round for each project, or what the driver has
    /// to word first. A record is written once, and a changed one is refused.
    ///
    /// # Errors
    /// The round isn't settled, or a record can't be read or doesn't fit.
    pub fn told(&self) -> Result<Told, String> {
        let settlement = self.is_settled()?;
        let _held = held_in_turn(self.dir)?;
        let locals = load::<Locals>(self.dir, LOCALS, &settlement.place)?;
        if locals.is_none()
            && let Some(request) = self.words(&settlement)?
        {
            return self.requested(LOCALS_REQUEST, &request).map(Told::Word);
        }
        let all = with(self, &self.given()?, |it| {
            let told = (locals.as_ref(), &self.discussion.closed[..]);
            findings(&settlement, it, told, &self.discussion.earlier)
        })?;
        for one in &all {
            let name = format!("findings-{}.json", as_name(&one.project));
            let id = FindingsId {
                place: one.place.clone(),
                review: None,
                project: one.project.clone(),
            };
            match load::<Findings>(self.dir, &name, &id)? {
                None => save(self.dir, &name, one)?,
                Some(before) if before == *one => {}
                Some(_) => return Err(format!("{id} aren't what the settlement makes")),
            }
        }
        Ok(Told::Findings(all))
    }

    /// The defects of the settled round, in the words of the settlement.
    ///
    /// # Errors
    /// It isn't settled.
    pub fn confirmed(&self) -> Result<Vec<Confirmed>, String> {
        let settlement = self.is_settled()?;
        with(self, &self.given()?, |it| {
            confirmed(&settlement, it, &self.discussion.earlier)
        })
    }

    /// The defects beside the repairs of a check that turned out to be real and not
    /// ultra-serious, a line each.
    ///
    /// # Errors
    /// It isn't settled.
    pub fn smaller(&self) -> Result<Vec<String>, String> {
        smaller_beside(&self.is_settled()?, self.inventory)
    }

    /// Take the driver's `answer` to [`Told::Word`]. The same answer again changes
    /// nothing.
    ///
    /// # Errors
    /// As [`Self::lead_answers`].
    pub fn lead_words(&self, answer: &str) -> Result<Locals, String> {
        let settlement = self.is_settled()?;
        let request = (self.words(&settlement)?).ok_or("no finding is to be worded")?;
        unchanged(&self.dir.join(LOCALS_REQUEST), &request)?;
        let projects = projects(&self.inventory.revisions)?;
        let locals = take(&request, &settlement, self.audience(&projects), answer);
        let locals = locals.map_err(|fault| fault.to_string())?;
        let _held = held_in_turn(self.dir)?;
        match load::<Locals>(self.dir, LOCALS, &settlement.place)? {
            Some(before) if before == locals => {}
            Some(_) => return Err("the findings are worded otherwise already".to_owned()),
            None => save(self.dir, LOCALS, &locals)?,
        }
        Ok(locals)
    }
}

/// One settled round or check of an epic's review.
pub struct Before<'a> {
    /// The folder of its discussion.
    pub dir: PathBuf,
    /// Its claims, as they were written.
    pub claims: Inventory,
    /// What the check of a cycle's repairs came to, as it was written.
    pub verified: Option<Verified>,
    /// What gives its projects the names that the review has now.
    pub moves: &'a [(String, String)],
}

impl Before<'_> {
    /// Ask `then` something that needs its settlement, with the texts of its positions
    /// and the earlier defects that its discussion was shown, all as written.
    ///
    /// # Errors
    /// It isn't settled, a record can't be read, or what `then` refuses.
    pub fn settled<T>(
        &self,
        then: impl FnOnce(&Settlement, &Sources<'_>, &[Earlier]) -> Result<T, String>,
    ) -> Result<T, String> {
        let held = Held::again(&self.dir, &self.claims)?;
        let settlement = held.is_settled()?;
        with(&held, &held.given()?, |sources| {
            then(&settlement, sources, &held.discussion.earlier)
        })
    }
}

/// What such a round or check came to, by the names that the projects have now.
pub struct Past {
    pub settlement: Settlement,
    pub claims: Inventory,
    given: Vec<Given>,
    /// Whether it was given something that not everyone can read.
    is_closed: bool,
    /// The earlier defects that its discussion was shown.
    pub shown: Vec<Earlier>,
    pub verified: Option<Verified>,
    /// The earlier defects that it raised again.
    pub back: BTreeMap<ItemId, bool>,
    /// Each project's findings: what it confirmed, and then each earlier defect
    /// that it shows as still open.
    pub findings: Vec<Findings>,
}

impl Past {
    /// Its claims for who searches later: each of an item that came to be private is
    /// marked as kept on this machine, also where only its discussion told that.
    ///
    /// # Errors
    /// A text that is gone.
    pub fn told(&self) -> Result<Inventory, String> {
        let mut claims = self.claims.clone();
        for item in &self.settlement.items {
            if self.is_private(item)? {
                let own = |it: &ClaimRef| it.place == self.claims.place;
                let own: Vec<_> = item.claims.iter().filter(|it| own(it)).collect();
                for one in &mut claims.claims {
                    one.kept |= own.iter().any(|it| it.claim == one.id);
                }
            }
        }
        Ok(claims)
    }

    fn is_private(&self, item: &Item) -> Result<bool, String> {
        let positions = |named: &RecordRef| named_in(&self.given, named);
        let sources = Sources {
            inventory: &self.claims,
            positions: &positions,
        };
        let found = self.findings.iter().flat_map(|it| &it.findings);
        // Another item of the round can be the same defect, and have the finding.
        let first = item.known.as_ref().unwrap_or(&item.id);
        let mut found = found.filter(|it| it.defect == item.id || it.known_as() == first);
        Ok(found.any(|it| it.private)
            || private_item(item, (&self.settlement, &sources), &self.shown)?)
    }

    /// Its standing disagreements, their texts in full. The name of one that is private
    /// says so.
    ///
    /// # Errors
    /// A text that is gone.
    pub fn disagreements(&self) -> Result<Vec<Carried>, String> {
        let positions = |named: &RecordRef| named_in(&self.given, named);
        let sources = Sources {
            inventory: &self.claims,
            positions: &positions,
        };
        let mut all = disagreements(&self.settlement, &sources)?;
        for one in &mut all {
            let mut items = self.settlement.items.iter();
            let Some(item) = items.find(|it| it.id == one.item) else {
                continue;
            };
            if self.is_private(item)? {
                one.item = kept_private(&one.item)?;
            }
        }
        Ok(all)
    }
}

/// What each of `rounds` came to, which are all of a review from its first on.
///
/// # Errors
/// One isn't settled, or has findings that nobody worded.
pub fn past(rounds: &[Before<'_>]) -> Result<Vec<Past>, String> {
    let mut all: Vec<Past> = Vec::new();
    for before in rounds {
        let Before {
            dir, claims, moves, ..
        } = before;
        let held = Held::again(dir, claims)?;
        let Told::Findings(own) = held.told()? else {
            return Err(format!("{}: not every finding is worded", claims.place));
        };
        let mut given = held.given()?;
        for one in &mut given {
            one.record = renamed(&one.record, moves)?;
        }
        let settlement = renamed(&held.is_settled()?, moves)?;
        let claims = renamed(claims, moves)?;
        let verified = renamed(&before.verified, moves)?;
        let earlier: Vec<&Settlement> = all.iter().map(|it| &it.settlement).collect();
        let back = back(&claims, Some(&settlement), &earlier);
        let known: Vec<Findings> = all.iter().flat_map(|it| it.findings.clone()).collect();
        let own = own.iter().map(|one| renamed(one, moves));
        let mut own = own.collect::<Result<Vec<_>, _>>()?;
        let conditions = verified.iter().flat_map(|it| &it.conditions);
        let failed: Vec<_> = (conditions.filter(|it| !it.done))
            .filter_map(|it| Some((&it.finding.project, named(&known, &it.finding)?)))
            .collect();
        keep_open(&mut own, &known, |defect, project| {
            let again = back.get(defect).copied();
            let failed = failed
                .iter()
                .any(|(at, of)| *at == project && of.known_as() == defect);
            again.or_else(|| failed.then_some(false))
        });
        // The same check can have settled something else as the same defect.
        for record in &mut own {
            let of = failed.iter().filter(|(at, _)| **at == record.project);
            let of: Vec<&Finding> = of.map(|(_, it)| *it).collect();
            for one in &mut record.findings {
                let mut was = of.clone();
                was.retain(|it| it.known_as() == one.known_as());
                one.go_on_as(&was);
            }
        }
        let is_closed = !held.discussion.closed.is_empty();
        // A check reads what an earlier one said too.
        let mut untold = false;
        let mut checks: Vec<(&Verified, bool)> = Vec::new();
        let now = (verified.as_ref(), is_closed);
        for (check, is_closed) in
            (all.iter().map(|it| (it.verified.as_ref(), it.is_closed))).chain([now])
        {
            untold |= is_closed;
            checks.extend(check.map(|it| (it, untold)));
        }
        fell_short::tell(&mut own, (&settlement, &claims), &known, &checks);
        all.push(Past {
            settlement,
            claims,
            given,
            is_closed,
            shown: renamed(&held.discussion.earlier, moves)?,
            verified,
            back,
            findings: own,
        });
    }
    Ok(all)
}

/// The defects of the rounds and checks `earlier`, but for those of `confirmed`,
/// that `claims` repeat in the same words, each as it was settled first. Nobody
/// judges such a repeat, so only this tells that the defect is there again.
///
/// # Errors
/// As [`known`].
pub fn repeated(
    earlier: &[Past],
    claims: &Inventory,
    confirmed_now: &[Confirmed],
) -> Result<Vec<Confirmed>, String> {
    let shown = known(earlier)?;
    let settled: Vec<&Settlement> = earlier.iter().map(|it| &it.settlement).collect();
    let mut again = back(claims, None, &settled);
    again.retain(|id, _| confirmed_now.iter().all(|it| it.defect != *id));
    let mut all = Vec::new();
    for one in earlier {
        let positions = |named: &RecordRef| named_in(&one.given, named);
        let sources = Sources {
            inventory: &one.claims,
            positions: &positions,
        };
        for mut defect in confirmed(&one.settlement, &sources, &shown)? {
            if defect.known {
                continue;
            }
            let Some(private) = again.remove(&defect.defect) else {
                continue;
            };
            let shown = shown.iter().find(|it| it.id == defect.defect);
            defect.private |= private || shown.is_some_and(|it| it.private);
            defect.known = true;
            all.push(defect);
        }
    }
    Ok(all)
}

/// What the `rounds` confirmed, for the next discussion.
///
/// # Errors
/// As [`earlier`].
pub fn known(rounds: &[Past]) -> Result<Vec<Earlier>, String> {
    let told: Vec<Findings> = rounds.iter().flat_map(|it| it.findings.clone()).collect();
    let positions: Vec<_> = (rounds.iter())
        .map(|it| |named: &RecordRef| named_in(&it.given, named))
        .collect();
    let rounds: Vec<_> = (rounds.iter().zip(&positions))
        .map(|(it, positions)| {
            let sources = Sources {
                inventory: &it.claims,
                positions,
            };
            (&it.settlement, sources)
        })
        .collect();
    earlier(&rounds, &told)
}
