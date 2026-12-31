//! One reviewer's check of a round's repairs (#9830): what it reads, its call
//! in the reviewer's open conversation, and its answer.
//!
//! Each step is on disk before the next one: the choice, the launch, the reply
//! and the conversation with what the call used. The same check asked for again
//! goes on where a stopped one ended. It launches no call that has a reply, and
//! none that may have run until its caller counts that one as lost.

use crate::{
    implement_epic_commands::{review_cli::ReviewClone, round_files::write_durable},
    run_and_debug_commands::review::held,
};
use larch_adapters::vendor_reviewers::PanelCallResult;
use larch_core::{
    ObjectId, RepositoryRead as _, Revision as GitRevision,
    implement_epic::staging::listed_paths,
    review_engine::{
        call::{CallId, Duty},
        checked::{Checked, read_answer},
        conversation::{
            ATTEMPTS, Charge, Conversation, ConversationId, End, Launch, Next, Ran, Reply, RunsOn,
            Spent, State,
        },
        material::{Material, Origin, PrChange, Push, files, revisions},
        record::{Record, RecordRef, read, write},
        subject::{Commit, Revision, Unit},
    },
    reviewer_panel::Outcome,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// A conversation's file in its reviewer's directory.
pub const CONVERSATION: &str = "conversation.json";
const REPLY: &str = "reply.json";
/// The files a call reads, in its directory.
const STAGE: &str = "stage";

/// What is to be checked, by whom and where.
pub struct Asked<'a> {
    /// The directory of the reviewer's conversation.
    pub dir: &'a Path,
    /// The check's first attempt.
    pub call: &'a CallId,
    pub runs_on: &'a RunsOn,
    pub material: &'a Material<'a>,
    /// The record of the material's repairs.
    pub repairs: &'a RecordRef,
    /// Count a call whose end nobody knows as a failed attempt.
    pub lost_counts: bool,
}

/// How a check ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ended {
    Answered(Box<Checked>),
    /// Every attempt failed: why the last one did.
    Failed(String),
    Stopped,
    /// This call may have run and been paid for, and left no reply.
    Uncertain(Box<CallId>),
}

/// What a launched call brought.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Brought {
    pub ran: Ran,
    pub answer: String,
    pub session: Option<String>,
    pub spent: Spent,
}

impl From<PanelCallResult> for Brought {
    fn from(result: PanelCallResult) -> Self {
        let why = result.outcome.reason();
        Self {
            ran: match result.outcome {
                Outcome::Answered => Ran::Answered,
                Outcome::SessionLost | Outcome::OtherSession => Ran::SessionLost { why },
                Outcome::Stopped => Ran::Stopped,
                Outcome::TimedOut { .. }
                | Outcome::NotLoggedIn
                | Outcome::RateLimited
                | Outcome::Capacity
                | Outcome::Failed { .. }
                | Outcome::RunnerError { .. }
                | Outcome::NoSession => Ran::Failed { why },
            },
            answer: result.answer,
            session: result.session_id,
            spent: Spent {
                usage: result.usage,
                whole: result.usage_whole,
                thread: result.codex_thread,
                total: result.codex_total,
            },
        }
    }
}

/// What a check is bound to: another set of repairs or commits is another
/// round's.
#[derive(Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Bound {
    repairs: RecordRef,
    revisions: Vec<Revision>,
}

