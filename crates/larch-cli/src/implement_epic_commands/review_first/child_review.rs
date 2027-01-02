//! A child's review from its search to its agreement (#9738).
//!
//! Its records alone say what comes next, so whoever calls again, after a restart
//! or a lost owner, goes on where they end and pays for no answer twice. One
//! operation follows the other here: nobody is woken to collect or to sort.

use super::{
    child_inputs::{Inputs, description, rules_since},
    child_panel::{Calls, Round, WHOLE},
    child_requests::{Commits, Request, stands},
};
use crate::{
    implement_epic_commands::{
        account::EpicAccount,
        advancing::SLOW_FILE,
        binding::with_forge,
        epic_driver::log_retry,
        evidence_gate::{demands_at, unconfirmed},
        named_step,
        programs::programs,
        review_cli::ReviewClone,
    },
    review_engine_commands::{
        child_rounds::{Child, folder, keep_checked, keep_claims, keep_gaps},
        confirming::{self, keep_confirmed},
        covering::{Cover, Covered, cover},
        discussing::{Held, Negotiated, Negotiator, SETTLEMENT, Step},
        driving::{Ledger, Out, Retries, counting, keep, text},
        keeping::DESCRIBED,
        repair_check::{self, since},
        searching::{Searched, lines as ended, together},
        sorting::{self, Sorted, Trees},
    },
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    implement_epic::{cost::prices::PriceTable, forge::ChangeState, utc_now},
    review_engine::{
        call::{CallId, Duty},
        claims::Inventory,
        confirmed::{Confirmed, Demands},
        conversation::{ATTEMPTS, Launched, RunsOn},
        left::Gaps,
        material::{Material as CheckMaterial, PrChange, returned},
        panel::{Level, Reviewer, Right},
        record::{RecordRef, write},
        repairs::{Repairs, asked},
        rounds::Next,
        searching::{collect, staged},
        sorting::{Material as SortMaterial, PART_TOKENS, Plan},
        subject::{Assignment, Commit, Digest, Party, Place, Revision},
    },
};
use std::{collections::BTreeMap, fmt::Write as _, fs, path::Path};

