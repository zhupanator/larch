//! A child's review from its search to its agreement (#9738).
//!
//! Its records alone say what comes next, so whoever calls again, after a restart
//! or a lost owner, goes on where they end and pays for no answer twice. One
//! operation follows the other here: nobody is woken to collect or to sort.

use super::{
    child_inputs::{Inputs, description, rules_since},
    child_panel::{Calls, Round},
    child_requests::{Commits, Request, stands},
};
use crate::{
    implement_epic_commands::{
        account::EpicAccount,
        advancing::SLOW_FILE,
        binding::with_forge,
        epic_driver::{log_once, log_retry},
        evidence_gate::{demands_at, unconfirmed},
        named_step,
        programs::{handed_on, programs},
        review_cli::ReviewClone,
    },
    review_engine_commands::{
        child_rounds::{Child, folder, keep_checked, keep_claims, keep_gaps},
        confirming::{self, keep_confirmed},
        covering::{Cover, Covered, cover},
        driving::{Ledger, Out, Retries, counting, keep, text},
        keeping::DESCRIBED,
        repair_check::{self, since},
        searching::{Ends, Searched, lines as ended, nobody, together},
        settling::{self, PLAN, Settled, Trees},
    },
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    implement_epic::{
        cost::prices::PriceTable, forge::ChangeState, staging::listed_lines, utc_now,
    },
    review_engine::{
        call::{CallId, Duty},
        checked::{Checked, DISPUTED, Dispute},
        claims::{Inventory, Sorting},
        confirmed::{Confirmed, Demands},
        conversation::{ATTEMPTS, Launched, RunsOn},
        division::{Division, File, Scope},
        evidence::Findings,
        left::{Gap, Gaps},
        material::{Material as CheckMaterial, Origin, PrChange, of_child, of_repairs, revisions},
        panel::{Level, Reviewer, Right},
        record::{RecordRef, write},
        repairs::{Repairs, asked},
        rounds::{LAST_SEARCH, Next, ROUNDS, Round as Records},
        searching::{KNOWN, collect, collect_late, informed, staged},
        settling::Material as Settling,
        subject::{Assignment, Commit, Digest, Party, Place, Revision},
    },
};
use std::{collections::BTreeMap, thread};

/// With what the review goes on.
pub(super) struct Hands<'a> {
    /// What a reviewer runs on, or why it can't be called.
    pub runs_on: &'a (dyn Fn(&Reviewer) -> Result<RunsOn, Out> + Sync),
    pub calls: Calls<'a>,
    /// The launches to count as failed attempts.
    pub lost: &'a [Launched],
    /// Whether the PRs are as they were reviewed, so that the answers count.
    pub counts: bool,
    /// Whether this makes calls, and doesn't only read what is on record.
    pub works: bool,
}

/// Where the review stands when it can't go on by itself.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Stand {
    /// A call is due, and why it wasn't made.
    Due(String),
    Stopped,
    SignedOut(Party),
    /// These launches may have run and been paid for, and left no reply.
    Uncertain(Vec<Launched>),
    /// No independent reviewer answered, and why. The review's job waits for one.
    NoReviewer(String),
    /// Every answer to a work was refused, also after new attempts: the question for
    /// the operator, who wasn't asked yet.
    Refused(String),
    /// What a reviewer has on record can't be read, and why.
    Unread(String),
    /// A change of the review has no PR yet, or its PR isn't what was reviewed.
    Unopened,
    /// The owner's answer alone is missing.
    Asks,
    /// The review ended, and this holds the agreement.
    Blocked(String),
    Agreed(u8),
}

/// [`Stand`], and what the owner is asked meanwhile.
pub(super) struct Stood {
    pub request: Option<Request>,
    pub stand: Stand,
}

impl Stand {
    /// This one, where another call of the same operation ended as `other`. All that
    /// nobody knows is told together, and an outage, which is waited for, last.
    fn beside(self, other: Self) -> Self {
        match (self, other) {
            (Self::Uncertain(mut all), Self::Uncertain(more)) => {
                all.extend(more);
                Self::Uncertain(all)
            }
            (own, Self::Uncertain(all)) => {
                drop(own);
                Self::Uncertain(all)
            }
            (Self::NoReviewer(_), other) => other,
            (own, _) => own,
        }
    }
}

/// The searches of one round.
pub(super) struct Searches {
    pub finders: Vec<(Party, Assignment)>,
    pub division: Division,
    pub revisions: Vec<Revision>,
}

impl From<Stand> for Stood {
    fn from(stand: Stand) -> Self {
        Self {
            request: None,
            stand,
        }
    }
}

/// What one operation came to: `None` when the next one follows.
type Went = Result<Option<Stand>, String>;
/// The check of a round's repairs, to be made once.
type Checks<'a> = dyn Fn() -> Result<Covered<Checked>, String> + 'a;

