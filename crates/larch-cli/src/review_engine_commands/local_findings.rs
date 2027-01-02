//! An epic's settled findings on disk (#9565): the driver's words for each
//! project, where there are several, and then each project's record.
//!
//! Nothing here reaches a forge. The records are whole and private to this
//! machine, what is about security included.

use super::{
    driving::{keep, load, save, text},
    keeping::Keeper,
    settling::{Held, again},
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
        sorting::record::told_in_private,
    },
    review_engine::{
        asking::Request,
        claims::{Claim, Inventory, Sorting},
        left::Carried,
        localizing::{Audience, Locals, as_name, request, take},
        rounds::disagreements,
        settled::{Item, Settlement},
        settling::{Earlier, smaller_beside},
        subject::{ClaimId, ItemId, Place},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    slice,
};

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

/// Write `request` to the driver as `file`, unless it is there.
fn requested(dir: &Path, name: &str, request: &Request) -> Result<PathBuf, String> {
    let file = dir.join(name);
    // The driver may have read a changed one, so it isn't put right here.
    if text(&file)?.is_some() {
        unchanged(&file, request)?;
    } else {
        keep(dir, name, request.text.as_bytes())?;
    }
    Ok(file)
}

/// Refuse the file of a request that no longer holds it: its answer would be about
/// something else than the records have.
fn unchanged(file: &Path, request: &Request) -> Result<(), String> {
    if text(file)?.is_some_and(|text| text == request.text) {
        Ok(())
    } else {
        Err(format!(
            "{}: it is not the request that was made. Remove it, and have the new one read before it is answered",
            file.display()
        ))
    }
}

impl Held {
    fn words(&self) -> Result<Option<Request>, String> {
        let projects = projects(&self.claims.revisions)?;
        request(&self.settlement, &self.claims, self.audience(&projects))
    }

    fn audience<'a>(&'a self, projects: &'a [String]) -> Audience<'a> {
        Audience {
            projects,
            closed: &self.closed,
        }
    }

    /// The findings of the settled round for each project, or what the driver has
    /// to word first. They are kept in `dir`, the round's. A record is written once,
    /// and a changed one is refused.
    ///
    /// # Errors
    /// A record that can't be read or doesn't fit.
    pub fn told(&self, dir: &Path) -> Result<Told, String> {
        let settlement = &self.settlement;
        let _held = held_in_turn(dir)?;
        let locals = load::<Locals>(dir, LOCALS, &settlement.place)?;
        if locals.is_none()
            && let Some(request) = self.words()?
        {
            return requested(dir, LOCALS_REQUEST, &request).map(Told::Word);
        }
        let told = (locals.as_ref(), &self.closed[..]);
        let all = findings(settlement, &self.claims, told, &self.earlier)?;
        for one in &all {
            let name = format!("findings-{}.json", as_name(&one.project));
            let id = FindingsId {
                place: one.place.clone(),
                review: None,
                project: one.project.clone(),
            };
            match load::<Findings>(dir, &name, &id)? {
                None => save(dir, &name, one)?,
                Some(before) if before == *one => {}
                Some(_) => return Err(format!("{id} aren't what the settlement makes")),
            }
        }
        Ok(Told::Findings(all))
    }

    /// The defects of the settled round, in the words of the settlement.
    ///
    /// # Errors
    /// A name that none of its projects can have.
    pub fn confirmed(&self) -> Result<Vec<Confirmed>, String> {
        confirmed(&self.settlement, &self.claims, &self.earlier)
    }

    /// The defects beside the repairs of a check that turned out to be real and not
    /// severe, a line each.
    ///
    /// # Errors
    /// Claims that aren't settled.
    pub fn smaller(&self) -> Result<Vec<String>, String> {
        smaller_beside(&self.claims)
    }

