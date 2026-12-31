//! A round's discussion on disk (#9554): who is asked what next, each answer
//! frozen as it comes, and the settlement they make.
//!
//! The lead and the independent negotiators are asked at the same time, and
//! none of them waits for another. An answer is a file of its own that no
//! request shows before every other one of its exchange is in. The same
//! records always give the same next step, so a stopped discussion goes on
//! where it was.

use super::driving::{Brought, Ended, Work, drive, load, save, text};
use crate::{
    implement_epic_commands::round_files::write_durable,
    run_and_debug_commands::review::held_in_turn,
};
use larch_core::review_engine::{
    asking::{REQUEST, Request, files},
    call::{CallId, Duty},
    claims::Inventory,
    conversation::{Launch, Ran, RunsOn},
    discussion::{Discussion, Given, Table},
    position::{EXCHANGES, Positions, PositionsId, StandsFor},
    record::{RecordRef, write},
    settled::Settlement,
    subject::{Assignment, Digest, Party},
};
use std::path::{Path, PathBuf};

const DISCUSSION: &str = "discussion.json";
const SETTLEMENT: &str = "settlement.json";

/// The discussion that `dir` holds.
pub struct Held<'a> {
    dir: &'a Path,
    inventory: &'a Inventory,
    discussion: Discussion,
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
    Stopped,
    /// This call may have run and been paid for, and left no reply.
    Uncertain(Box<CallId>),
}

/// An independent negotiator, and how it is called.
pub struct Negotiator<'a> {
    pub role: &'a Party,
    /// The directory of its conversation.
    pub conversation: &'a Path,
    pub assignment: &'a Assignment,
    pub runs_on: &'a RunsOn,
    /// What its stand-in runs on.
    pub stand_in: Option<&'a RunsOn>,
    /// The full material of the review: paths and texts.
    pub review: &'a [(String, String)],
    /// Count a call whose end nobody knows as a failed attempt.
    pub lost_counts: bool,
}

/// Runs one call, by whom it is, in the directory of its files.
pub type Launcher<'a> = dyn FnMut(&CallId, &Launch, &Path) -> Result<Brought, String> + 'a;

fn positions_file(exchange: u8, by: &Party) -> String {
    format!("positions-{exchange}-{by}.json")
}

impl<'a> Held<'a> {
    /// Begin `discussion` of `inventory` in `dir`, or go on with it.
    ///
    /// # Errors
    /// The directory holds another one, or can't be read or written.
    pub fn open(
        dir: &'a Path,
        discussion: Discussion,
        inventory: &'a Inventory,
    ) -> Result<Self, String> {
        let _held = held_in_turn(dir)?;
        let own = RecordRef::of(inventory, &write(inventory)?);
        if own != discussion.claims {
            return Err("the discussion is of other claims".to_owned());
        }
        let discussion = match load::<Discussion>(dir, DISCUSSION, &discussion.place)? {
            // The size of a part stays what it was at the start.
            Some(before) => {
                let asked = Discussion {
                    part_chars: before.part_chars,
                    ..discussion
                };
                if before != asked {
                    return Err(format!(
                        "{}: it was begun for other claims or negotiators",
                        dir.join(DISCUSSION).display()
                    ));
                }
                before
            }
            None => {
                Table::new(&discussion, inventory, &[])?;
                save(dir, DISCUSSION, &discussion)?;
                discussion
            }
        };
        Ok(Self {
            dir,
            inventory,
            discussion,
        })
    }