/// Have the repairs checked, in at most [`ATTEMPTS`] calls. `launch` runs one
/// in the directory of its files. Its error means that nothing was launched.
///
/// # Errors
/// Another check runs in the conversation, a record can't be read or written,
/// or the check was begun for other commits.
pub fn check(
    asked: &Asked<'_>,
    launch: &mut dyn FnMut(&Launch, &Path) -> Result<Brought, String>,
) -> Result<Ended, String> {
    if asked.call.duty != Duty::Check || asked.call.attempt != 1 {
        return Err(format!("{} is no check's first attempt", asked.call));
    }
    let _held = held(asked.dir)?;
    let mut kept = Kept::open(asked)?;
    bind(asked)?;
    let mut last = String::new();
    for attempt in 1..=ATTEMPTS {
        let id = CallId {
            attempt,
            ..asked.call.clone()
        };
        let end = match kept.conversation.plan(&id, asked.runs_on)? {
            Next::Ended(end) => end,
            Next::Launch(chosen) => {
                kept.save()?;
                let refused = kept.conversation.refused_before(&id);
                let staged = files(asked.material, &chosen, refused);
                let stage = stage(asked.dir, &id, &staged)?;
                kept.conversation.start(&id)?;
                kept.save()?;
                let brought = launch(&chosen, &stage).unwrap_or_else(|why| Brought {
                    ran: Ran::Failed { why },
                    answer: String::new(),
                    session: None,
                    spent: Spent {
                        whole: true,
                        ..Spent::default()
                    },
                });
                let reply = Reply {
                    call: id.clone(),
                    ran: brought.ran,
                    answer: brought.answer,
                    session: brought.session,
                    spent: brought.spent,
                };
                save(asked.dir, &reply_file(&id), &reply)?;
                let end = kept.settle(asked, &reply)?;
                if reply.ran == Ran::Stopped {
                    return Ok(Ended::Stopped);
                }
                end
            }
            Next::Uncertain => match reply(asked.dir, &id)? {
                Some(reply) => kept.settle(asked, &reply)?,
                None if asked.lost_counts => {
                    (kept.conversation).end(&id, End::Superseded, None, None)?;
                    kept.save()?;
                    End::Superseded
                }
                None => return Ok(Ended::Uncertain(Box::new(id))),
            },
        };
        last = match end {
            End::Answered => {
                let reply = reply(asked.dir, &id)?.ok_or_else(|| format!("{id} has no reply"))?;
                let checked = taken(asked, &reply).map_err(|fault| fault.to_string())?;
                return Ok(Ended::Answered(Box::new(checked)));
            }
            End::Failed { why } | End::Refused { why } | End::SessionLost { why } => why,
            End::Superseded => "nobody knows how it ended".to_owned(),
        };
    }
    Ok(Ended::Failed(last))
}

/// The conversation and where it is kept.
struct Kept<'a> {
    dir: &'a Path,
    conversation: Conversation,
}

impl<'a> Kept<'a> {
    /// The conversation as it is on disk, with the charge of every late reply.
    fn open(asked: &Asked<'a>) -> Result<Self, String> {
        let id = ConversationId::of(asked.call);
        let conversation = load(asked.dir, CONVERSATION, &id)?;
        let mut kept = Self {
            dir: asked.dir,
            conversation: conversation.unwrap_or_else(|| Conversation::new(asked.call)),
        };
        let superseded = State::Ended {
            end: End::Superseded,
            charge: Charge::Unknown,
        };
        let late: Vec<CallId> = (kept.conversation.calls.iter())
            .filter(|call| call.state == superseded)
            .map(|call| call.id.clone())
            .collect();
        for id in late {
            if let Some(reply) = reply(kept.dir, &id)? {
                (kept.conversation).end(&id, End::Superseded, None, Some(&reply.spent))?;
                kept.save()?;
            }
        }
        Ok(kept)
    }

    fn save(&self) -> Result<(), String> {
        save(self.dir, CONVERSATION, &self.conversation)
    }

    /// Record how the call of `reply` ended, with what it used, at once.
    fn settle(&mut self, asked: &Asked<'_>, reply: &Reply) -> Result<End, String> {
        let end = match &reply.ran {
            Ran::Answered => match taken(asked, reply) {
                Ok(_) => End::Answered,
                Err(fault) => End::Refused {
                    why: fault.correction(),
                },
            },
            Ran::SessionLost { why } => End::SessionLost { why: why.clone() },
            Ran::Failed { why } => End::Failed { why: why.clone() },
            Ran::Stopped => End::Failed {
                why: "stopped".to_owned(),
            },
        };
        let session = reply.session.as_deref();
        (self.conversation).end(&reply.call, end.clone(), session, Some(&reply.spent))?;
        self.save()?;
        Ok(end)
    }
}

