//! What a review does while nobody who may do a work can be called (#10608): it
//! waits, and gives each reviewer that is out its attempts again.
//!
//! The one owner of that wait, for every duty of a child's review and of an epic's
//! final review. An outage uses up no round and no attempt, and it is on record in the
//! conversations, so another session, here or elsewhere, goes on with it. Two duties
//! never wait: a judge's claims go on undecided, and a child goes on without its
//! proposer.
//!
//! A reviewer whose answers are refused is not out, and time doesn't help it (#10657).
//! Once those of everybody who may do a work were refused, each has one more set of
//! attempts, at once. After that the work is given up until a person has answered, or
//! another run begins.

use super::{
    driving::{CONVERSATION, change, written},
    keeping::REVIEWS,
};
use jiff::Timestamp;
use larch_core::{
    implement_epic::parse_utc,
    review_engine::{
        call::{CallId, Duty},
        conversation::Conversation,
        subject::Party,
    },
};
use std::path::PathBuf;

/// The time to the first look at who is back. After it each wait is as long as the
/// outage has lasted, up to the longest.
const FIRST_SECONDS: i64 = 60;
const LONGEST_SECONDS: i64 = 3600;
/// How long one job waits. The next one goes on, before the host ends this one.
const JOB_SECONDS: i64 = 20 * 3600;
/// How often a wait looks whether something else ends it.
const NAP_SECONDS: u64 = 5;

/// Told who is out, and since when.
type Tell<'a> = dyn Fn(&[Party], &str) -> Result<(), String> + 'a;

/// How many reasons for a refusal the operator's question has, and how long one may be.
const REASONS: usize = 3;
const REASON_CHARS: usize = 160;

/// How a job waits for its reviewers.
pub struct Waits<'a> {
    /// The run that the job is of.
    pub run: &'a str,
    /// The directories of the conversations that the job has calls in.
    pub conversations: &'a dyn Fn() -> Result<Vec<PathBuf>, String>,
    /// Whether the work of this call holds the review. A child's proposer doesn't.
    pub holds: &'a dyn Fn(&CallId) -> bool,
    /// Unix seconds.
    pub now: &'a dyn Fn() -> i64,
    pub sleep: &'a dyn Fn(u64),
    /// Whether the session ends, and no call may begin.
    pub stops: &'a dyn Fn() -> bool,
    /// Whether something other than a reviewer can go on now.
    pub stirs: &'a dyn Fn() -> Result<bool, String>,
    /// Told once in each outage of whom the review waits for, and since when.
    pub tell: &'a Tell<'a>,
}

impl Waits<'_> {
    /// Do `goes`, and again after each wait for as long as `is_outage` says that only
    /// a reviewer that is out holds what it gave. The last one is given, and whether it
    /// still waits: then the session or the job's time is over, and the next job goes on.
    ///
    /// # Errors
    /// What `goes` refuses, and a record that can't be read or written.
    pub fn through<T>(
        &self,
        is_outage: impl Fn(&T) -> bool,
        mut goes: impl FnMut() -> Result<T, String>,
    ) -> Result<(T, bool), String> {
        let began = (self.now)();
        let mut told = None;
        // One that a job before waited for is tried at once.
        self.each(|conversation| {
            conversation.renew();
            conversation.take_up(self.run, self.holds);
        })?;
        loop {
            let stood = goes()?;
            if !is_outage(&stood) {
                return Ok((stood, false));
            }
            if self.ask_again()? {
                if (self.stops)() {
                    return Ok((stood, true));
                }
                continue;
            }
            // Whoever else is out: without the operator's answer nothing is complete.
            if !given_up((self.conversations)()?, self.run, self.holds)?.is_empty() {
                return Ok((stood, false));
            }
            // What was answered and still lacks something is no outage.
            let Some((who, since)) = self.out()? else {
                return Ok((stood, false));
            };
            let now = (self.now)();
            let lasted = parse_utc(&since).map_or(0, |since| now - since);
            let until = now + lasted.clamp(FIRST_SECONDS, LONGEST_SECONDS);
            if (self.stops)() || until - began > JOB_SECONDS {
                return Ok((stood, true));
            }
            if told.as_ref() != Some(&since) {
                (self.tell)(&who, &since)?;
                told = Some(since);
            }
            let mut stirred = false;
            while !stirred && (self.now)() < until {
                (self.sleep)(NAP_SECONDS);
                if (self.stops)() {
                    return Ok((stood, true));
                }
                stirred = (self.stirs)()?;
            }
            if !stirred {
                self.each(Conversation::renew)?;
            }
        }
    }

    /// Give their one more set of attempts to those whose answers were refused.
    /// Whether there is one.
    fn ask_again(&self) -> Result<bool, String> {
        let mut any = false;
        self.each(|conversation| any |= conversation.ask_again(self.holds))?;
        Ok(any)
    }

    /// Who is out, put on record as waited for, and since when. A conversation that
    /// can't be read is told by the work that needs it, and stops no other one here.
    fn out(&self) -> Result<Option<(Vec<Party>, String)>, String> {
        let now = Timestamp::from_second((self.now)()).map_err(|error| error.to_string())?;
        let now = now.to_string();
        let mut all: Vec<(Party, String)> = Vec::new();
        for dir in (self.conversations)()? {
            let out = change(&dir, |conversation| {
                let out = conversation.outages().into_iter().map(|it| it.call.clone());
                let out: Vec<CallId> = out.filter(|it| (self.holds)(it)).collect();
                conversation.wait_for(&out, &now);
                let own = conversation.missed.iter();
                let own = own.filter(|it| out.contains(&it.call));
                own.filter_map(|it| Some((it.call.reviewer.clone(), it.outage.clone()?.since)))
                    .collect::<Vec<_>>()
            });
            all.extend(out.into_iter().flatten());
        }
        let since = all.iter().map(|(_, since)| since.clone()).min();
        let mut who: Vec<Party> = all.into_iter().map(|(who, _)| who).collect();
        who.sort();
        who.dedup();
        Ok(since.map(|since| (who, since)))
    }

    /// Change each conversation. One that can't be read is told by the work that needs it,
    /// and stops no other one here. A change that can't be kept ends the job.
    fn each(&self, mut act: impl FnMut(&mut Conversation)) -> Result<(), String> {
        let all = (self.conversations)()?.into_iter();
        let mut read = all.filter(|dir| written::<Conversation>(&dir.join(CONVERSATION)).is_ok());
        read.try_for_each(|dir| change(&dir, &mut act))
    }
}