    /// Take the driver's `answer` to [`Told::Word`]. The same answer again changes
    /// nothing.
    ///
    /// # Errors
    /// Its fault, in words for the driver, nothing that is asked, and another answer
    /// than was taken.
    pub fn lead_words(&self, dir: &Path, answer: &str) -> Result<Locals, String> {
        let settlement = &self.settlement;
        let request = self.words()?.ok_or("no finding is to be worded")?;
        unchanged(&dir.join(LOCALS_REQUEST), &request)?;
        let projects = projects(&self.claims.revisions)?;
        let locals = take(&request, settlement, self.audience(&projects), answer);
        let locals = locals.map_err(|fault| fault.to_string())?;
        let _held = held_in_turn(dir)?;
        match load::<Locals>(dir, LOCALS, &settlement.place)? {
            Some(before) if before == locals => {}
            Some(_) => return Err("the findings are worded otherwise already".to_owned()),
            None => save(dir, LOCALS, &locals)?,
        }
        Ok(locals)
    }
}

/// One settled round or check of an epic's review.
pub struct Before<'a> {
    /// The folder of its records.
    pub dir: PathBuf,
    /// As in [`Keeper::root`].
    pub root: &'a Path,
    /// Its place, as it was written.
    pub place: Place,
    /// What the check of a cycle's repairs came to, as it was written.
    pub verified: Option<Verified>,
    /// What gives its projects the names that the review has now.
    pub moves: &'a [(String, String)],
}

impl Before<'_> {
    /// Its claims, its settlement and the earlier defects that the voices were shown,
    /// all as written.
    ///
    /// # Errors
    /// It isn't settled, or a record can't be read.
    pub fn held(&self) -> Result<Held, String> {
        let keeper = Keeper {
            root: self.root,
            subject: &self.place.subject,
            unit: &self.place.unit,
        };
        again(&keeper, &self.dir, &self.place)
    }
}

/// What such a round or check came to, by the names that the projects have now.
pub struct Past {
    pub settlement: Settlement,
    pub claims: Inventory,
    /// Whether it was given something that not everyone can read.
    is_closed: bool,
    /// The earlier defects that its voices were shown.
    pub shown: Vec<Earlier>,
    pub verified: Option<Verified>,
    /// The earlier defects that it raised again.
    pub back: BTreeMap<ItemId, bool>,
    /// Each project's findings: what it confirmed, and then each earlier defect
    /// that it shows as still open.
    pub findings: Vec<Findings>,
}

impl Past {
    /// Whether `item` of it is private, also by what the rounds `among` told of it.
    fn is_private(&self, item: &Item, among: &[Self]) -> Result<bool, String> {
        let found = (among.iter().flat_map(|it| &it.findings)).flat_map(|it| &it.findings);
        // Another item of the round can be the same defect, and have the finding.
        let first = item.known.as_ref().unwrap_or(&item.id);
        let mut found = found.filter(|it| it.defect == item.id || it.known_as() == first);
        Ok(found.any(|it| it.private)
            || private_item(item, (&self.settlement, &self.claims), &self.shown)?)
    }

    /// Its standing disagreements, their texts in full. The name of one that is private
    /// says so.
    ///
    /// # Errors
    /// A name that can't say so.
    pub fn disagreements(&self) -> Result<Vec<Carried>, String> {
        let mut all: Vec<Carried> = disagreements(&self.settlement, &self.claims).collect();
        for one in &mut all {
            let mut items = self.settlement.items.iter();
            let Some(item) = items.find(|it| it.id == one.item) else {
                continue;
            };
            if self.is_private(item, slice::from_ref(self))? {
                one.item = kept_private(&one.item)?;
            }
        }
        Ok(all)
    }
}

/// The claims of `rounds` for who searches later: each of a defect that came to be private
/// is marked as kept on this machine, also where only a later round told that.
///
/// # Errors
/// A text that is gone.
pub fn marked(rounds: &[Past]) -> Result<Vec<Inventory>, String> {
    let mark = |round: &Past| {
        let mut private: BTreeSet<ClaimId> = BTreeSet::new();
        // What is filed is no item.
        if let Sorting::Ended { groups, .. } = &round.claims.sorting {
            let groups = groups.iter().map(|it| &it.claims);
            let groups = groups.filter(|it| told_in_private(&round.claims, *it));
            private.extend(groups.flatten().cloned());
        }
        for item in &round.settlement.items {
            if round.is_private(item, rounds)? {
                let own = (item.claims.iter()).filter(|it| it.place == round.claims.place);
                private.extend(own.map(|it| it.claim.clone()));
            }
        }
        let mut claims = round.claims.clone();
        for one in &mut claims.claims {
            one.kept |= private.contains(&one.id);
        }
        Ok(claims)
    };
    rounds.iter().map(mark).collect()
}

