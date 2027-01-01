//! A round's discussion on disk (#9554): who is asked what next, each answer
//! frozen as it comes, and the settlement they make.
//!
//! The lead and the independent negotiators are asked at the same time, and
//! none of them waits for another. An answer is a file of its own that no
//! request shows before every other one of its exchange is in. The same
//! records always give the same next step, so a stopped discussion goes on
//! where it was.

use super::driving::{
    Brought, Ended, Launcher, Ledger, Out, Work, answered, drive, is_renewed, keep, load, miss,
    missed, save, text,
};
use super::{
    grand::make,
    keeping::{restored, untaken},
    sorting::Begin,
};
use crate::run_and_debug_commands::review::held_in_turn;
use larch_core::review_engine::{
    asking::{REQUEST, Request, files},
    call::{CallId, Duty},
    claims::Inventory,
    conversation::{ATTEMPTS, Launched, Ran, RunsOn, Silence},
    discussion::{Discussion, Given, Table},
    examined::DESCRIPTIONS,
    position::{EXCHANGES, Positions, PositionsId, StandsFor},
    record::{RecordRef, write},
    searching::staged,
    settled::{Broken, Choices, Settlement},
    subject::{Assignment, Digest, Party},
};
use std::path::{Component, Path, PathBuf};

const DISCUSSION: &str = "discussion.json";
const CHOICES: &str = "choices.json";
/// The folder beside the lead's requests with the texts of the review's material that it
/// has nowhere else: see [`keep_evidence`].
pub const EVIDENCE: &str = "evidence";
const CHOICE_REQUEST: &str = "request-choice-lead.md";
pub const SETTLEMENT: &str = "settlement.json";

/// The discussion that `dir` holds.
pub struct Held<'a> {
    pub(super) dir: &'a Path,
    pub(super) inventory: &'a Inventory,
    pub(super) discussion: Discussion,
}

/// What a discussion needs next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Step {
    /// Everyone named here is asked at the same time.
    Ask {
        exchange: u8,
        /// The lead's request, unless its answer is in.
        lead: Option<PathBuf>,
        /// The other roles whose answer is not in: [`Held::negotiate`] calls
        /// each.
        others: Vec<Party>,
    },
    /// No repair of some items has two supporters: the lead alone chooses, in
    /// answer to this request.
    Choose(PathBuf),
    Settled(Box<Settlement>),
}

/// How an independent negotiator's calls ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Negotiated {
    /// Its positions are in, by itself or by its stand-in.
    Answered,
    /// Neither gave one. Without an independent negotiator there is no review
    /// and no agreement (contract 13).
    Nobody(String),
    /// The next three spend no attempt: the same call again goes on.
    Stopped,
    /// This one, it or its stand-in, has no login.
    SignedOut(Party),
    NotLaunched(String),
    /// The caller lets no call begin, and why.
    Refused(String),
    /// This launch may have run and been paid for, and left no reply.
    Uncertain(Box<Launched>),
}

/// An independent negotiator, and how it is called.
pub struct Negotiator<'a> {
    pub role: &'a Party,
    /// The directory of its conversation.
    pub conversation: &'a Path,
    pub assignment: &'a Assignment,
    /// What it runs on, or why it can't be called.
    pub runs_on: Result<&'a RunsOn, &'a Out>,
    /// The same of its stand-in.
    pub stand_in: Option<Result<&'a RunsOn, &'a Out>>,
    /// As in [`Work::holds`].
    pub holds: &'a dyn Fn(&str) -> Result<bool, String>,
    /// As in [`Work::ledger`].
    pub ledger: Ledger<'a>,
    /// The full material of the review: paths and texts.
    pub review: &'a [(String, String)],
    /// Count this launch, whose end nobody knows, as a failed attempt. It is
    /// one that [`Negotiated::Uncertain`] named.
    pub lost: Option<&'a Launched>,
    /// Asked when a stand-in takes over, for the parts that are left. The caller
    /// asks for the first batch, of every negotiator: see [`Held::owed`].
    pub begin: Option<&'a Begin<'a>>,
}

/// The file with why the stand-in of `role` has taken over.
fn left_file(role: &Party) -> String {
    format!("stand-in-for-{role}.txt")
}

pub(super) fn positions_file(exchange: u8, by: &Party) -> String {
    format!("positions-{exchange}-{by}.json")
}