/// What was given up in one conversation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GivenUp {
    /// Who gave only answers that were refused, at which work and why, in words.
    pub told: String,
    /// The directory with these answers.
    pub dir: PathBuf,
    /// Whether it may be asked for again.
    pub goes_on: bool,
}

/// What of the work that `holds` the review was given up, in the directories
/// `conversations`, as the `run` sees it.
///
/// # Errors
/// A record that can't be read: it could hide such work.
pub fn given_up(
    conversations: Vec<PathBuf>,
    run: &str,
    holds: &dyn Fn(&CallId) -> bool,
) -> Result<Vec<GivenUp>, String> {
    let mut all = Vec::new();
    for dir in conversations {
        let Some(conversation) = written::<Conversation>(&dir.join(CONVERSATION))? else {
            continue;
        };
        let own = conversation.given_up();
        let own: Vec<_> = own.into_iter().filter(|it| holds(&it.call)).collect();
        let mut works: Vec<(String, Vec<&str>, String)> = Vec::new();
        for one in &own {
            let (work, who) = (work_of(&one.call), one.call.reviewer.as_str());
            match works.iter_mut().find(|it| it.0 == work) {
                Some((_, all, _)) => all.push(who),
                None => works.push((work, vec![who], shortened(&conversation.reasons(&one.call)))),
            }
        }
        if !works.is_empty() {
            let works = works.iter().map(|(work, who, why)| {
                format!("{work} by {} (refused: {why})", who.join(" and "))
            });
            all.push(GivenUp {
                told: works.collect::<Vec<_>>().join(", "),
                goes_on: own.iter().all(|it| conversation.may_go_on(it, run)),
                dir,
            });
        }
    }
    Ok(all)
}

fn work_of(call: &CallId) -> String {
    let what = match call.duty {
        Duty::Search => "the search",
        Duty::Sort | Duty::Join => "the sorting",
        Duty::Position | Duty::Discuss => "the positions",
        Duty::Check => "the check of repairs",
        Duty::Confirm => "the confirmation",
    };
    let part = if call.part > 1 {
        format!(", part {}", call.part)
    } else {
        String::new()
    };
    // In brackets, so that `name_rounds` leaves it: this is no round of the step's files.
    format!("{what} (round {}{part})", call.place.round)
}

/// The first [`REASONS`] of `reasons`, each cut to [`REASON_CHARS`].
fn shortened(reasons: &[&str]) -> String {
    let cut = |why: &&str| {
        let mut text: String = why.chars().take(REASON_CHARS).collect();
        if text.len() < why.len() {
            text.push('…');
        }
        text
    };
    let mut shown: Vec<String> = reasons.iter().take(REASONS).map(cut).collect();
    if reasons.len() > REASONS {
        shown.push(format!("and {} more", reasons.len() - REASONS));
    }
    shown.join("; ")
}

/// Record that the operator was asked about each of `all`, and that what comes next has
/// the answer.
///
/// # Errors
/// A record that can't be read or written.
pub fn told(all: &[GivenUp]) -> Result<(), String> {
    (all.iter()).try_for_each(|one| change(&one.dir, Conversation::told))
}

/// The question for the operator about `all`, in the work `what`. It can be shown on the
/// epic: it quotes no answer, and names the folder from [`REVIEWS`] on, since a whole path
/// is left out there.
#[must_use]
pub fn question(what: &str, all: &[GivenUp]) -> String {
    let each = all.iter().map(|one| {
        let from = one.dir.iter().skip_while(|part| *part != REVIEWS);
        format!("{}, in {}", one.told, from.collect::<PathBuf>().display())
    });
    format!(
        "{what} can't go on: each answer was refused, also after new attempts: {}. That folder has the answers. Once this is answered, they are asked again.",
        each.collect::<Vec<_>>().join("; ")
    )
}
