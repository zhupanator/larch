//! A child's review from its search to its agreement (#9738).
//!
//! Its records alone say what comes next, so whoever calls again, after a restart
//! or a lost owner, goes on where they end and pays for no answer twice. One
//! operation follows the other here: nobody is woken to collect or to sort.

use super::{
    child_inputs::{Described, Inputs, Stays, by_name, description, lost, rules_since},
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
        programs::programs,
        review_cli::ReviewClone,
    },
    review_engine_commands::{
        child_rounds::{Child, folder, keep_checked, keep_claims, keep_gaps},
        confirming::{self, keep_confirmed},
        covering::{Cover, Covered, cover},
        driving::{Ledger, Out, Retries, counting, keep, text},
        keeping::DESCRIBED,
        repair_check::{self, since},
        searching::{Searched, lines as ended, nobody, together},
        settling::{self, PLAN, Settled, Trees},
    },
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    implement_epic::{cost::prices::PriceTable, forge::ChangeState, utc_now},
    redact_issue_text_outbound,
    review_engine::{
        call::{CallId, Duty},
        claims::{Inventory, Sorting},
        confirmed::{Confirmed, Demands},
        conversation::{ATTEMPTS, Launched, RunsOn},
        left::{Cause, Gaps},
        material::{Material as CheckMaterial, PrChange, returned},
        panel::{Level, Reviewer, Right},
        record::{RecordRef, write},
        repairs::{Answer, Repairs, asked},
        rounds::{Next, ROUNDS, Round as Records},
        searching::{collect, staged},
        settling::Material as Settling,
        subject::{Assignment, Commit, Digest, Party, Place, Revision},
    },
};
use std::{collections::BTreeMap, fmt::Write as _, path::Path};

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
                Next::Check { round } => self.checked(&child, inputs, round, hands)?,
                Next::Settle { round } => self.settled(&child, inputs, round, (hands, said))?,
                Next::Repair { round, due } => {
                    return Ok(Stood {
                        request: Some(self.wanted(&child, round, due)?),
                        stand: Stand::Asks,
                    });
                }
                Next::Agree { round } if self.kept_last(&child, inputs, round)? => None,
                Next::Agree { round } => Some(self.agreed(&child, inputs, round, hands)?),
            };
            if let Some(stand) = went {
                return Ok(stand.into());
            }
        }
    }

    fn searched(&self, inputs: &Inputs, hands: &Hands<'_>, said: &mut Vec<String>) -> Went {
        let ends = self.search(inputs, hands)?;
        let lines = ended(&self.finders(inputs)?, &ends);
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
        let (answers, gaps) = match found {
            Searched::Done { answers, gaps, .. } => (answers, gaps),
            Searched::NoReviewer(_) => {
                return Ok(Some(Stand::NoReviewer(
                    "no independent reviewer answered".to_owned(),
                )));
            }
            Searched::NotLaunched(why) => return Ok(Some(Stand::Due(why))),
            Searched::Stopped => return Ok(Some(Stand::Stopped)),
            Searched::SignedOut(who) => return Ok(Some(Stand::SignedOut(who))),
            Searched::Uncertain(open) => return Ok(Some(Stand::Uncertain(open))),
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
        keep_claims(&self.dir, &claims)?;
        Ok(None)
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
            let told = self.described(child, inputs, (of, of == judged))?;
            let told = told.into_iter();
            files.extend(told.map(|(name, text)| (format!("round-{of}/{name}"), text)));
            let changes = Self::changed(child, inputs, of)?;
            add_rules(&mut files, inputs, &changes)?;
            for (number, change) in (1..).zip(changes) {
                files.push((format!("round-{of}/own-{number}.patch"), change.own));
            }
        }
        Ok(files)
    }

    /// Keep what the PRs say of themselves after a repair that nobody reads any more, as
    /// for a check: what other repairs have there stays. False where nothing is new.
    fn kept_last(&self, child: &Child, inputs: &Inputs, round: u8) -> Result<bool, String> {
        let pushed = child
            .rounds()
            .last()
            .is_some_and(|it| !it.repairs.is_empty());
        let file = folder(&self.dir, round).join(DESCRIBED);
        if round != ROUNDS || !pushed || text(&file)?.is_some() {
            return Ok(false);
        }
        self.described(child, inputs, (round + 1, true))?;
        Ok(true)
    }

    /// The title and description of each PR as they stood when the check of round
    /// `round` began: a repair can change them too. They are among the review's records,
    /// whose digests go with them to another machine: there the PRs are read again.
    ///
    /// # Errors
    /// One that `is_judged` now and that nobody has as it was. Of an earlier round it is
    /// left out. And one that lost what an earlier check read there as a repair.
    fn described(
        &self,
        child: &Child,
        inputs: &Inputs,
        (round, is_judged): (u8, bool),
    ) -> Result<Vec<(String, String)>, String> {
        // Beside the repairs that open the round: its own folder says that it was read.
        let dir = folder(&self.dir, round - 1);
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", dir.display());
        let known: Option<BTreeMap<String, Described>> = text(&dir.join(DESCRIBED))?
            .map(|it| serde_json::from_str(&it))
            .transpose()
            .map_err(|error| failed(&error))?;
        if known.is_none() && (!is_judged || folder(&self.dir, round).is_dir()) {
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
            let was = was.map(Described::digest);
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
            if known.is_none() {
                let stays = staying((&self.dir, child, inputs), (round, number), &told)?;
                let digest = Digest::of(&told);
                let read = if stays.is_empty() {
                    Described::Whole(digest)
                } else {
                    Described::Staying { digest, stays }
                };
                now.insert(pr.clone(), read);
            }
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
    fn frontier(&self, right: Right) -> Result<Party, String> {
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

    fn checked(&self, child: &Child, inputs: &Inputs, round: u8, hands: &Hands<'_>) -> Went {
        let repairs = repairs_before(child, round)?;
        let changes = Self::changed(child, inputs, round)?;
        let mut review = self.texts(child, inputs, (round - 1, round))?;
        add_rules(&mut review, inputs, &changes)?;
        let before: Vec<Inventory> = (child.rounds().iter())
            .filter_map(Records::as_settled)
            .collect();
        let descriptions = self.described(child, inputs, (round, true))?;
        let mut directions = if round > 2 { returned() } else { String::new() };
        for (number, change) in (1..).zip(&inputs.fixed.changes) {
            let name = format!("pr-{number}.md");
            let text = descriptions.iter().find(|it| it.0 == name);
            if let (Some(pr), Some((_, text))) = (&change.pr, text) {
                directions.push_str(&loosened((&self.dir, child), (round, pr), text)?);
            }
        }
        let mut note: String = descriptions.into_iter().map(|(_, text)| text).collect();
        note.push_str(&self.told(round)?);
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
        let covered = cover(&call, &with, &mut |call, runs_on| {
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
                        holds: &holds,
                        ledger: books.ledger(hands.calls),
                        lost,
                        demands: demands.as_ref(),
                    },
                    &mut |call, chosen, stage| launch(call, chosen, stage),
                )
            })
        })?;
        match over(covered) {
            Ok(checked) => {
                self.keeper(&root).keep(&checked)?;
                keep_checked(&self.dir, &checked)?;
                Ok(None)
            }
            Err(stand) => Ok(Some(stand)),
        }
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