/// The answer that `reply` holds.
fn taken(
    asked: &Asked<'_>,
    reply: &Reply,
) -> Result<Checked, larch_core::implement_epic::panel_answer::Fault> {
    read_answer(
        &reply.call,
        (asked.material.repairs, asked.repairs),
        &revisions(asked.material.changes),
        &reply.answer,
    )
}

/// The directory of one check of the conversation, below the conversation's.
fn work(id: &CallId) -> String {
    let below = match &id.place.unit {
        Unit::Repairs { check, .. } => format!("repairs/{check}/"),
        Unit::Child { .. } | Unit::Epic { .. } | Unit::Resolution { .. } | Unit::Closing { .. } => {
            String::new()
        }
    };
    format!("{below}check-{}-{}", id.place.round, id.part)
}

fn call_dir(id: &CallId) -> String {
    format!("{}/{}-{}", work(id), id.reviewer, id.attempt)
}

fn reply_file(id: &CallId) -> String {
    format!("{}/{REPLY}", call_dir(id))
}

fn reply(dir: &Path, id: &CallId) -> Result<Option<Reply>, String> {
    load(dir, &reply_file(id), id)
}

/// Keep what the check is about, or refuse one that was begun for something
/// else: its reply would answer other commits.
fn bind(asked: &Asked<'_>) -> Result<(), String> {
    let bound = Bound {
        repairs: asked.repairs.clone(),
        revisions: revisions(asked.material.changes),
    };
    let name = format!("{}/asked.json", work(asked.call));
    let Some(text) = text(&asked.dir.join(&name))? else {
        let text = serde_json::to_vec_pretty(&bound).map_err(|error| error.to_string())?;
        return keep(asked.dir, &name, &text);
    };
    match serde_json::from_str::<Bound>(&text) {
        Ok(before) if before == bound => Ok(()),
        Ok(_) => Err(format!(
            "{} was begun for other repairs or commits",
            asked.call
        )),
        Err(error) => Err(format!("{name}: {error}")),
    }
}

/// Write the files of a call anew, and give their directory.
fn stage(dir: &Path, id: &CallId, files: &[(String, String)]) -> Result<PathBuf, String> {
    let stage = dir.join(call_dir(id)).join(STAGE);
    let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", stage.display());
    match fs::remove_dir_all(&stage) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(failed(&error)),
        _ => {}
    }
    for (name, text) in files {
        let path = Path::new(name);
        if !path
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
        {
            return Err(failed(&format!("`{name}` is no path below it")));
        }
        let path = stage.join(path);
        let parent = path.parent().unwrap_or(&stage);
        fs::create_dir_all(parent).map_err(|error| failed(&error))?;
        fs::write(&path, text).map_err(|error| failed(&error))?;
    }
    Ok(stage)
}

fn text(path: &Path) -> Result<Option<String>, String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn load<T: Record>(dir: &Path, name: &str, id: &T::Id) -> Result<Option<T>, String> {
    let text = text(&dir.join(name))?;
    read(name, text.as_deref(), id).map_err(|fault| fault.to_string())
}

fn save<T: Record>(dir: &Path, name: &str, record: &T) -> Result<(), String> {
    keep(dir, name, write(record)?.as_bytes())
}

fn keep(dir: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    write_durable(dir, name, bytes, None)
}