/// What the judge of a round was given: the scope, and each file by its digest.
pub const MATERIAL: &str = "sorting-material.txt";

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
        let mut worked = false;
        loop {
            // What every call goes by is there before the call.
            if hands.works {
                self.posted(inputs)?;
            }
            let child = Child::load(&self.dir, &self.place)?;
            let outside = self.outside(&child)?;
            let went = match child.history(|it| it.next(&outside))? {
                Next::Search => self.searched(inputs, hands, said)?,
                Next::Check { round } => self.checked(&child, inputs, round, hands)?,
                Next::Sort { round } => self.sorted(&child, inputs, round, hands)?,
                Next::Settle { round } => {
                    let claims = child.rounds()[usize::from(round) - 1].claims.as_ref();
                    let claims = claims.ok_or("nothing is to be settled")?;
                    let review = self.texts(&child, inputs, (round, round))?;
                    let stood = self.settled(claims, &review, hands, worked)?;
                    if stood.is_some() {
                        return Ok(stood.unwrap_or_else(|| Stand::Asks.into()));
                    }
                    None
                }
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
            worked = hands.works;
        }
    }

    /// What the owner is asked while a job of the review works, by the records.
    ///
    /// # Errors
    /// As [`Self::go`].
    pub(super) fn asks_meanwhile(&self) -> Result<Option<Request>, String> {
        let child = Child::load(&self.dir, &self.place)?;
        let Next::Settle { round } = child.history(|it| it.next(&[]))? else {
            return Ok(None);
        };
        let claims = child.rounds()[usize::from(round) - 1].claims.as_ref();
        let claims = claims.ok_or("nothing is to be settled")?;
        match self.discussed(claims, next_step)? {
            Step::Ask {
                exchange,
                lead: Some(file),
                ..
            } => Request::of_discussion(round, Some(exchange), file).map(Some),
            _ => Ok(None),
        }
    }

    fn searched(&self, inputs: &Inputs, hands: &Hands<'_>, said: &mut Vec<String>) -> Went {
        let ends = self.search(inputs, hands)?;
        let lines = ended(&self.finders, &ends);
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
            assignment: whole()?,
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
            .filter_map(|it| it.claims.clone())
            .collect();
        let descriptions = self.described(inputs, round, true)?;
        let mut note: String = descriptions.into_iter().map(|(_, text)| text).collect();
        note.push_str(&self.told(round)?);
        let directions = if round > 2 { returned() } else { String::new() };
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

    fn sorted(&self, child: &Child, inputs: &Inputs, round: u8, hands: &Hands<'_>) -> Went {
        let claims = child.rounds()[usize::from(round) - 1].claims.as_ref();
        let claims = claims.ok_or("nothing is to be sorted")?;
        let files = self.texts(child, inputs, (round, round))?;
        let spec: Vec<&str> = (files.iter())
            .map(|(name, _)| name.as_str())
            .filter(|name| is_requirement(name))
            .collect();
        let trees: Vec<_> = (claims.revisions.iter())
            .map(|it| (inputs.commits.as_path(), it))
            .collect();
        let trees = Trees::new(&trees)?;
        let judge = self.frontier(Right::Sort)?;
        let root = self.root();
        let keeper = self.keeper(&root);
        let books = Books::of(self)?;
        let (_, _, launch) = hands.calls;
        let asked = sorting::Asked {
            dir: &folder(&self.dir, round),
            conversation: &|assignment| keeper.conversation(&judge, assignment),
            inventory: claims,
            panel: &self.panel,
            runs_on: hands.runs_on,
            holds: &|id| books.account.holds(id),
            ledger: books.ledger(hands.calls),
            material: &SortMaterial {
                scope: &self.scope(FILES)?,
                files: &files,
                spec: &spec,
                known_as: &[],
            },
            lines: &|name| trees.lines(name),
            limit: PART_TOKENS,
            lost: hands.lost,
            restored: None,
            begin: None,
        };
        // A plan that came back from the comments goes by the claims, which didn't.
        keep_claims(&self.dir, claims)?;
        if hands.works {
            // The judge's call goes by the claims and the plan, so they are there first.
            if let Some(plan) = sorting::begin(&asked)? {
                keep_material(asked.dir, asked.material, &plan)?;
            }
            self.posted(inputs)?;
        }
        let sorted = sorting::sort(&asked, launch)?;
        Ok(Some(match sorted {
            Sorted::Done(_) => return Ok(None),
            Sorted::Stopped => Stand::Stopped,
            Sorted::SignedOut(who) => Stand::SignedOut(who),
            Sorted::NotLaunched(why) => Stand::Due(why),
            Sorted::Refused(why) => Stand::Blocked(why),
            Sorted::Uncertain(open) => Stand::Uncertain(open),
        }))
    }

    /// Settle `claims`, `None` once they are. The owner is asked at the same time
    /// as the independent negotiator, so a job that `worked` ends before that call:
    /// the next one makes it once the owner was told.
    fn settled(
        &self,
        claims: &Inventory,
        review: &[(String, String)],
        hands: &Hands<'_>,
        mut worked: bool,
    ) -> Result<Option<Stood>, String> {
        let round = claims.place.round;
        loop {
            let (exchange, lead, others) = match self.discussed(claims, next_step)? {
                Step::Settled(_) => {
                    self.keep_settled(round)?;
                    return Ok(None);
                }
                Step::Choose(file) => {
                    return Ok(Some(Stood {
                        request: Some(Request::of_discussion(round, None, file)?),
                        stand: Stand::Asks,
                    }));
                }
                Step::Ask {
                    exchange,
                    lead,
                    others,
                } => (exchange, lead, others),
            };
            let request = lead
                .map(|file| Request::of_discussion(round, Some(exchange), file))
                .transpose()?;
            if request.is_some() && (worked || others.is_empty()) {
                return Ok(Some(Stood {
                    request,
                    stand: Stand::Asks,
                }));
            }
            for role in &others {
                if let Some(stand) = self.negotiated(claims, role, review, hands)? {
                    return Ok(Some(Stood { request, stand }));
                }
            }
            worked = hands.works;
        }
    }

    fn negotiated(
        &self,
        claims: &Inventory,
        role: &Party,
        review: &[(String, String)],
        hands: &Hands<'_>,
    ) -> Went {
        let assignment = whole()?;
        let root = self.root();
        let conversation = self.keeper(&root).conversation(role, &assignment);
        let own = (hands.runs_on)(self.panel.reviewer(role)?);
        let other = self.panel.substitute(role).map(hands.runs_on);
        let books = Books::of(self)?;
        let (_, _, launch) = hands.calls;
        let holds = |id: &str| books.account.holds(id);
        let mut lost = None;
        loop {
            let ended = self.discussed(claims, |held| {
                held.negotiate(
                    &Negotiator {
                        role,
                        begin: None,
                        conversation: &conversation,
                        assignment: &assignment,
                        runs_on: own.as_ref(),
                        stand_in: other.as_ref().map(Result::as_ref),
                        holds: &holds,
                        ledger: books.ledger(hands.calls),
                        review,
                        lost,
                    },
                    &mut |call, chosen, stage| launch(call, chosen, stage),
                )
            })?;
            return Ok(Some(match ended {
                Negotiated::Answered => return Ok(None),
                Negotiated::Nobody(why) => Stand::NoReviewer(why),
                Negotiated::Stopped => Stand::Stopped,
                Negotiated::SignedOut(who) => Stand::SignedOut(who),
                Negotiated::NotLaunched(why) => Stand::Due(why),
                Negotiated::Refused(why) => Stand::Blocked(why),
                Negotiated::Uncertain(open) => {
                    let counted = hands.lost.iter().find(|it| **it == *open);
                    if counted.is_some() && counted != lost {
                        lost = counted;
                        continue;
                    }
                    Stand::Uncertain(vec![*open])
                }
            }));
        }
    }

    /// Put the positions and the settlement among the round's records, the
    /// settlement last: with it the round is settled.
    fn keep_settled(&self, round: u8) -> Result<(), String> {
        let root = self.root();
        let from = self.keeper(&root).discussion(round);
        let to = folder(&self.dir, round);
        let failed = |error: std::io::Error| format!("{}: {error}", from.display());
        let mut names = Vec::new();
        for entry in fs::read_dir(&from).map_err(failed)? {
            let name = entry.map_err(failed)?.file_name();
            names.extend(
                (name.into_string().ok()).filter(|it| {
                    it.starts_with("positions-") && it.strip_suffix(".json").is_some()
                }),
            );
        }
        names.push(SETTLEMENT.to_owned());
        for name in names {
            let kept = text(&from.join(&name))?;
            let kept = kept.ok_or_else(|| format!("{}: it is gone", from.join(&name).display()))?;
            keep(&to, &name, kept.as_bytes())?;
        }
        Ok(())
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
        confirming::keep_demands(&self.dir, &self.at(round), &demands)?;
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

/// Keep in `dir` the text of a judge's `material` whose digest `plan` has: where a
/// repository moves, its present name goes into both. The text is as the plan's own digest
/// spells it, and one that isn't is not kept.
fn keep_material(dir: &Path, material: &SortMaterial<'_>, plan: &Plan) -> Result<(), String> {
    let mut all = format!("{}\n{:?}\n", material.scope, material.spec);
    for (name, text) in material.files {
        let _ = writeln!(all, "{name} {}", Digest::of(text));
    }
    if Digest::of(&all) != plan.material {
        return Ok(());
    }
    keep(dir, MATERIAL, all.as_bytes())
}

fn whole() -> Result<Assignment, String> {
    Assignment::new(WHOLE)
}

fn next_step(held: &Held<'_>) -> Result<Step, String> {
    held.next()
}

/// The answer, or where its lack leaves the review.
fn over<T>(covered: Covered<T>) -> Result<T, Stand> {
    Err(match covered {
        Covered::Answered { answer, .. } => return Ok(answer),
        Covered::Gap(gap) => Stand::NoReviewer(format!("{}: {}", gap.reviewer, gap.why)),
        Covered::NoReviewer(missed) => Stand::NoReviewer(
            (missed.iter())
                .map(|it| format!("{}: {}", it.call.reviewer, it.why))
                .collect::<Vec<_>>()
                .join("; "),
        ),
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

/// Whether a sentence of the file `name` can show that a claim is false (contract 7).
fn is_requirement(name: &str) -> bool {
    matches!(name, "issue.md" | "epic.md")
}

/// What a judge is told of the texts beside its brief.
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
