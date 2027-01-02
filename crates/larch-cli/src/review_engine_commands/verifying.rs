//! A check of a merged result (#9567): its reviewers judge repairs against their
//! agreed conditions, and what they raise anew is judged and settled like the
//! claims of a round.
//!
//! [`Merged::check`] is for any place and knows no cycle. The check of a cycle's
//! repairs and the focused check of late work are that one with their own record.

use super::{
    covering::{Cover, Covered, cover},
    discovering::add_architecture,
    driving::{Ended, Out, answered, counting, load, save},
    grand::{Calls, GENERIC, Held, PEER, Settling, Stand, WHOLE, add_leaves, make, material},
    keeping::Keeper,
    local_findings::{
        Before, known as known_defects, marked, past, past_focused, repeated, withheld,
    },
    records::{OUTCOME, Records},
    repair_check::{Asked, check},
    settling::at_once,
};
use larch_core::{
    implement_epic::{
        epic_check::{
            Began, Confirmed, Subject, already_named, confirmed_new, returning, verdicts,
        },
        epic_snapshot::{Carried, Snapshot, is_kept_private, map::Map},
        going_on::{LateChecked, Verified},
        grand_review::Findings,
        sorting::record::{is_in_one_file, is_on},
    },
    review_engine::{
        call::{CallId, Duty},
        checked::{Checked, Raised, Verdict, smaller, together},
        claims::Inventory,
        conversation::{ATTEMPTS, Launched, RunsOn},
        material::{Material, PrChange, revisions},
        panel::Panel,
        record::{RecordRef, write},
        repairs::{Due, Repairs},
        subject::{Assignment, Party, Place},
    },
};
use std::{collections::BTreeMap, path::Path};

/// What a check reads, kept before its first call.
pub const SUBJECT: &str = "subject.json";
/// Whose claims it reads, kept then too.
const BEGAN: &str = "began.json";

/// The merged result that is read, and what it is judged by.
pub struct Merged<'a> {
    pub records: &'a Records<'a>,
    pub panel: &'a Panel,
    /// The snapshot of the last cycle and its map: the epic's requirements.
    pub snapshot: &'a Snapshot,
    pub map: &'a Map,
    /// Each target branch, from what was read before to what is read now.
    pub changes: &'a [PrChange],
    /// The folder of the trees at the commits that are read now, by their names.
    pub trees: &'a Path,
    /// The title and description of each PR that is checked, by its reference.
    pub described: &'a BTreeMap<String, String>,
}

/// One check of it.
pub struct Check<'a> {
    pub place: &'a Place,
    /// Who checks. A repair holds when none of them says otherwise.
    pub roles: &'a [&'a str],
    pub repairs: &'a Repairs,
    /// What the checkers are told of it.
    pub note: &'a str,
    /// Whether it reads something that is kept on this machine. Nobody can tell then
    /// which of the new claims came of that, so all of them stay here.
    pub kept: bool,
    /// What the reviews of the work that is checked left without a repair.
    pub leaves: &'a [Carried],
}

/// What a check came to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    /// One for each repair, in their order.
    pub verdicts: Vec<Verdict>,
    /// The serious defects that the new claims were settled as, and the earlier ones
    /// that a checker raised again, which are known.
    pub confirmed: Vec<Confirmed>,
    /// As in [`Verified::noted`].
    pub noted: Vec<String>,
}

/// Asks several roles the same at one time.
pub struct Several<'a> {
    pub place: &'a Place,
    pub duty: Duty,
    pub keeper: &'a Keeper<'a>,
    pub panel: &'a Panel,
    pub calls: &'a Calls<'a>,
}

/// Has one reviewer answer, in the folder of its conversation, with the launch to
/// count as lost.
pub type One<'a, T> = dyn Fn(&Path, &CallId, Result<&RunsOn, &Out>, Option<&Launched>) -> Result<Ended<T>, String>
    + Sync
    + 'a;