/// What has to stay in `told`, the text of the PR `number` as the check of round `round`
/// reads it: what stayed until now, and what it got for the findings that the round's
/// pushes repair without a change of the code.
fn staying(
    (dir, child, inputs): (&Path, &Child, &Inputs),
    (round, number): (u8, u32),
    told: &str,
) -> Result<Vec<Stays>, String> {
    let change = &inputs.fixed.changes[number as usize - 1];
    let pr = change.pr.as_deref().unwrap_or_default();
    let pushes = &child.rounds()[usize::from(round) - 2].repairs;
    let mut stays = Vec::new();
    let before = if round > 2 {
        let dir = folder(dir, round - 2);
        let read: BTreeMap<String, Described> = by_name(&dir.join(DESCRIBED))?;
        let read = read
            .get(pr)
            .ok_or_else(|| format!("{}: it lacks {pr}", dir.join(DESCRIBED).display()))?;
        for it in read.stays() {
            let (is_anew, of) = it.anew(pushes);
            if !is_anew && let Some(why) = lost(pr, it, (&dir, told))? {
                return Err(why);
            }
            // Of lines that repaired several findings the others keep what is left: the
            // check is told of the rest, as `loosened` says.
            let it = it.part(told, true);
            if !of.is_empty() && !it.lines.is_empty() {
                stays.push(Stays { of, ..it });
            }
        }
        text(&dir.join(format!("pr-{number}.md")))?.filter(|it| Digest::of(it) == *read.digest())
    } else {
        inputs.first_text(number)?
    };
    let commits = Commits::of(&inputs.commits)?;
    let mut of = Vec::new();
    for push in pushes {
        let mut heads = push.repairs.revisions.iter();
        let head = heads.find(|it| it.of == pr).map(|it| it.head.as_str());
        let is_own =
            |commit: &str| head.is_some_and(|head| head == commit || commits.goes_on(commit, head));
        for (due, answer) in push.repairs.due.iter().zip(&push.repairs.answers) {
            if let (Cause::Item(_), Answer::Fixed(fix)) = (&due.cause, answer)
                && is_own(fix.commit.as_str())
                && commits.is_empty(&fix.commit)?
            {
                of.push(due.cause.clone());
            }
        }
    }
    // Where nobody has the text of before, all of it stays.
    let before = before.unwrap_or_default();
    let has = |line: &str| before.lines().any(|it| it.trim() == line);
    let lines = told.lines().map(str::trim);
    let words: Vec<String> = lines
        .filter(|it| !it.is_empty() && !has(it))
        .map(str::to_owned)
        .collect();
    if !of.is_empty() && !words.is_empty() {
        let mut all = inputs.fixed.changes.iter();
        // What looks like a secret keeps a record from being posted.
        let in_one = all.all(|it| it.project == change.project)
            && words
                .iter()
                .all(|it| redact_issue_text_outbound(it).is_ok_and(|said| said == *it));
        stays.push(Stays::new(of, words, in_one));
    }
    Ok(stays)
}