/// What was `brought` from `stage`: a failed call where `request` was changed there.
fn of_request(mut brought: Brought, stage: &Path, request: &Request) -> Brought {
    if brought.ran == Ran::Answered
        && let Err(why) = unchanged(&stage.join(REQUEST), request)
    {
        // Its kind first, as `Ran::Failed` has it: a log tells no path.
        let why = format!("its request was changed: {why}");
        brought.ran = Ran::Failed { why };
    }
    brought
}

/// Record that nobody answers for a role: `call` gave no answer for `why`, and `how`. Where that is its stand-in, the role gave none before, and may be
/// the first one to do so now.
fn both_out(
    dir: &Path,
    (call, how, why): (&CallId, Silence, &str),
    role: &CallId,
) -> Result<(), String> {
    miss(dir, call, (how, why))?;
    if call.stands_for.is_some() && missed(dir, role)?.is_none() {
        miss(dir, role, (how, "it gave no answer before"))?;
    }
    Ok(())
}

impl<'a> Held<'a> {
    /// Begin `discussion` of `inventory` in `dir`, or go on with it.
    ///
    /// # Errors
    /// The directory holds another one, or can't be read or written.
    pub fn open(
        dir: &'a Path,
        mut discussion: Discussion,
        inventory: &'a Inventory,
    ) -> Result<Self, String> {
        let _held = held_in_turn(dir)?;
        let own = RecordRef::of(inventory, &write(inventory)?);
        if own != discussion.claims {
            return Err("the discussion is of other claims".to_owned());
        }
        if let Some(before) = load::<Discussion>(dir, DISCUSSION, &discussion.place)? {
            // The size of a part stays what it was at the start.
            discussion.part_chars = before.part_chars;
            if before != discussion {
                return Err(format!(
                    "{}: it was begun for other claims or negotiators",
                    dir.join(DISCUSSION).display()
                ));
            }
        } else {
            Table::new(&discussion, inventory, &[])?;
            save(dir, DISCUSSION, &discussion)?;
        }
        Ok(Self {
            dir,
            inventory,
            discussion,
        })
    }

    /// Go on with the discussion of `inventory` that was begun in `dir`.
    ///
    /// # Errors
    /// None was begun, and what [`Self::open`] refuses.
    pub fn again(dir: &'a Path, inventory: &'a Inventory) -> Result<Self, String> {
        let discussion = load::<Discussion>(dir, DISCUSSION, &inventory.place)?;
        let begun =
            discussion.ok_or_else(|| format!("nobody discusses {} yet", inventory.place))?;
        Self::open(dir, begun, inventory)
    }

    /// The positions on disk, exchange by exchange, each role's own before its
    /// stand-in's.
    pub(super) fn given(&self) -> Result<Vec<Given>, String> {
        let stand_in = |role: &Party| {
            let seat = self.discussion.others.iter().find(|it| it.role == *role);
            seat.and_then(|it| it.stand_in.as_ref())
        };
        let parties: Vec<&Party> = (self.discussion.roles())
            .flat_map(|role| std::iter::once(role).chain(stand_in(role)))
            .collect();
        let mut given = Vec::new();
        for exchange in 1..=EXCHANGES {
            for by in &parties {
                let id = PositionsId {
                    place: self.discussion.place.clone(),
                    exchange,
                    by: (*by).clone(),
                };
                let found = load::<Positions>(self.dir, &positions_file(exchange, by), &id)?;
                if let Some(positions) = found {
                    if positions.calls.is_empty() && **by != self.discussion.lead {
                        return Err(format!("{id} name no call that gave them"));
                    }
                    // Its directory is `<review>/discussion-<n>`, as
                    // `Keeper::discussion` has it.
                    let root = self.dir.ancestors().nth(2).unwrap_or(self.dir);
                    if untaken(root, &positions.calls)?.is_some() {
                        continue;
                    }
                    given.push(Given {
                        record: RecordRef::of(&positions, &write(&positions)?),
                        positions,
                    });
                }
            }
        }
        Ok(given)
    }

    /// The exchange that still lacks an answer, `None` when all are in.
    fn exchange(&self, table: &Table<'_>) -> Result<Option<u8>, String> {
        for exchange in 1..=EXCHANGES {
            for role in self.discussion.roles() {
                if !table.owed(role, exchange)?.is_empty() {
                    return Ok(Some(exchange));
                }
            }
        }
        Ok(None)
    }