/// What changed in one PR since the commit reviewed last, `clone` having every
/// commit. `pushes` are the heads pushed since, the oldest first.
///
/// # Errors
/// A commit the clone doesn't have, a path that is no UTF-8, or a failure of
/// git.
pub async fn since(
    clone: &ReviewClone<'_>,
    (reviewed, now): (&Revision, &Revision),
    pushes: &[Commit],
) -> Result<PrChange, String> {
    let mut heads = pushes.to_vec();
    if heads.last() != Some(&now.head) {
        heads.push(now.head.clone());
    }
    let (pushes, goes_on) = history(clone, (reviewed, now), &heads)?;
    let (from, to) = (reviewed.head.as_str(), now.head.as_str());
    let before = changed(clone, reviewed.base.as_str(), from).await?;
    let after = changed(clone, now.base.as_str(), to).await?;
    let theirs = changed(clone, reviewed.base.as_str(), now.base.as_str()).await?;
    let files: Vec<(Origin, String)> = (changed(clone, from, to).await?.into_iter())
        .map(|path| {
            let origin = if !theirs.contains(&path) {
                Origin::Own
            } else if before.contains(&path) || after.contains(&path) {
                Origin::Both
            } else {
                Origin::Target
            };
            (origin, path)
        })
        .collect();
    let own: Vec<&String> = (files.iter())
        .filter(|(origin, _)| *origin != Origin::Target)
        .map(|(_, path)| path)
        .collect();
    let diff = async |paths: Vec<String>| -> Result<String, String> {
        let diff = clone.diff(from, to, &paths, false).await?;
        Ok(String::from_utf8_lossy(&diff).into_owned())
    };
    let own_diff = if own.is_empty() {
        String::new()
    } else {
        diff(
            (own.iter())
                .map(|path| format!(":(top,literal){path}"))
                .collect(),
        )
        .await?
    };
    let target = if own.len() == files.len() {
        String::new()
    } else {
        diff(
            (own.iter())
                .map(|path| format!(":(top,exclude,literal){path}"))
                .collect(),
        )
        .await?
    };
    Ok(PrChange {
        reviewed: reviewed.clone(),
        now: now.clone(),
        goes_on,
        pushes,
        files,
        own: own_diff,
        target,
        resolutions: clone.resolutions(now.base.as_str(), from, to).await?,
    })
}

/// The files that differ between two commits.
async fn changed(
    clone: &ReviewClone<'_>,
    from: &str,
    to: &str,
) -> Result<BTreeSet<String>, String> {
    if from == to {
        return Ok(BTreeSet::new());
    }
    let list = clone.diff(from, to, &[], true).await?;
    (listed_paths(&list)?.into_iter())
        .map(|path| {
            std::str::from_utf8(path)
                .map(str::to_owned)
                .map_err(|_| format!("the path {} is no UTF-8", String::from_utf8_lossy(path)))
        })
        .collect()
}

/// Each push with the commits it added, and whether the reviewed commit is
/// still below the last.
fn history(
    clone: &ReviewClone<'_>,
    (reviewed, now): (&Revision, &Revision),
    heads: &[Commit],
) -> Result<(Vec<Push>, bool), String> {
    let repository = clone.repository()?;
    let id = |commit: &Commit| -> Result<ObjectId, String> {
        repository
            .resolve_revision(&GitRevision::new(commit.as_str()))
            .map_err(|error| format!("cannot read {commit} in the clone: {error}"))
    };
    let past = |from: &Commit, to: &Commit| {
        repository
            .walk_commits_range(&id(from)?, &id(to)?, usize::MAX)
            .map_err(|error| format!("cannot read the commits past {from}: {error}"))
    };
    let mut pushes = Vec::new();
    let mut from = &reviewed.head;
    for head in heads {
        let own: BTreeSet<String> = (past(&now.base, head)?.iter())
            .map(|commit| commit.id.to_hex())
            .collect();
        let commits = (past(from, head)?.iter().rev())
            .map(|commit| {
                let name = commit.id.to_hex();
                let origin = if own.contains(&name) {
                    Origin::Own
                } else {
                    Origin::Target
                };
                let subject = String::from_utf8_lossy(&commit.subject).trim().to_owned();
                Ok((origin, Commit::new(&name)?, subject))
            })
            .collect::<Result<_, String>>()?;
        pushes.push(Push {
            head: head.clone(),
            commits,
        });
        from = head;
    }
    let goes_on = repository
        .is_ancestor(&id(&reviewed.head)?, &id(&now.head)?)
        .map_err(|error| format!("cannot compare the commits: {error}"))?;
    Ok((pushes, goes_on))
}