/// The claims of `earlier` rounds that stood, and that only who finds all in private is
/// shown. Whoever finds something in the file of one can't say that it is the same.
///
/// # Errors
/// One whose claims aren't settled.
pub fn withheld(earlier: &[Inventory]) -> Result<Vec<&Claim>, String> {
    let mut all = Vec::new();
    for round in earlier {
        let routed = round.routed()?;
        let stood = routed.repair.iter().chain(&routed.file);
        let private = stood.filter(|it| told_in_private(round, &it.claims));
        let claims = private.flat_map(|it| &it.claims);
        all.extend(claims.filter_map(|it| round.claim(it)));
    }
    Ok(all)
}

/// What each of `rounds` came to, which are all of a review from its first on.
///
/// # Errors
/// One isn't settled, or has findings that nobody worded.
pub fn past(rounds: &[Before<'_>]) -> Result<Vec<Past>, String> {
    let mut all: Vec<Past> = Vec::new();
    for before in rounds {
        let moves = before.moves;
        let held = before.held()?;
        let Told::Findings(own) = held.told(&before.dir)? else {
            return Err(format!("{}: not every finding is worded", before.place));
        };
        let settlement = renamed(&held.settlement, moves)?;
        let claims = renamed(&held.claims, moves)?;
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
        let is_closed = !held.closed.is_empty();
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
            is_closed,
            shown: renamed(&held.earlier, moves)?,
            verified,
            back,
            findings: own,
        });
    }
    Ok(all)
}

/// What each of the `focused` checks came to. Nobody worded that for a project, so none has
/// findings.
///
/// # Errors
/// One isn't settled.
pub fn past_focused(focused: &[Before<'_>]) -> Result<Vec<Past>, String> {
    let each = focused.iter().map(|before| {
        let (held, moves) = (before.held()?, before.moves);
        Ok(Past {
            settlement: renamed(&held.settlement, moves)?,
            claims: renamed(&held.claims, moves)?,
            is_closed: !held.closed.is_empty(),
            shown: renamed(&held.earlier, moves)?,
            verified: None,
            back: BTreeMap::new(),
            findings: Vec::new(),
        })
    });
    each.collect()
}

/// The defects of the rounds and checks `earlier` and of the `focused` ones, but for those of
/// `confirmed_now`, that `claims` repeat in the same words, each as it was settled first. Nobody
/// judges such a repeat, so only this tells that the defect is there again.
///
/// # Errors
/// As [`known`].
pub fn repeated(
    (earlier, focused): (&[Past], &[Past]),
    claims: &Inventory,
    confirmed_now: &[Confirmed],
) -> Result<Vec<Confirmed>, String> {
    let shown = known(earlier)?;
    let of_rounds = earlier.iter().map(|it| (it, &shown));
    let rounds: Vec<_> = of_rounds
        .chain(focused.iter().map(|it| (it, &it.shown)))
        .collect();
    let settled: Vec<&Settlement> = rounds.iter().map(|(it, _)| &it.settlement).collect();
    let mut again = back(claims, None, &settled);
    again.retain(|id, _| confirmed_now.iter().all(|it| it.defect != *id));
    let mut all = Vec::new();
    for (one, known) in rounds {
        for mut defect in confirmed(&one.settlement, &one.claims, known)? {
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

/// What the `rounds` confirmed, for the next one's voices.
///
/// # Errors
/// As [`earlier`].
pub fn known(rounds: &[Past]) -> Result<Vec<Earlier>, String> {
    let told: Vec<Findings> = rounds.iter().flat_map(|it| it.findings.clone()).collect();
    let rounds: Vec<_> = (rounds.iter())
        .map(|it| (&it.settlement, &it.claims))
        .collect();
    earlier(&rounds, &told)
}