    /// What is to be done next. The settlement is written once, and a changed
    /// one is refused.
    ///
    /// # Errors
    /// A record that can't be read, or that doesn't fit the others.
    pub fn next(&self) -> Result<Step, String> {
        let _held = held_in_turn(self.dir)?;
        let given = self.given()?;
        let table = Table::new(&self.discussion, self.inventory, &given)?;
        let Some(exchange) = self.exchange(&table)? else {
            let place = &self.discussion.place;
            let choices = load::<Choices>(self.dir, CHOICES, place)?;
            let table = if let Some(choices) = &choices {
                self.grounded(choices)?;
                table.with_choices(RecordRef::of(choices, &write(choices)?), choices)?
            } else if let Some(request) = table.choice_request()? {
                return self.requested(CHOICE_REQUEST, &request).map(Step::Choose);
            } else {
                table
            };
            let before = load::<Settlement>(self.dir, SETTLEMENT, place)?;
            let settled = if let Some(before) = before {
                table.verify(&before)?;
                before
            } else {
                let settled = table.settle()?;
                save(self.dir, SETTLEMENT, &settled)?;
                settled
            };
            return Ok(Step::Settled(Box::new(settled)));
        };
        let owes = |role: &Party| Ok::<_, String>(!table.owed(role, exchange)?.is_empty());
        let lead = &self.discussion.lead;
        let lead = if owes(lead)? {
            let request = lead_request(&table, lead, exchange)?;
            Some(self.requested(&request_file(exchange), &request)?)
        } else {
            None
        };
        let mut others = Vec::new();
        for seat in &self.discussion.others {
            if owes(&seat.role)? {
                others.push(seat.role.clone());
            }
        }
        Ok(Step::Ask {
            exchange,
            lead,
            others,
        })
    }

    /// Where the lead's request in `exchange` is, or that for its choice.
    #[must_use]
    pub fn request(&self, exchange: Option<u8>) -> PathBuf {
        (self.dir).join(exchange.map_or_else(|| CHOICE_REQUEST.to_owned(), request_file))
    }

    /// Write `request` to the lead as `name`, unless it is there.
    pub(super) fn requested(&self, name: &str, request: &Request) -> Result<PathBuf, String> {
        let file = self.dir.join(name);
        // The lead may have read a changed one, so it isn't put right here.
        if text(&file)?.is_some() {
            unchanged(&file, request)?;
        } else {
            keep(self.dir, name, request.text.as_bytes())?;
        }
        Ok(file)
    }

    /// Take the lead's `answer` to [`Step::Choose`]. The same answer again
    /// changes nothing.
    ///
    /// # Errors
    /// As [`Self::lead_answers`].
    pub fn lead_chooses(&self, answer: &str) -> Result<Choices, String> {
        let given = self.given()?;
        let table = Table::new(&self.discussion, self.inventory, &given)?;
        let request = (table.choice_request()?).ok_or("no repair is left to choose")?;
        unchanged(&self.dir.join(CHOICE_REQUEST), &request)?;
        let choices = (table.take_choices(&request, answer)).map_err(|fault| fault.to_string())?;
        self.keep_choices(&choices)?;
        Ok(choices)
    }

    /// Refuse `choices` that rule a repair out by an entry that isn't there.
    fn grounded(&self, choices: &Choices) -> Result<(), String> {
        let evidence = self.dir.join(EVIDENCE);
        (choices.broken()).try_for_each(|one| is_there(&evidence, one))
    }

    /// Keep the lead's `choices`, also those that came back from a comment.
    ///
    /// # Errors
    /// They don't answer the positions here, or others are kept.
    pub fn keep_choices(&self, choices: &Choices) -> Result<(), String> {
        let _held = held_in_turn(self.dir)?;
        self.grounded(choices)?;
        let given = self.given()?;
        let record = RecordRef::of(choices, &write(choices)?);
        Table::new(&self.discussion, self.inventory, &given)?.with_choices(record, choices)?;
        match load::<Choices>(self.dir, CHOICES, &self.discussion.place)? {
            Some(before) if before == *choices => Ok(()),
            Some(_) => Err(format!(
                "{} has already chosen otherwise",
                self.discussion.lead
            )),
            None => save(self.dir, CHOICES, choices),
        }
    }