impl Several<'_> {
    /// The answer of each of `roles`, or of its stand-in, or why one of them has
    /// none. Those that are there already are given again, and nobody is called for
    /// them.
    ///
    /// # Errors
    /// What [`cover`] and `one` refuse.
    pub fn answers<T: AsRef<CallId> + Send>(
        &self,
        roles: &[Party],
        one: &One<'_, T>,
    ) -> Result<Result<Vec<T>, Held>, String> {
        let whole = Assignment::new(WHOLE)?;
        let mut all = Vec::new();
        let mut batch = Vec::new();
        for role in roles {
            let call = CallId {
                place: self.place.clone(),
                reviewer: role.clone(),
                stands_for: None,
                assignment: whole.clone(),
                duty: self.duty,
                part: 1,
                attempt: 1,
            };
            let dir = self.keeper.conversation(role, &whole);
            make(&dir)?;
            if !answered(&dir, &call)? {
                batch.push(call.clone());
            }
            all.push((dir, call));
        }
        if !batch.is_empty()
            && let Some(why) = (self.calls.begin)(&batch)?
        {
            return Ok(Err(Held::Refused(why)));
        }
        let ends = at_once(&all, |(dir, call)| {
            let with = Cover {
                dir,
                panel: self.panel,
                runs_on: self.calls.runs_on,
                takes_part: roles,
                attempts: [ATTEMPTS; 2],
            };
            cover(call, &with, &mut |call, runs_on| {
                if call.stands_for.is_some()
                    && !answered(dir, call)?
                    && let Some(why) = (self.calls.begin)(std::slice::from_ref(call))?
                {
                    return Ok(Ended::NotLaunched(why));
                }
                counting(self.calls.lost, |lost| one(dir, call, runs_on, lost))
            })
        });
        let mut answers = Vec::new();
        let mut uncertain = Vec::new();
        let mut other = None;
        for end in ends {
            let held = match end? {
                Covered::Answered { answer, .. } => {
                    answers.push(answer);
                    continue;
                }
                Covered::Uncertain(open) => {
                    uncertain.push(*open);
                    continue;
                }
                Covered::Gap(gap) => Held::Incomplete(vec![gap]),
                Covered::NoReviewer(missed) => Held::NoReviewer(missed),
                Covered::SignedOut(party) => Held::SignedOut(party),
                Covered::Stopped => Held::Stopped,
                Covered::NotLaunched(why) => Held::NotLaunched(why),
            };
            other = Some(held.or_before(other));
        }
        Ok(if !uncertain.is_empty() {
            Err(Held::Uncertain(uncertain))
        } else if let Some(held) = other {
            Err(held)
        } else {
            Ok(answers)
        })
    }
}