    /// The positions on disk, exchange by exchange, each role's own before its
    /// stand-in's.
    fn given(&self) -> Result<Vec<Given>, String> {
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
            let settled = match load::<Settlement>(self.dir, SETTLEMENT, place)? {
                Some(before) => {
                    table.verify(&before)?;
                    before
                }
                None => {
                    let settled = table.settle()?;
                    save(self.dir, SETTLEMENT, &settled)?;
                    settled
                }
            };
            return Ok(Step::Settled(Box::new(settled)));
        };
        let owes = |role: &Party| Ok::<_, String>(!table.owed(role, exchange)?.is_empty());
        let lead = &self.discussion.lead;
        let lead = if owes(lead)? {
            let request = lead_request(&table, lead, exchange)?;
            let name = request_file(exchange);
            write_durable(self.dir, &name, request.text.as_bytes(), None)?;
            Some(self.dir.join(name))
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
        let Some(exchange) = self.exchange(&table)? else {
            return Ok(Negotiated::Answered);
        };
        if table.owed(with.role, exchange)?.is_empty() {
            return Ok(Negotiated::Answered);
        }
        let seat = (self.discussion.others.iter())
            .find(|seat| seat.role == *with.role)
            .ok_or_else(|| format!("{} is no independent negotiator here", with.role))?;
        let stand_in = seat.stand_in.as_ref().zip(with.stand_in);
        let shown = earlier(&given, exchange);
        let table = Table::new(&self.discussion, self.inventory, &shown)?;
        let mut out: Option<StandsFor> = (shown.iter())
            .filter_map(|it| it.positions.stands_for.as_ref())
            .find(|it| it.role == seat.role)
            .cloned();
        let mut taken: Vec<Positions> = Vec::new();
        for request in table.requests(with.role, exchange)? {
            loop {
                let (by, runs_on) = match (&out, stand_in) {
                    (None, _) => (&seat.role, with.runs_on),
                    (Some(_), Some(stand_in)) => stand_in,
                    (Some(out), None) => return Ok(Negotiated::Nobody(out.why.clone())),
                };
                let call = CallId {
                    place: self.discussion.place.clone(),
                    reviewer: by.clone(),
                    stands_for: out.as_ref().map(|it| it.role.clone()),
                    assignment: with.assignment.clone(),
                    duty: if exchange == 1 {
                        Duty::Position
                    } else {
                        Duty::Discuss
                    },
                    part: request.part,
                    attempt: 1,
                };
                let bound = Digest::of(&request.text);
                let work = Work {
                    dir: with.conversation,
                    call: &call,
                    runs_on,
                    bound: bound.as_str(),
                    files: &|launch, refused| files(&request, with.review, launch, refused),
                    read: &|reply| table.take(&request, (by, out.clone()), &reply.answer),
                    lost_counts: with.lost_counts,
                };
                let ended = drive(&work, &mut |chosen, stage| {
                    let brought = launch(&call, chosen, stage)?;
                    Ok(match unchanged(&stage.join(REQUEST), &request) {
                        Ok(()) => brought,
                        Err(why) => Brought {
                            ran: Ran::Failed { why },
                            ..brought
                        },
                    })
                })?;
                match ended {
                    Ended::Answered(positions) => {
                        taken.push(positions);
                        break;
                    }
                    Ended::Failed(why) if out.is_none() => {
                        out = Some(StandsFor {
                            role: seat.role.clone(),
                            why,
                        });
                    }
                    Ended::Failed(why) => return Ok(Negotiated::Nobody(why)),
                    Ended::Stopped => return Ok(Negotiated::Stopped),
                    Ended::Uncertain(call) => return Ok(Negotiated::Uncertain(call)),
                }
            }
        }
        let _held = held_in_turn(self.dir)?;
        let mut records: Vec<Positions> = Vec::new();
        for positions in taken {
            match records.iter_mut().find(|it| it.by == positions.by) {
                Some(record) => record.items.extend(positions.items),
                None => records.push(positions),
            }
        }
        for record in records {
            save(self.dir, &positions_file(exchange, &record.by), &record)?;
        }
        Ok(Negotiated::Answered)
    }
}

/// What everyone asked in `exchange` was shown: nothing of that exchange.
fn earlier(given: &[Given], exchange: u8) -> Vec<Given> {
    let before = given.iter().filter(|it| it.positions.exchange < exchange);
    before.cloned().collect()
}

fn request_file(exchange: u8) -> String {
    format!("request-{exchange}-lead.md")
}

/// The one request to the lead in `exchange`.
fn lead_request(table: &Table<'_>, lead: &Party, exchange: u8) -> Result<Request, String> {
    let requests = table.requests(lead, exchange)?;
    (requests.into_iter().next())
        .ok_or_else(|| format!("{lead} is asked for nothing in exchange {exchange}"))
}

/// Refuse the file of a request that no longer holds it: its answer would be
/// about other items or alternatives than the records have.
fn unchanged(file: &Path, request: &Request) -> Result<(), String> {
    if text(file)?.is_some_and(|text| text == request.text) {
        Ok(())
    } else {
        Err(format!(
            "{}: it is not the request that was made",
            file.display()
        ))
    }
}