    /// Take the lead's `answer` in `exchange`. The same answer again changes
    /// nothing.
    ///
    /// # Errors
    /// An answer in another form, to another request, to a request whose file
    /// was changed, or one that differs from the answer on record.
    pub fn lead_answers(&self, exchange: u8, answer: &str) -> Result<(), String> {
        let _held = held_in_turn(self.dir)?;
        let lead = &self.discussion.lead;
        let given = self.given()?;
        let shown = earlier(&given, exchange);
        let table = Table::new(&self.discussion, self.inventory, &shown)?;
        let request = lead_request(&table, lead, exchange)?;
        let file = self.dir.join(request_file(exchange));
        unchanged(&file, &request)?;
        let positions =
            (table.take(&request, (lead, None), answer)).map_err(|fault| fault.to_string())?;
        let before =
            (given.iter()).find(|it| it.positions.exchange == exchange && it.positions.by == *lead);
        match before {
            Some(before) if before.positions == positions => Ok(()),
            Some(_) => Err(format!(
                "{lead} has already answered exchange {exchange} otherwise"
            )),
            None => save(self.dir, &positions_file(exchange, lead), &positions),
        }
    }

    /// Have an independent negotiator answer what it owes, part by part in its
    /// open conversation. Its stand-in goes on where it fails, and answers the
    /// second exchange when it had to answer in the first.
    ///
    /// # Errors
    /// As [`drive`], and a record that can't be read or written.
    pub fn negotiate(
        &self,
        with: &Negotiator<'_>,
        launch: &mut Launcher<'_>,
    ) -> Result<Negotiated, String> {
        let given = self.given()?;
        let table = Table::new(&self.discussion, self.inventory, &given)?;
        let exchange = match self.exchange(&table)? {
            Some(exchange) if !table.owed(with.role, exchange)?.is_empty() => exchange,
            _ => return Ok(Negotiated::Answered),
        };
        let seat = (self.discussion.others.iter())
            .find(|seat| seat.role == *with.role)
            .ok_or_else(|| format!("{} is no independent negotiator here", with.role))?;
        let stand_in = seat.stand_in.as_ref().zip(with.stand_in);
        let shown = earlier(&given, exchange);
        let table = Table::new(&self.discussion, self.inventory, &shown)?;
        // Why its stand-in has taken over, for the rest of the discussion. What
        // the program printed stays in that file: the record is posted.
        let left = left_file(&seat.role);
        let instead = || StandsFor {
            role: seat.role.clone(),
            why: "it gave no answer".to_owned(),
        };
        let requests = table.requests(with.role, exchange)?;
        let own: Vec<CallId> = (requests.iter())
            .map(|it| self.call(exchange, (&seat.role, None), with.assignment, it))
            .collect();
        let mut why = self.taken_over(&seat.role, with.conversation, &shown, &own)?;
        let mut out = why.is_some().then(instead);
        let (mut replaced, mut taken) = (false, Vec::<Positions>::new());
        for (at, request) in requests.iter().enumerate() {
            loop {
                let (by, runs_on) = match (&out, stand_in) {
                    (None, _) => (&seat.role, with.runs_on),
                    (Some(_), Some(stand_in)) => stand_in,
                    (Some(out), None) => {
                        return Ok(Negotiated::Nobody(why.unwrap_or_else(|| out.why.clone())));
                    }
                };
                let stands_for = out.as_ref().map(|it| &it.role);
                let call_of =
                    |request| self.call(exchange, (by, stands_for), with.assignment, request);
                let call = call_of(request);
                if let Some(begin) = with.begin.filter(|_| std::mem::take(&mut replaced)) {
                    let left: Vec<CallId> = requests[at..].iter().map(call_of).collect();
                    if let Some(why) = begin(&left)? {
                        return Ok(Negotiated::Refused(why));
                    }
                }
                let bound = Digest::of(&request.text);
                let work = Work {
                    dir: with.conversation,
                    call: &call,
                    runs_on,
                    bound: bound.as_str(),
                    files: &|launch, refused| files(request, with.review, launch, refused),
                    read: &|reply| {
                        let by = &reply.of.call;
                        let stands_for = by.stands_for.is_some().then(instead);
                        let mut positions =
                            table.take(request, (&by.reviewer, stands_for), &reply.answer)?;
                        positions.calls = vec![by.clone()];
                        Ok(positions)
                    },
                    lost: with.lost,
                    holds: with.holds,
                    ledger: with.ledger,
                    most: ATTEMPTS,
                    restored: &|of| self.part(with.conversation, &of.call, (request, &shown)),
                };
                let ended = drive(&work, &mut |call, chosen, stage| {
                    let brought = launch(call, chosen, stage)?;
                    Ok(of_request(brought, stage, request))
                })?;
                let how = ended.silence().map_or(Silence::Out, |(how, _)| how);
                match ended {
                    Ended::Answered(positions) => {
                        taken.push(positions);
                        break;
                    }
                    // Without a stand-in nobody takes over: the role may be back.
                    Ended::Failed(gone)
                    | Ended::Refused(gone)
                    | Ended::Out(Out::Unavailable(gone))
                        if out.is_none() && stand_in.is_some() =>
                    {
                        miss(with.conversation, &call, (how, &gone))?;
                        keep(self.dir, &left, gone.as_bytes())?;
                        (why, out, replaced) = (Some(gone), Some(instead()), true);
                    }
                    Ended::Failed(why)
                    | Ended::Refused(why)
                    | Ended::Out(Out::Unavailable(why)) => {
                        both_out(with.conversation, (&call, how, &why), &own[at])?;
                        return Ok(Negotiated::Nobody(why));
                    }
                    Ended::Stopped => return Ok(Negotiated::Stopped),
                    Ended::SignedOut | Ended::Out(Out::SignedOut) => {
                        return Ok(Negotiated::SignedOut(by.clone()));
                    }
                    Ended::NotLaunched(why) => return Ok(Negotiated::NotLaunched(why)),
                    Ended::Uncertain(open) => return Ok(Negotiated::Uncertain(open)),
                }
            }
        }
        self.keep_parts(exchange, taken)?;
        Ok(Negotiated::Answered)
    }