impl Merged<'_> {
    /// Take the check as far as it goes now, as
    /// [`Review::go_on`](super::grand::Review::go_on) does a round.
    ///
    /// The caller froze what is read. Asked again it gives the same, or the answers
    /// are about something else and are refused.
    ///
    /// # Errors
    /// Records that don't belong together, and what the calls refuse.
    pub fn check(
        &self,
        of: &Check<'_>,
        calls: &Calls<'_>,
    ) -> Result<Result<Outcome, Stand>, String> {
        let checked = self.settled(of, false, calls)?;
        Ok(checked.map(|(outcome, _)| outcome))
    }

    /// [`Self::check`], with what each project is told of what it found.
    ///
    /// # Errors
    /// As [`Self::check`].
    pub fn worded(
        &self,
        of: &Check<'_>,
        calls: &Calls<'_>,
    ) -> Result<Result<(Outcome, Vec<Findings>), Stand>, String> {
        self.settled(of, true, calls)
    }

    /// [`Self::check`]. With `worded` each project has its findings of it as well.
    fn settled(
        &self,
        of: &Check<'_>,
        worded: bool,
        calls: &Calls<'_>,
    ) -> Result<Result<(Outcome, Vec<Findings>), Stand>, String> {
        of.place.check()?;
        if of.repairs.revisions != revisions(self.changes) {
            return Err(format!("{}: other commits are read", of.place));
        }
        let dir = self.records.dir(of.place);
        make(&dir)?;
        let (earlier, late, began) = self.earlier(of.place)?;
        let noted = earlier.iter().filter_map(|it| it.verified.as_ref());
        let noted: Vec<String> = noted.flat_map(|it| &it.noted).cloned().collect();
        let (earlier, late) = (past(&earlier)?, past_focused(&late)?);
        let known = earlier.iter().chain(&late);
        let known: Vec<Inventory> = known.map(|it| it.claims.clone()).collect();
        // What finishes before its first call may begin is still read.
        let first = |batch: &[CallId]| {
            let refused = (calls.begin)(batch)?;
            if refused.is_none() {
                save(&dir, BEGAN, &began)?;
            }
            Ok(refused)
        };
        let calls = &Calls {
            begin: &first,
            ..*calls
        };
        let is_any_left = !(of.leaves.is_empty() && self.snapshot.gathered.leaves.is_empty());
        let defects = known_defects(&earlier)?;
        let of_late = late.iter().flat_map(|it| &it.settlement.items);
        let of_late = of_late.filter(|it| Due::of(it).is_some());
        let defects =
            (defects.iter().flat_map(|it| &it.claims)).chain(of_late.flat_map(|it| &it.claims));
        let directions = returning(defects, &known, is_any_left) + &already_named(&noted);
        let keeper = Keeper {
            root: self.records.root,
            subject: &of.place.subject,
            unit: &of.place.unit,
        };
        let mut material = material(self.snapshot, self.map, self.described)?;
        add_leaves(&mut material, self.snapshot, of.leaves);
        add_architecture(&mut material, (self.snapshot, self.trees), self.changes)?;
        let checked = match self.checked(of, &keeper, (&material, &known, &directions), calls)? {
            Ok(checked) => checked,
            Err(held) => return Ok(Err(Stand::Held(held))),
        };
        let settling = Settling {
            dir: &dir,
            trees: self.trees,
            snapshot: self.snapshot,
            map: self.map,
            material: &material,
            keeper: &keeper,
            panel: self.panel,
            changes: &self
                .records
                .folder
                .join(format!("cycle-{}/changes", self.snapshot.cycle())),
            repairs: self.changes,
            only_repairs: of.repairs.only_repairs,
        };
        // It reads what is kept private too, also of earlier rounds and focused checks.
        let mut private = marked(&earlier)?;
        private.extend(marked(&late)?);
        let withheld = withheld(&private)?;
        let kept = |it: &Raised| {
            let older = it.older.as_deref().unwrap_or_default();
            let mut private = self.snapshot.gathered.carried.iter();
            let said = [&*it.title, &*it.text, older];
            of.kept
                || private.any(|one| is_kept_private(&one.id) && is_on(one, &it.at, &said))
                || withheld.iter().any(|one| is_in_one_file(&one.at, &it.at))
        };
        let found = together(of.place, (&checked, kept), &known)?;
        let settled = match settling.settled(&found, &earlier, calls)? {
            Ok(settled) => settled,
            Err(why) => return Ok(Err(Stand::Held(why))),
        };
        let told = if worded {
            match settling.worded(&settled)? {
                Ok(told) => told,
                Err(stand) => return Ok(Err(stand)),
            }
        } else {
            Vec::new()
        };
        let mut confirmed = settled.confirmed()?;
        let again = repeated((&earlier, &late), &settled.claims, &confirmed)?;
        confirmed.extend(again);
        let mut smaller = smaller(&checked);
        smaller.extend(settled.smaller()?);
        smaller.retain(|it| !noted.contains(it));
        smaller.sort();
        smaller.dedup();
        let outcome = Outcome {
            verdicts: verdicts(of.repairs, &checked)?,
            confirmed,
            noted: smaller,
        };
        Ok(Ok((outcome, told)))
    }

    /// The rounds and checks before the one at `place`, and the focused checks before it:
    /// those that were done when it began, however often it goes on. Another check can run
    /// beside it.
    fn earlier(&self, place: &Place) -> Result<(Vec<Before<'_>>, Vec<Before<'_>>, Began), String> {
        let mut earlier = self.records.before(Some(place))?;
        let mut late = self.records.focused()?;
        late.retain(|it| it.place.unit != place.unit);
        let dir = self.records.dir(place);
        let Some(began) = load::<Began>(&dir, BEGAN, place)? else {
            let all = earlier.iter().chain(&late).map(|it| &it.place);
            let began = Began {
                place: place.clone(),
                earlier: all.cloned().collect(),
            };
            return Ok((earlier, late, began));
        };
        earlier.retain(|it| began.reads(&it.place));
        late.retain(|it| began.reads(&it.place));
        if earlier.len() + late.len() == began.earlier.len() {
            Ok((earlier, late, began))
        } else {
            Err(format!("a round or check before {place} is gone"))
        }
    }

    /// What each checker says.
    fn checked(
        &self,
        of: &Check<'_>,
        keeper: &Keeper<'_>,
        (material, before, directions): (&[(String, String)], &[Inventory], &str),
        calls: &Calls<'_>,
    ) -> Result<Result<Vec<Checked>, Held>, String> {
        let roles = of.roles.iter().map(|it| Party::new(it));
        let roles = roles.collect::<Result<Vec<_>, _>>()?;
        let several = Several {
            place: of.place,
            duty: Duty::Check,
            keeper,
            panel: self.panel,
            calls,
        };
        let repairs = RecordRef::of(of.repairs, &write(of.repairs)?);
        let material = Material {
            note: of.note,
            directions,
            repairs: of.repairs,
            changes: self.changes,
            review: material,
            before,
        };
        several.answers(&roles, &|dir, call, runs_on, lost| {
            check(
                &Asked {
                    demands: None,
                    dir,
                    call,
                    runs_on,
                    material: &material,
                    repairs: &repairs,
                    dispute: None,
                    holds: &|session| (calls.holds)(session),
                    ledger: calls.ledger,
                    lost,
                },
                &mut |call, launch, stage| (calls.launch)(call, launch, stage),
            )
        })
    }

    /// Keep what the check of `subject` reads before anybody is asked.
    fn hold(&self, subject: &Subject) -> Result<(), String> {
        let dir = self.records.dir(&subject.place);
        make(&dir)?;
        match load::<Subject>(&dir, SUBJECT, &subject.place)? {
            None => save(&dir, SUBJECT, subject),
            Some(before) if before == *subject => Ok(()),
            Some(_) => Err(format!("{} reads something else already", subject.place)),
        }
    }

    /// Have the repairs of a cycle checked, all of them, by both generic reviewers. No
    /// check of a child's review is taken for one: it knew no condition of the epic.
    ///
    /// # Errors
    /// As [`Self::check`].
    pub fn verify(
        &self,
        subject: &Subject,
        calls: &Calls<'_>,
    ) -> Result<Result<Verified, Stand>, String> {
        self.hold(subject)?;
        let before = past(&self.records.before(Some(&subject.place))?)?;
        let findings: Vec<Findings> = before.into_iter().flat_map(|it| it.findings).collect();
        let repairs = subject.repairs(&findings)?;
        let of = Check {
            place: &subject.place,
            roles: &[GENERIC, PEER],
            repairs: &repairs,
            note: &subject.note(),
            kept: subject.is_kept(),
            leaves: &subject.leaves,
        };
        let outcome = match self.settled(&of, true, calls)? {
            Ok((outcome, _)) => outcome,
            Err(stand) => return Ok(Err(stand)),
        };
        let (repairs, conditions) = subject.judged(&outcome.verdicts)?;
        let done = Verified {
            place: subject.place.clone(),
            revisions: subject.revisions.clone(),
            repairs,
            conditions,
            new: confirmed_new(&outcome.confirmed),
            left: subject.harms(&outcome.verdicts)?,
            noted: outcome.noted,
        };
        save(&self.records.dir(&subject.place), OUTCOME, &done)?;
        Ok(Ok(done))
    }

    /// Have the late work of `subject` checked by the generic reviewer alone.
    ///
    /// # Errors
    /// As [`Self::check`].
    pub fn late(
        &self,
        subject: &Subject,
        calls: &Calls<'_>,
    ) -> Result<Result<LateChecked, Stand>, String> {
        self.hold(subject)?;
        let of = Check {
            place: &subject.place,
            roles: &[GENERIC],
            repairs: &subject.repairs(&[])?,
            note: &subject.note(),
            kept: subject.is_kept(),
            leaves: &subject.leaves,
        };
        let outcome = match self.check(&of, calls)? {
            Ok(outcome) => outcome,
            Err(stand) => return Ok(Err(stand)),
        };
        let mut harms = subject.harms(&outcome.verdicts)?;
        harms.extend((outcome.confirmed.into_iter()).map(|it| subject.late_harm(it)));
        let done = LateChecked {
            place: subject.place.clone(),
            revisions: subject.revisions.clone(),
            prs: subject.prs.clone(),
            harms,
        };
        save(&self.records.dir(&subject.place), OUTCOME, &done)?;
        Ok(Ok(done))
    }
}
