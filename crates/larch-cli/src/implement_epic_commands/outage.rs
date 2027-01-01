//! How a job of an epic waits while its reviewers are out (#10608): by
//! [`Waits`], with the run's clock and end, and one word to the operator.

use super::{
    Run,
    binding::Pace,
    carrying::carried_log,
    epic_driver::{name_of, stops},
    steps::log_anomaly,
};
use crate::review_engine_commands::outages::Waits;
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    implement_epic::{timeline, utc_now},
    review_engine::{call::CallId, subject::Party},
};
use std::path::PathBuf;

/// The work of a job that waits.
pub(super) struct Waiting<'a> {
    pub run: &'a Run,
    /// Whose log says that it waits: a step or a cycle's driver.
    pub key: &'a str,
    /// What waits, in words.
    pub what: &'a str,
    pub pace: &'a Pace,
    /// The next three as [`Waits`] has them.
    pub conversations: &'a dyn Fn() -> Result<Vec<PathBuf>, String>,
    pub holds: &'a dyn Fn(&CallId) -> bool,
    pub stirs: &'a dyn Fn() -> Result<bool, String>,
}

impl Waiting<'_> {
    /// As [`Waits::through`].
    pub(super) fn through<T>(
        &self,
        is_outage: impl Fn(&T) -> bool,
        goes: impl FnMut() -> Result<T, String>,
    ) -> Result<(T, bool), String> {
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        Waits {
            run: &name_of(self.run),
            conversations: self.conversations,
            holds: self.holds,
            now: &|| self.pace.now(),
            sleep: &|seconds| runtime.block_on(self.pace.sleep(seconds)),
            stops: &|| stops(self.run).is_some(),
            stirs: self.stirs,
            tell: &|who, since| self.tell(who, since),
        }
        .through(is_outage, goes)
    }

    /// Tell the operator once a session, by an anomaly and a line of the log. A job that
    /// stopped between the two leaves the other to the next. What a reviewer's program
    /// said stays out of both.
    pub(super) fn tell(&self, who: &[Party], since: &str) -> Result<(), String> {
        let who: Vec<&str> = who.iter().map(Party::as_str).collect();
        let who = who.join(", ");
        let place = format!("{}, reviewers out since {since}", self.what);
        let anomalies = self.run.read_kept("anomalies.md")?;
        if !anomalies.contains(&format!("Where: {place}\n")) {
            log_anomaly(
                self.run,
                &format!("no reviewer who may do the work can be called: {who}"),
                &place,
                "waits, and goes on by itself in the same round once one answers",
                "- an outage of the reviewers, no bug of the skill",
            )?;
        }
        let waits = format!("waits since {since} for a reviewer: ");
        let log = self.run.read_kept(&format!("steps/{}/log.md", self.key))?;
        // Those of an earlier session that came with the log are not this one's.
        let carried = self.run.read_kept(&carried_log(self.key))?;
        if log.matches(&waits).count() > carried.matches(&waits).count() {
            return Ok(());
        }
        let line = timeline::line(&utc_now(), "note", &format!("{waits}{who}"));
        self.run.log(self.key, &line)
    }
}