    /// The calls that `role` still owes an answer to now, by whoever has its part,
    /// in its conversation in the directory `conversation`.
    ///
    /// # Errors
    /// A record that can't be read.
    pub fn owed(
        &self,
        role: &Party,
        conversation: &Path,
        assignment: &Assignment,
    ) -> Result<Vec<CallId>, String> {
        let given = self.given()?;
        let table = Table::new(&self.discussion, self.inventory, &given)?;
        let exchange = match self.exchange(&table)? {
            Some(exchange) if !table.owed(role, exchange)?.is_empty() => exchange,
            _ => return Ok(Vec::new()),
        };
        let shown = earlier(&given, exchange);
        let table = Table::new(&self.discussion, self.inventory, &shown)?;
        let requests = table.requests(role, exchange)?;
        let own: Vec<CallId> = (requests.iter())
            .map(|it| self.call(exchange, (role, None), assignment, it))
            .collect();
        let gone = (self.taken_over(role, conversation, &shown, &own)?).is_some();
        let mut seats = self.discussion.others.iter();
        let stand_in = seats.find(|it| it.role == *role);
        let stand_in = stand_in.and_then(|seat| seat.stand_in.as_ref());
        let who = stand_in
            .filter(|_| gone)
            .map_or((role, None), |stand_in| (stand_in, Some(role)));
        let mut owed = Vec::new();
        for request in &requests {
            let call = self.call(exchange, who, assignment, request);
            if !answered(conversation, &call)? {
                owed.push(call);
            }
        }
        Ok(owed)
    }

    /// Why the stand-in of `role` has its part of the discussion, `None` while it
    /// has not. With new attempts the role is asked first again for `own`, its calls.
    fn taken_over(
        &self,
        role: &Party,
        conversation: &Path,
        shown: &[Given],
        own: &[CallId],
    ) -> Result<Option<String>, String> {
        for call in own {
            if is_renewed(conversation, call)? {
                return Ok(None);
            }
        }
        let why = text(&self.dir.join(left_file(role)))?;
        let before = || "it gave no answer".to_owned();
        Ok(why.or_else(|| stood_in(shown, role).then(before)))
    }

    /// The first attempt of `by`, itself or for another, at `request`.
    fn call(
        &self,
        exchange: u8,
        (by, stands_for): (&Party, Option<&Party>),
        assignment: &Assignment,
        request: &Request,
    ) -> CallId {
        CallId {
            place: self.discussion.place.clone(),
            reviewer: by.clone(),
            stands_for: stands_for.cloned(),
            assignment: assignment.clone(),
            duty: if exchange == 1 {
                Duty::Position
            } else {
                Duty::Discuss
            },
            part: request.part,
            attempt: 1,
        }
    }