/// Who runs the calls, and at what prices.
pub(super) struct Books<'r> {
    pub account: EpicAccount,
    key: String,
    run: String,
    prices: PriceTable,
    retries: Box<Retries<'r>>,
}

impl<'r> Books<'r> {
    pub(super) fn of(round: &Round<'r>) -> Result<Self, String> {
        let (of, step) = (round.run, round.step);
        let run = (round.run.dir.file_name()).map(|it| it.to_string_lossy().into_owned());
        Ok(Self {
            account: EpicAccount::of(round.run)?,
            key: round.run.session().1,
            run: run.unwrap_or_default(),
            prices: PriceTable::shipped_panel()?,
            retries: Box::new(move |call, why| log_retry(of, step, (call, why))),
        })
    }

    pub(super) fn ledger<'b>(&'b self, (admit, leave, _): Calls<'b>) -> Ledger<'b> {
        Ledger {
            session: &self.key,
            run: &self.run,
            prices: &self.prices,
            now: &utc_now,
            admit,
            leave,
            retries: &*self.retries,
        }
    }
}

impl Round<'_> {
    pub(super) fn at(&self, round: u8) -> Place {
        Place {
            round,
            ..self.place.clone()
        }
    }

    /// Go on from the records until a call, the owner or the end stops it. `said`
    /// gets a line for each finder.
    ///
    /// # Errors
    /// A record that can't be read or written, or doesn't follow from the others.
    pub(super) fn go(
        &self,
        inputs: &Inputs,
        hands: &Hands<'_>,
        said: &mut Vec<String>,
    ) -> Result<Stood, String> {
        loop {
            // What every call goes by is there before the call.
            if hands.works {
                self.posted(inputs)?;
            }
            let child = Child::load(&self.dir, &self.place)?;
            self.replayed(&child)?;
            let outside = self.outside(&child)?;
            if hands.works {
                self.log_settled(&child)?;
            }
            let went = match child.history(|it| it.next(&outside))? {
                Next::Search => self.searched(inputs, hands, said)?,
                Next::Check { round } => self.checked(&child, inputs, round, (hands, said))?,
                Next::Settle { round } => self.settled(&child, inputs, round, (hands, said))?,
                Next::Repair { round, due } => {
                    return Ok(Stood {
                        request: Some(self.wanted(&child, round, due)?),
                        stand: Stand::Asks,
                    });
                }
                Next::Agree { round } => Some(self.agreed(&child, inputs, round, hands)?),
            };
            if let Some(stand) = went {
                return Ok(stand.into());
            }
        }
    }

    /// Who searches in the first round, and how each search ended.
    pub(super) fn first_searches(
        &self,
        inputs: &Inputs,
        hands: &Hands<'_>,
    ) -> Result<(Vec<(Party, Assignment)>, Ends), String> {
        let mut first = Searches {
            finders: self.finders(inputs)?,
            division: inputs.fixed.division.clone(),
            revisions: inputs.fixed.revisions(),
        };
        let last = match inputs.fixed.division.informed()? {
            Some(_) => first.finders.pop(),
            None => None,
        };
        let mut texts = inputs.texts()?;
        let mut scope = self.scope(WHOLE_FILES)?;
        let mut ends = self.search((&self.place, &first), (&scope, &texts), hands)?;
        let Some(last) = last else {
            return Ok((first.finders, ends));
        };
        // It comes when nobody else has anything to say any more.
        let answers: Option<Vec<_>> = (ends.iter())
            .filter(|it| !matches!(it, Ok(Covered::Gap(_))))
            .map(|it| match it {
                Ok(Covered::Answered { answer, .. }) => Some(answer),
                _ => None,
            })
            .collect();
        let mut finders = first.finders.clone();
        if let Some(answers) = answers {
            let (told, known) = informed(&answers)?;
            scope = [scope, told].join("\n\n");
            texts[0].push((KNOWN.to_owned(), known));
            first.finders = vec![last.clone()];
            ends.extend(self.search((&self.place, &first), (&scope, &texts), hands)?);
            finders.push(last);
        }
        Ok((finders, ends))
    }

    fn searched(&self, inputs: &Inputs, hands: &Hands<'_>, said: &mut Vec<String>) -> Went {
        let (finders, ends) = self.first_searches(inputs, hands)?;
        let lines = ended(&finders, &ends);
        let found = match together(ends) {
            Ok(found) => found,
            // The line of its reviewer has the reason.
            Err(why) => {
                said.extend(lines);
                return Ok(Some(Stand::Unread(why)));
            }
        };
        let done = matches!(found, Searched::Done { .. } | Searched::NoReviewer(_));
        if done || hands.works {
            said.extend(lines);
        }
        let (answers, gaps) = match found_by(found) {
            Ok(found) => found,
            Err(stand) => return Ok(Some(stand)),
        };
        let place = self.place.clone();
        if !gaps.is_empty() {
            keep_gaps(&self.dir, &Gaps { place, gaps })?;
        }
        // The claims name each PR.
        if !hands.counts || inputs.fixed.changes.iter().any(|it| it.pr.is_none()) {
            return Ok(Some(Stand::Unopened));
        }
        let revisions = inputs.fixed.revisions();
        let claims = collect((&self.place, &revisions), &answers, Vec::new(), &[])?;
        self.log_search(1, &inputs.fixed.division, &answers);
        keep_claims(&self.dir, &claims)?;
        Ok(None)
    }

    /// Put in the step's log how the search of round `round` was divided, and how much it
    /// found.
    fn log_search(&self, round: u8, division: &Division, answers: &[Findings]) {
        let found: usize = answers.iter().map(|it| it.findings.len()).sum();
        let line = format!(
            "search {round}: {} changed lines, parts {}, searches {}, findings {found}",
            division.lines,
            division.parts.len().max(1),
            answers.len()
        );
        self.tell_log(&line);
    }

    /// Put a figure in the step's log, once. The review doesn't wait for one.
    fn tell_log(&self, line: &str) {
        if let Err(why) = log_once(self.run, self.step, line) {
            eprintln!("{}: the log lacks `{line}`: {why}", self.step);
        }
    }

    /// The whole material of round `round`, by the paths beside a brief: what the
    /// first round read, and of each later one what was asked, what changed, and what
    /// the PRs' descriptions said then. The round `judged` is the one that works.
    fn texts(
        &self,
        child: &Child,
        inputs: &Inputs,
        (round, judged): (u8, u8),
    ) -> Result<Vec<(String, String)>, String> {
        let [mut files, rules] = inputs.texts()?;
        files.extend((rules.into_iter()).map(|(path, text)| (staged(&path), text)));
        for of in 2..=round {
            let repairs = repairs_before(child, of)?;
            files.push((format!("round-{of}/asked.md"), asked(&repairs.due)));
            files.push((format!("round-{of}/answers.md"), repairs.text()));
            let told = self.described(inputs, of, of == judged)?.into_iter();
            files.extend(told.map(|(name, text)| (format!("round-{of}/{name}"), text)));
            let changes = Self::changed(child, inputs, of)?;
            add_rules(&mut files, inputs, &changes)?;
            for (number, change) in (1..).zip(changes) {
                files.push((format!("round-{of}/own-{number}.patch"), change.own));
            }
        }
        Ok(files)
    }

    /// The title and description of each PR as they stood when the check of round
    /// `round` began: a repair can change them too. They are among the review's records,
    /// whose digests go with them to another machine: there the PRs are read again.
    ///
    /// # Errors
    /// One that `is_judged` now and that nobody has as it was. Of an earlier round it is
    /// left out.
    fn described(
        &self,
        inputs: &Inputs,
        round: u8,
        is_judged: bool,
    ) -> Result<Vec<(String, String)>, String> {
        // Beside the repairs that open the round: its own folder says that it was read.
        let dir = folder(&self.dir, round - 1);
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", dir.display());
        let known: Option<BTreeMap<String, Digest>> = text(&dir.join(DESCRIBED))?
            .map(|it| serde_json::from_str(&it))
            .transpose()
            .map_err(|error| failed(&error))?;
        if known.is_none() && is_judged && folder(&self.dir, round).is_dir() {
            return Err(failed(&format!(
                "{DESCRIBED} is gone, so nobody can tell what round {round} read of its PRs"
            )));
        }
        let mut all = Vec::new();
        let mut now = BTreeMap::new();
        for (number, change) in (1..).zip(&inputs.fixed.changes) {
            let Some(pr) = &change.pr else {
                continue;
            };
            let name = format!("pr-{number}.md");
            let was = known.as_ref().and_then(|it| it.get(pr));
            let is_same = |it: &String| was.is_none_or(|was| Digest::of(it) == *was);
            let kept = text(&dir.join(&name))?.filter(|_| was.is_some());
            let told = if let Some(told) = kept.filter(is_same) {
                told
            } else {
                let read = with_forge(&self.run.epic(), async |forge, _| {
                    let now = forge.read_change(pr).await;
                    now.map_err(|error| format!("cannot read {pr}: {error}"))
                })?;
                let told = description(&read.title, &read.description);
                if !is_same(&told) {
                    if is_judged {
                        return Err(format!(
                            "{pr}: round {round} was begun with another title or description, which this machine doesn't have. Give the PR those again, or go on where the round was begun"
                        ));
                    }
                    continue;
                }
                keep(&dir, &name, told.as_bytes())?;
                told
            };
            now.insert(pr.clone(), Digest::of(&told));
            all.push((name, told));
        }
        if known.is_none() {
            let now = serde_json::to_string_pretty(&now).map_err(|error| failed(&error))?;
            keep(&dir, DESCRIBED, format!("{now}\n").as_bytes())?;
        }
        Ok(all)
    }

    /// What changed of each PR for the check of round `round`.
    fn changed(child: &Child, inputs: &Inputs, round: u8) -> Result<Vec<PrChange>, String> {
        let before = &child.rounds()[usize::from(round) - 2];
        let read = stands(before, 0).ok_or("nobody reviewed anything")?;
        let runner = programs();
        let clone = ReviewClone::new(&inputs.commits, &runner);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        runtime.block_on(async {
            let mut all = Vec::new();
            for now in &repairs_before(child, round)?.revisions {
                let of = |it: &&Revision| it.of == now.of;
                let read = read.iter().find(of);
                let read = read.ok_or_else(|| format!("nobody reviewed {}", now.of))?;
                let mut pushes: Vec<Commit> = Vec::new();
                for push in &before.repairs {
                    let head = push.repairs.revisions.iter().find(of).map(|it| &it.head);
                    if let Some(head) = head
                        && pushes.last().unwrap_or(&read.head) != head
                    {
                        pushes.push(head.clone());
                    }
                }
                all.push(since(&clone, (read, now), &pushes).await?);
            }
            Ok(all)
        })
    }

    /// The frontier reviewer that has the right to `duty`.
    pub(super) fn frontier(&self, right: Right) -> Result<Party, String> {
        let own = (self.panel.reviewers().iter()).find(|one| {
            let role = &one.role;
            role.level == Level::Child && role.may(right) && role.covers.is_none()
        });
        let own = own.ok_or_else(|| format!("the panel has nobody to {}", right.as_str()))?;
        Party::new(own.role.id)
    }

    /// The first attempt of the frontier reviewer at `duty` in round `round`.
    fn call(&self, round: u8, duty: Duty) -> Result<CallId, String> {
        Ok(CallId {
            place: self.at(round),
            reviewer: self.frontier(Right::Check)?,
            stands_for: None,
            assignment: Assignment::whole(),
            duty,
            part: 1,
            attempt: 1,
        })
    }

    /// What the check of round `round` is told beside the PRs' descriptions, as its first
    /// call had it: the step's note, and the jobs that CI showed to be slow.
    fn told(&self, round: u8) -> Result<String, String> {
        let name = format!("note-{round}.md");
        if let Some(told) = text(&self.dir.join(&name))? {
            return Ok(told);
        }
        let mut told = String::new();
        let table = self.run.table()?;
        let note = &named_step(&table, self.step)?.note;
        if !note.trim().is_empty() {
            told = format!("\n\nThe step's note in the epic's plan: {note}\n");
        }
        let slow = text(&self.dir.join(SLOW_FILE))?.unwrap_or_default();
        if !slow.is_empty() {
            told.push_str("\n\nWhat CI showed to be slow, with seconds now and before:\n");
            told.push_str(&slow);
        }
        keep(&self.dir, &name, told.as_bytes())?;
        Ok(told)
    }

    /// Have the repairs of the round before checked and, in the second round, what changed
    /// since the first searched at the same time. Where the owner disputes the check, the
    /// same reviewer looks at that once more.
    fn checked(
        &self,
        child: &Child,
        inputs: &Inputs,
        round: u8,
        (hands, said): (&Hands<'_>, &mut Vec<String>),
    ) -> Went {
        let records = child.rounds().get(usize::from(round) - 1);
        let dispute = records.and_then(|it| it.dispute.as_ref());
        let first = records.and_then(|it| it.checked.as_ref());
        if hands.works
            && let Some(why) = child.history(|it| it.opened(ROUNDS))
        {
            self.tell_log(&format!("third check, since {why}"));
        }
        let repairs = repairs_before(child, round)?;
        let changes = Self::changed(child, inputs, round)?;
        let mut review = self.texts(child, inputs, (round - 1, round))?;
        add_rules(&mut review, inputs, &changes)?;
        let before: Vec<Inventory> = (child.rounds()[..usize::from(round) - 1].iter())
            .filter_map(Records::as_settled)
            .collect();
        let descriptions = self.described(inputs, round, true)?;
        let mut note: String = descriptions.iter().map(|(_, text)| text.as_str()).collect();
        note.push_str(&self.told(round)?);
        let mut directions = of_child(round);
        if let Some(dispute) = dispute {
            directions.push_str(Dispute::directions());
            review.push((DISPUTED.to_owned(), dispute.facts()));
        }
        let disputed = dispute
            .map(|it| Ok::<_, String>(RecordRef::of(it, &write(it)?)))
            .transpose()?;
        let call = self.call(round, Duty::Check)?;
        let root = self.root();
        let dir = self
            .keeper(&root)
            .conversation(&call.reviewer, &call.assignment);
        let books = Books::of(self)?;
        let holds = |id: &str| books.account.holds(id);
        let (_, _, launch) = hands.calls;
        let demands = demands_at(self.run, self.step, &repairs.revisions);
        if let Some(demands) = demands.as_ref().filter(|_| hands.works) {
            confirming::keep_demands(&self.dir, &self.at(round), demands)?;
        }
        let with = Cover {
            dir: &dir,
            panel: &self.panel,
            runs_on: hands.runs_on,
            takes_part: &[],
            attempts: [ATTEMPTS; 2],
        };
        let check = || {
            cover(&call, &with, &mut |call, runs_on| {
                counting(hands.lost, |lost| {
                    repair_check::check(
                        &repair_check::Asked {
                            dir: &dir,
                            call,
                            runs_on,
                            material: &CheckMaterial {
                                note: &note,
                                directions: &directions,
                                repairs,
                                changes: &changes,
                                review: &review,
                                before: &before,
                            },
                            repairs: &RecordRef::of(repairs, &write(repairs)?),
                            dispute: disputed
                                .as_ref()
                                .zip(first)
                                .map(|(it, of)| (it, of.call.part)),
                            holds: &holds,
                            ledger: books.ledger(hands.calls),
                            lost,
                            demands: demands.as_ref(),
                        },
                        &mut |call, chosen, stage| launch(call, chosen, stage),
                    )
                })
            })
        };
        if round > LAST_SEARCH || dispute.is_some() {
            let checked = match over(check()?) {
                Ok(checked) => checked,
                Err(stand) => return Ok(Some(stand)),
            };
            self.keeper(&root).keep(&checked)?;
            let stands = match (dispute, first) {
                (Some(dispute), Some(first)) => first.after(dispute, &checked)?,
                _ => checked,
            };
            keep_checked(&self.dir, &stands)?;
            return Ok(None);
        }
        let mut files = descriptions;
        files.extend(review.iter().filter(|(name, _)| is_ground(name)).cloned());
        self.checked_and_searched(
            (inputs, round),
            (repairs, &changes, &before),
            (files, &check),
            (hands, said),
        )
    }

    /// The second round: `check` the repairs and, at the same time, search the `changes`
    /// since the first round, with `files` beside what is known of them.
    fn checked_and_searched(
        &self,
        (inputs, round): (&Inputs, u8),
        (repairs, changes, before): (&Repairs, &[PrChange], &[Inventory]),
        (mut files, check): (Vec<(String, String)>, &Checks<'_>),
        (hands, said): (&Hands<'_>, &mut Vec<String>),
    ) -> Went {
        let root = self.root();
        let changes = Self::alone(inputs, changes)?;
        let late = self.late(inputs, &changes)?;
        files.extend(of_repairs(repairs, &changes, before));
        let [_, mut rules] = inputs.texts()?;
        rules.extend(rules_since(inputs, &changes)?);
        let texts = [files, rules];
        let told = self.scope(SINCE_FILES)?;
        let at = self.at(round);
        let (checked, ends) = thread::scope(|scope| {
            let search = || self.search((&at, &late), (&told, &texts), hands);
            let ends = scope.spawn(handed_on(search));
            (
                check(),
                ends.join()
                    .unwrap_or_else(|_| Err("the search of the changes failed".to_owned())),
            )
        });
        let (checked, ends) = (checked?, ends?);
        let lines = ended(&late.finders, &ends);
        let found = together(ends)?;
        if hands.works || matches!(found, Searched::Done { .. }) {
            said.extend(lines);
        }
        let (checked, found) = match (over(checked), found_by(found)) {
            (Ok(checked), Ok((found, _))) => (checked, found),
            (Err(one), Err(other)) => return Ok(Some(one.beside(other))),
            (Err(stand), _) | (_, Err(stand)) => return Ok(Some(stand)),
        };
        self.keeper(&root).keep(&checked)?;
        keep_checked(&self.dir, &checked)?;
        self.log_search(round, &late.division, &found);
        keep_claims(&self.dir, &collect_late(&checked, &found, before)?)?;
        Ok(None)
    }

    /// `changes` with no more in the patch of each than the PR's own work: what its merges
    /// took from the target stays out, also in a file that both changed.
    fn alone(inputs: &Inputs, changes: &[PrChange]) -> Result<Vec<PrChange>, String> {
        let runner = programs();
        let clone = ReviewClone::new(&inputs.commits, &runner);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        let mut all = changes.to_vec();
        for one in &mut all {
            if let Some(from) = runtime.block_on(merged_since(&clone, one))? {
                let own = clone.diff(&from, one.now.head.as_str(), &[], false);
                one.own = String::from_utf8_lossy(&runtime.block_on(own)?).into_owned();
            }
        }
        Ok(all)
    }

    /// Who searches `changes`, what changed since the first round, and in which parts.
    fn late(&self, inputs: &Inputs, changes: &[PrChange]) -> Result<Searches, String> {
        let runner = programs();
        let clone = ReviewClone::new(&inputs.commits, &runner);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        let mut sizes = Vec::new();
        for (number, one) in (1..).zip(changes) {
            let from = runtime.block_on(merged_since(&clone, one))?;
            let from = from.unwrap_or_else(|| one.reviewed.head.to_string());
            let list = runtime.block_on(clone.diff(&from, one.now.head.as_str(), &[], true))?;
            for (path, lines) in listed_lines(&list)? {
                let path = String::from_utf8_lossy(path).into_owned();
                // What the target alone changed is no part of the change.
                let is_own =
                    |(origin, of): &(Origin, String)| *of == path && *origin != Origin::Target;
                if one.files.iter().any(is_own) {
                    sizes.push((
                        File {
                            change: number,
                            path,
                        },
                        lines,
                    ));
                }
            }
        }
        let division = Division::of(sizes);
        let finder = self.frontier(Right::Check)?;
        let all = division.assignments(Scope::Since)?;
        Ok(Searches {
            finders: all.into_iter().map(|it| (finder.clone(), it)).collect(),
            division,
            revisions: revisions(changes),
        })
    }

    /// Ask `then` something with what the claims of round `round` are settled by: the
    /// texts beside the brief, and what tells the lines of a reviewed file.
    pub(super) fn with_ground<T>(
        &self,
        child: &Child,
        inputs: &Inputs,
        claims: &Inventory,
        then: impl FnOnce(&Settling<'_>, &settling::Lines<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let round = claims.place.round;
        let files = self.texts(child, inputs, (round, round))?;
        let spec: Vec<&str> = (files.iter())
            .map(|(name, _)| name.as_str())
            .filter(|name| is_requirement(name))
            .collect();
        let trees: Vec<_> = (claims.revisions.iter())
            .map(|it| (inputs.commits.as_path(), it))
            .collect();
        let trees = Trees::new(&trees)?;
        let material = Settling {
            scope: &self.scope(FILES)?,
            files: &files,
            spec: &spec,
            known_as: &[],
            closed: &[],
        };
        then(&material, &|name| trees.lines(name))
    }

    /// Hold that each settled round is what its answers give: nobody else can write that
    /// nothing is to be repaired.
    fn replayed(&self, child: &Child) -> Result<(), String> {
        let root = self.root();
        let keeper = self.keeper(&root);
        for round in child.rounds() {
            let Some(claims) = &round.claims else {
                continue;
            };
            let dir = folder(&self.dir, claims.place.round);
            // With claims and no settlement the round isn't settled yet.
            let was_asked = claims.claims.is_empty() && dir.join(PLAN).is_file();
            if round.settlement.is_some() || was_asked {
                settling::again(&keeper, &dir, &claims.place)?;
            }
        }
        Ok(())
    }

    /// Log how each settled round was settled, once: also one without a claim, and one
    /// after which the command was stopped.
    pub(super) fn log_settled(&self, child: &Child) -> Result<(), String> {
        for round in child.rounds() {
            let claims = round.claims.as_ref();
            let Some(claims) = claims.filter(|it| it.sorting != Sorting::Pending) else {
                continue;
            };
            if !claims.claims.is_empty() && round.settlement.is_none() {
                continue;
            }
            let line = settling::line(claims, round.settlement.as_ref());
            // The log itself names the step, and rewords a "round <n>" by protocol 2's kinds.
            let line = format!("review {}: {line}", claims.place.round);
            log_once(self.run, self.step, &line)?;
        }
        Ok(())
    }

    /// Have the claims of round `round` settled, what the owner contests included. Its
    /// owner has no voice in it.
    fn settled(
        &self,
        child: &Child,
        inputs: &Inputs,
        round: u8,
        (hands, said): (&Hands<'_>, &mut Vec<String>),
    ) -> Went {
        let claims = child.rounds()[usize::from(round) - 1].claims.as_ref();
        let claims = claims.ok_or("nothing is to be settled")?;
        let undecided = Inventory {
            sorting: Sorting::Pending,
            ..claims.clone()
        };
        let root = self.root();
        let books = Books::of(self)?;
        let (_, _, launch) = hands.calls;
        let ended = self.with_ground(child, inputs, claims, |material, lines| {
            settling::settle(
                &settling::Asked {
                    dir: &folder(&self.dir, round),
                    keeper: &self.keeper(&root),
                    inventory: &undecided,
                    earlier: &[],
                    panel: &self.panel,
                    runs_on: hands.runs_on,
                    holds: &|id| books.account.holds(id),
                    ledger: books.ledger(hands.calls),
                    material,
                    lines,
                    lost: hands.lost,
                    begin: &|_| {
                        if hands.works {
                            // The calls go by the claims and the plan, so they are posted.
                            self.posted(inputs)?;
                        }
                        Ok(None)
                    },
                },
                launch,
            )
        })?;
        Ok(Some(match ended {
            Settled::Done(held) => {
                if hands.works {
                    said.push(format!("{}: {}", held.settlement.place, held.line()));
                }
                return Ok(None);
            }
            Settled::Nobody(missed) => Stand::NoReviewer(nobody(&missed)),
            Settled::Stopped => Stand::Stopped,
            Settled::SignedOut(who) => Stand::SignedOut(who),
            Settled::NotLaunched(why) => Stand::Due(why),
            Settled::Refused(why) => Stand::Blocked(why),
            Settled::Uncertain(open) => Stand::Uncertain(open),
        }))
    }

    /// The review ended in round `round`: have the reviewer confirm the demanded
    /// checks, where that is still open.
    fn agreed(
        &self,
        child: &Child,
        inputs: &Inputs,
        round: u8,
        hands: &Hands<'_>,
    ) -> Result<Stand, String> {
        if let Some(why) = self.unpushed(child, inputs)? {
            return Ok(Stand::Blocked(why));
        }
        let table = self.run.table()?;
        let step = named_step(&table, self.step)?;
        let open = with_forge(&self.run.epic(), async |forge, _| {
            unconfirmed(forge, self.run, step).await
        })?;
        let demands = match open {
            Ok(Some(demands)) => demands,
            Ok(None) => return Ok(Stand::Agreed(round)),
            Err(why) => return Ok(Stand::Blocked(why)),
        };
        let call = self.call(round, Duty::Confirm)?;
        let root = self.root();
        let dir = self
            .keeper(&root)
            .conversation(&call.reviewer, &call.assignment);
        let mut ended = None;
        for duty in [Duty::Search, Duty::Check] {
            let before = CallId {
                duty,
                ..call.clone()
            };
            ended = ended.or(confirming::joined(&dir, &before, &demands)?);
        }
        if let Some(confirmed) = ended {
            return self.confirmed(round, &demands, &confirmed);
        }
        let books = Books::of(self)?;
        let holds = |id: &str| books.account.holds(id);
        let (_, _, launch) = hands.calls;
        let with = Cover {
            dir: &dir,
            panel: &self.panel,
            runs_on: hands.runs_on,
            takes_part: &[],
            attempts: [ATTEMPTS; 2],
        };
        let covered = cover(&call, &with, &mut |call, runs_on| {
            counting(hands.lost, |lost| {
                confirming::confirm(
                    &confirming::Asked {
                        dir: &dir,
                        call,
                        runs_on,
                        lost,
                        demands: &demands,
                        ledger: books.ledger(hands.calls),
                        holds: &holds,
                    },
                    &mut |call, chosen, stage| launch(call, chosen, stage),
                )
            })
        })?;
        match over(covered) {
            Ok(confirmed) => self.confirmed(round, &demands, &confirmed),
            Err(stand) => Ok(stand),
        }
    }

    /// Which reviewed commit isn't on its PR yet: a repair is checked while its owner
    /// still runs what goes before its push.
    fn unpushed(&self, child: &Child, inputs: &Inputs) -> Result<Option<String>, String> {
        let stand = child.history(|it| it.revisions().map(<[Revision]>::to_vec));
        let commits = Commits::of(&inputs.commits)?;
        with_forge(&self.run.epic(), async |forge, _| {
            for it in stand.iter().flatten() {
                let now = forge.read_change(&it.of).await;
                let now = now.map_err(|error| format!("cannot read {}: {error}", it.of))?;
                if now.state == ChangeState::Open && commits.goes_on(&now.head, it.head.as_str()) {
                    return Ok(Some(format!(
                        "{} is at {}, and the review ended at {}, which goes on from it: push that",
                        it.of, now.head, it.head
                    )));
                }
            }
            Ok(None)
        })
    }

    /// Keep the reviewer's word on the demanded checks, and what it leads to.
    fn confirmed(
        &self,
        round: u8,
        demands: &Demands,
        confirmed: &Confirmed,
    ) -> Result<Stand, String> {
        let root = self.root();
        self.keeper(&root).keep(confirmed)?;
        keep_confirmed(&self.dir, confirmed)?;
        let opens = confirming::confirmed(&self.dir, &self.at(round), demands);
        Ok(opens.map_or_else(Stand::Blocked, |()| Stand::Agreed(round)))
    }
}

/// What git makes of the head read last and the target's commit now, where the two changed
/// one file: what differs from that is the PR's own. `None` where the head itself serves.
async fn merged_since(
    clone: &ReviewClone<'_>,
    change: &PrChange,
) -> Result<Option<String>, String> {
    if !(change.files.iter()).any(|(origin, _)| *origin == Origin::Both) {
        return Ok(None);
    }
    let (head, base) = (&change.reviewed.head, &change.now.base);
    let (made, _) = clone.merged(head.as_str(), base.as_str()).await?;
    Ok(Some(made))
}

/// The answers and the gaps of searches, or where they leave the review.
fn found_by(found: Searched) -> Result<(Vec<Findings>, Vec<Gap>), Stand> {
    Err(match found {
        Searched::Done { answers, gaps, .. } => return Ok((answers, gaps)),
        Searched::NoReviewer(_) => Stand::NoReviewer("no independent reviewer answered".to_owned()),
        Searched::NotLaunched(why) => Stand::Due(why),
        Searched::Stopped => Stand::Stopped,
        Searched::SignedOut(who) => Stand::SignedOut(who),
        Searched::Uncertain(open) => Stand::Uncertain(open),
    })
}

/// The answer, or where its lack leaves the review.
fn over<T>(covered: Covered<T>) -> Result<T, Stand> {
    Err(match covered {
        Covered::Answered { answer, .. } => return Ok(answer),
        Covered::Gap(gap) => Stand::NoReviewer(format!("{}: {}", gap.reviewer, gap.why)),
        Covered::NoReviewer(missed) => Stand::NoReviewer(nobody(&missed)),
        Covered::SignedOut(who) => Stand::SignedOut(who),
        Covered::Stopped => Stand::Stopped,
        Covered::NotLaunched(why) => Stand::Due(why),
        Covered::Uncertain(open) => Stand::Uncertain(vec![*open]),
    })
}

/// The repairs that opened round `round`.
pub(super) fn repairs_before(child: &Child, round: u8) -> Result<&Repairs, String> {
    let before = usize::from(round).checked_sub(2);
    let before = before.and_then(|it| child.rounds().get(it)?.repairs.last());
    (before.map(|it| &it.repairs)).ok_or_else(|| format!("no repair opened round {round}"))
}

/// Add to `files` the rule files above what `changes` touched that they lack.
fn add_rules(
    files: &mut Vec<(String, String)>,
    inputs: &Inputs,
    changes: &[PrChange],
) -> Result<(), String> {
    for (path, text) in rules_since(inputs, changes)? {
        let name = staged(&path);
        if files.iter().all(|(known, _)| *known != name) {
            files.push((name, text));
        }
    }
    Ok(())
}

/// Whether the file `name` of the first round has what the change must meet or fit, and
/// not the change as it was then.
fn is_ground(name: &str) -> bool {
    let is_old = ["pr-", "diff-", "round-"];
    !is_old.iter().any(|it| name.starts_with(it)) && !name.starts_with("rules/")
}

/// Whether a sentence of the file `name` can show that a claim is false (contract 7).
fn is_requirement(name: &str) -> bool {
    matches!(name, "issue.md" | "epic.md")
}

/// What a reviewer of the first round is told of the texts beside its brief.
const WHOLE_FILES: &str = "Each `pr-<n>.md` is the description of a change and `diff-<n>.patch` the whole change, in the order below. Where the changes go by different rules, every rule file is below the `change-<n>/` of the change that goes by it.";

/// What the one that searches what changed since is told of them.
const SINCE_FILES: &str = "This change was reviewed once as a whole. You search only what changed since. `own-<n>.patch` is that, for each change in the order below, and `resolution-<n>.patch`, where it exists, how a merge in it differs from what git makes of it. `target-<n>.patch` came from the target branch alone: it is no part of what you search. `revisions.md` has the commits. `settled.md` is what was to be repaired, `answers.md` what the author did about it, and `pr-<n>.md` the description of each change as it is now. `raised.md` has every claim that was raised before, and what became of it. Another reviewer judges at this moment whether each repair does what was asked. Where the changes go by different rules, every rule file is below the `change-<n>/` of the change that goes by it.";

/// What who settles the claims is told of the texts beside its brief.
const FILES: &str = "The rules are below `rules/`: where they differ, each change has its own in `rules/change-<n>/`. Each `pr-<n>.md` is the description of a change and `diff-<n>.patch` the whole change as it was first reviewed. Of a later round, `round-<n>/` has what was asked to be repaired, the answers, what the repairs changed, and in its own `pr-<n>.md` each description as it was then: the last one counts.";

#[cfg(test)]
mod requirement_tests {
    use super::is_requirement;

    #[test]
    fn a_quote_counts_from_the_issue_and_the_epic_alone() {
        assert!(["issue.md", "epic.md"].into_iter().all(is_requirement));
        let others = ["issue-1.md", "issues", "rules/AGENTS.md", "pr-1.md"];
        assert!(!others.into_iter().any(is_requirement));
    }
}
