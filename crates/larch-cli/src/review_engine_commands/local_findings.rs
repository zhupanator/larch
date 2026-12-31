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
        epic_snapshot::renamed,
        grand_review::{Findings, FindingsId, back, earlier, findings, keep_open, projects},
    },
    review_engine::{
        asking::Request,
        claims::Inventory,
        discussion::{Earlier, Given, Sources},
        localizing::{Locals, request, take},
        position::Positions,
        record::{Fault, RecordRef},
        settled::Settlement,
    },
};
use std::path::PathBuf;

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
            request(settlement, it, &projects)
        })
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
            findings(&settlement, it, locals.as_ref(), &self.discussion.earlier)
        })?;
        for one in &all {
            let name = format!("findings-{}.json", one.project.replace('/', "~"));
            let id = FindingsId {
                place: one.place.clone(),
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
        let locals = take(&request, &settlement, &projects, answer);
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

/// One settled round of an epic's review.
pub struct Before<'a> {
    /// The folder of its discussion.
    pub dir: PathBuf,
    /// Its claims, as they were written.
    pub claims: Inventory,
    /// What gives its projects the names that the review has now.
    pub moves: &'a [(String, String)],
}

/// The findings of the settled `rounds` for each project, by the names that the
/// projects have now. A defect that a later round found again is in that round's
/// findings too, so that it is repaired again.
///
/// # Errors
/// As [`known`].
pub fn to_repair(rounds: &[Before<'_>]) -> Result<Vec<Findings>, String> {
    let (mut all, mut settled): (Vec<Findings>, Vec<Settlement>) = Default::default();
    for Before { dir, claims, moves } in rounds {
        let held = Held::again(dir, claims)?;
        let Told::Findings(findings) = held.told()? else {
            return Err(format!("{}: not every finding is worded", claims.place));
        };
        let findings = findings.iter().map(|it| renamed(it, moves));
        let mut own = findings.collect::<Result<Vec<_>, _>>()?;
        let settlement = renamed(&held.is_settled()?, moves)?;
        let before: Vec<&Settlement> = settled.iter().collect();
        let open = back(&renamed(claims, moves)?, Some(&settlement), &before);
        keep_open(&mut own, &all, |defect, _| open.get(defect).copied());
        all.extend(own);
        settled.push(settlement);
    }
    Ok(all)
}

/// What the settled `rounds` of an epic's review confirmed, for the next
/// discussion, all by the names that the projects have now.
///
/// # Errors
/// One isn't settled, or has findings that nobody worded.
pub fn known(rounds: &[Before<'_>]) -> Result<Vec<Earlier>, String> {
    let (mut settled, mut told) = (Vec::new(), Vec::new());
    for Before { dir, claims, moves } in rounds {
        let held = Held::again(dir, claims)?;
        let Told::Findings(findings) = held.told()? else {
            return Err(format!("{}: not every finding is worded", claims.place));
        };
        for one in &findings {
            told.push(renamed(one, moves)?);
        }
        let mut given = held.given()?;
        for one in &mut given {
            one.record = renamed(&one.record, moves)?;
        }
        let settlement = renamed(&held.is_settled()?, moves)?;
        settled.push((settlement, given, renamed(claims, moves)?));
    }
    let positions: Vec<_> = (settled.iter())
        .map(|(_, given, _)| |named: &RecordRef| named_in(given, named))
        .collect();
    let rounds: Vec<_> = (settled.iter().zip(&positions))
        .map(|((settlement, _, inventory), positions)| {
            (
                settlement,
                Sources {
                    inventory,
                    positions,
                },
            )
        })
        .collect();
    earlier(&rounds, &told)
}