    /// What `call` answered to `request`, out of the positions that came back
    /// from a comment.
    fn part(
        &self,
        conversation: &Path,
        call: &CallId,
        (request, shown): (&Request, &[Given]),
    ) -> Result<Option<Positions>, String> {
        let Some(mut positions) = restored::<Positions>(conversation, call)? else {
            return Ok(None);
        };
        (positions.items).retain(|one| request.items.contains(&one.item));
        let shown: Vec<_> = shown.iter().map(|it| it.record.clone()).collect();
        if positions.claims != self.discussion.claims
            || positions.shown.iter().any(|one| !shown.contains(one))
            || positions.items.len() != request.items.len()
        {
            return Err(format!("{call} answered another request"));
        }
        positions.calls = vec![call.clone()];
        Ok(Some(positions))
    }

    /// Keep the positions of every part at once, one record for each author.
    fn keep_parts(&self, exchange: u8, taken: Vec<Positions>) -> Result<(), String> {
        let _held = held_in_turn(self.dir)?;
        let mut records: Vec<Positions> = Vec::new();
        for positions in taken {
            match records.iter_mut().find(|it| it.by == positions.by) {
                Some(record) => {
                    record.calls.extend(positions.calls);
                    record.items.extend(positions.items);
                }
                None => records.push(positions),
            }
        }
        for record in records {
            save(self.dir, &positions_file(exchange, &record.by), &record)?;
        }
        Ok(())
    }
}

/// What everyone asked in `exchange` was shown: nothing of that exchange.
fn earlier(given: &[Given], exchange: u8) -> Vec<Given> {
    let before = given.iter().filter(|it| it.positions.exchange < exchange);
    before.cloned().collect()
}

/// Whether `given` has positions of a stand-in of `role`. Restored, they alone
/// say so.
fn stood_in(given: &[Given], role: &Party) -> bool {
    given.iter().any(|it| {
        let stands_for = it.positions.stands_for.as_ref();
        stands_for.is_some_and(|it| it.role == *role)
    })
}

fn request_file(exchange: u8) -> String {
    format!("request-{exchange}-lead.md")
}

/// Keep below `dir` what the lead reads of `material` beside its requests: the
/// architecture files and what each PR says of itself.
///
/// # Errors
/// One that can't be written.
pub fn keep_evidence(dir: &Path, material: &[(String, String)]) -> Result<(), String> {
    let is_for_lead = |name: &str| name.starts_with(&staged("")) || name.starts_with(DESCRIPTIONS);
    for (name, own) in material.iter().filter(|(name, _)| is_for_lead(name)) {
        let path = dir.join(EVIDENCE).join(name);
        if text(&path)?.as_ref() == Some(own) {
            continue;
        }
        let (folder, name) = (path.parent().unwrap_or(dir), path.file_name());
        make(folder)?;
        keep(
            folder,
            &name.unwrap_or_default().to_string_lossy(),
            own.as_bytes(),
        )?;
    }
    Ok(())
}

/// Refuse `broken` where the architecture files in `evidence` have no such line.
fn is_there(evidence: &Path, broken: &Broken) -> Result<(), String> {
    let file = Path::new(&broken.file);
    let is_below = file
        .components()
        .all(|it| matches!(it, Component::Normal(_)));
    let found = if is_below {
        text(&evidence.join(staged(&broken.file)))?
    } else {
        None
    };
    let line = found
        .as_ref()
        .and_then(|it| it.lines().nth(broken.line - 1));
    if line.is_some_and(|it| !it.trim().is_empty()) {
        return Ok(());
    }
    Err(format!(
        "{}:{} is no entry of an architecture file below `{EVIDENCE}/{}`",
        broken.file,
        broken.line,
        staged("")
    ))
}

/// The one request to the lead in `exchange`.
fn lead_request(table: &Table<'_>, lead: &Party, exchange: u8) -> Result<Request, String> {
    let requests = table.requests(lead, exchange)?;
    (requests.into_iter().next())
        .ok_or_else(|| format!("{lead} is asked for nothing in exchange {exchange}"))
}

/// Refuse the file of a request that no longer holds it: its answer would be
/// about other items or alternatives than the records have.
pub(super) fn unchanged(file: &Path, request: &Request) -> Result<(), String> {
    if text(file)?.is_some_and(|text| text == request.text) {
        Ok(())
    } else {
        Err(format!(
            "{}: it is not the request that was made. Remove it, and have the new one read before it is answered",
            file.display()
        ))
    }
}