/// What the check of round `round` is told where `text` of `pr` lost lines that repaired
/// one finding that is repaired anew and another that isn't: it may be open again.
fn loosened(
    (dir, child): (&Path, &Child),
    (round, pr): (u8, &str),
    text: &str,
) -> Result<String, String> {
    let mut told = String::new();
    if round < 3 {
        return Ok(told);
    }
    let dir = folder(dir, round - 2);
    let read: BTreeMap<String, Described> = by_name(&dir.join(DESCRIBED))?;
    let pushes = &child.rounds()[usize::from(round) - 2].repairs;
    for it in read.get(pr).map_or(&[][..], Described::stays) {
        let (is_anew, of) = it.anew(pushes);
        let gone = it.part(text, false);
        if !is_anew || of.is_empty() || gone.lines.is_empty() {
            continue;
        }
        let of: Vec<String> = of.iter().map(ToString::to_string).collect();
        let _ = write!(
            told,
            "\nThe description of {pr} lost {} of the lines that repaired {} too. If that repair no longer holds, raise the defect again.\n",
            gone.lines.len(),
            of.join(", ")
        );
    }
    Ok(told)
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

/// Whether a sentence of the file `name` can show that a claim is false (contract 7).
fn is_requirement(name: &str) -> bool {
    matches!(name, "issue.md" | "epic.md")
}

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
