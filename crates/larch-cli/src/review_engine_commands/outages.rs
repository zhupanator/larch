//! What a review does while nobody who may do a work can be called (#10608): it
//! waits, and gives each reviewer that is out its attempts again.
//!
//! The one owner of that wait, for every duty of a child's review and of an epic's
//! final review. An outage uses up no round and no attempt, and it is on record in the
//! conversations, so another session, here or elsewhere, goes on with it. Two duties
//! never wait: a judge's claims go on undecided, and a child goes on without its
//! proposer.

use super::driving::change;
use jiff::Timestamp;
use larch_core::{
    implement_epic::parse_utc,
    review_engine::{call::CallId, conversation::Conversation, subject::Party},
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

/// How a job waits for its reviewers.
pub struct Waits<'a> {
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
        self.renew()?;
        loop {
            let stood = goes()?;
            if !is_outage(&stood) {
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
                self.renew()?;
            }
        }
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

    fn renew(&self) -> Result<(), String> {
        for dir in (self.conversations)()? {
            // As in `out`.
            let _ = change(&dir, Conversation::renew);
        }
        Ok(())
    }
}
