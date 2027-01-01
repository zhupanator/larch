//! What a protocol of `/implement-epic` does (#9548): one named question for
//! each behavior, answered here and nowhere else.
//!
//! Code asks for the behavior it is about and never compares the protocol's
//! number. Protocol 1 is version 58's, whose records are still read. Protocol
//! 3 is what a new epic takes. Protocol 2 goes on with the epics begun on it.

/// The protocol that a new epic takes. A release that goes back to protocol 2
/// changes this number alone: an epic on 3 still finishes on 3.
pub const ACTIVE: u8 = 3;

/// The newest protocol that this larch runs.
pub const NEWEST: u8 = 3;

/// The oldest protocol that this larch runs.
const OLDEST: u8 = 2;

/// What the larch that runs can go on with.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Runs {
    /// The protocol that a new epic takes.
    pub active: u8,
    /// The newest protocol it runs.
    pub newest: u8,
    /// Its version, for the messages.
    pub version: String,
}

impl Runs {
    /// Refuse `what`, whose records are of `protocol`, unless this larch runs
    /// that protocol.
    ///
    /// # Errors
    /// Names the protocol, the version of this larch and what to do.
    pub fn check(&self, what: &str, protocol: u8) -> Result<(), String> {
        let Self {
            newest, version, ..
        } = self;
        if (OLDEST..=*newest).contains(&protocol) {
            return Ok(());
        }
        let own = if *newest == OLDEST {
            format!("protocol {OLDEST} alone")
        } else {
            format!("protocols {OLDEST} to {newest}")
        };
        let last = if protocol < OLDEST {
            " (larch 61.4.0 is the last that does: docs/implement-epic.md, \"Epics run by larch 58\", says how)"
        } else {
            ""
        };
        Err(format!(
            "{what} is of protocol {protocol}, and this larch, {version}, runs {own}: nothing was changed. Go on with it in a larch that runs protocol {protocol}{last}"
        ))
    }

    /// What this larch says of `what`, a run or loop directory whose `protocol`
    /// file `found` something that pins no protocol.
    #[must_use]
    pub fn pin_refused(&self, what: &str, found: &str) -> String {
        // With several to choose from, a guess could change the epic's protocol.
        let unnamed = if self.newest == OLDEST {
            format!(", or `{OLDEST}` if no record names one")
        } else {
            format!(
                ". If no record names one, don't guess between {OLDEST} and {}: put back a copy of that directory",
                self.newest
            )
        };
        format!(
            "{what}: its `protocol` file {found}: nothing was changed by this larch, {}. Put the file back with one line, the number of the protocol that the epic's state names; where it names none, the one in the `protocol` file of its run or loop{unnamed}",
            self.version
        )
    }

    /// The protocol of `what`, which `named` gives where a record names it.
    /// Without one it can only be the single protocol that this larch runs.
    ///
    /// # Errors
    /// Refuses to choose among several.
    pub fn settled(&self, what: &str, named: Option<u8>) -> Result<u8, String> {
        match named {
            Some(protocol) => Ok(protocol),
            None if self.newest == OLDEST => Ok(OLDEST),
            None => Err(format!(
                "nothing names the protocol of {what}, and this larch, {}, runs protocols {OLDEST} to {}: neither the epic's state nor a loop directory on this machine does. Put the loop directory back",
                self.version, self.newest
            )),
        }
    }

    /// The one protocol that `records` name, each by what it is, where any
    /// names one. An epic, its loop and its run never differ.
    ///
    /// # Errors
    /// Names two that contradict each other, the version of this larch and
    /// what to do.
    pub fn agreed(&self, records: &[(&str, Option<u8>)]) -> Result<Option<u8>, String> {
        let mut named = records
            .iter()
            .filter_map(|(what, protocol)| Some((*what, (*protocol)?)));
        let Some((first, protocol)) = named.next() else {
            return Ok(None);
        };
        match named.find(|(_, other)| *other != protocol) {
            None => Ok(Some(protocol)),
            Some((what, other)) => Err(format!(
                "{first} is of protocol {protocol} and {what} of protocol {other}: nothing was changed by this larch, {}. An epic keeps the protocol it was begun with, so find out which of the two was changed, and put it back",
                self.version
            )),
        }
    }
}

/// The behaviors that protocol 3 brings.
const fn since_three(protocol: u8) -> bool {
    protocol >= 3
}

/// Whether the epic's state holds its phase, what is outstanding, and the run
/// and machine that answer for it.
#[must_use]
pub const fn keeps_phases(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether the epic's state holds what the epic landed.
#[must_use]
pub const fn keeps_landings(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether what a child's review left goes on its PR, with its reference in the
/// epic's state (#9556).
#[must_use]
pub const fn keeps_remainders(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether a step lands by the evidence of its review alone: what a reviewer
/// read, and why each change since may land (#9557).
#[must_use]
pub const fn lands_by_evidence(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether no step starts before the first checkpoint, which makes the epic
/// itself hold its protocol.
#[must_use]
pub const fn needs_first_checkpoint(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether a run writes the epic's state only over the state it loaded, or wrote
/// itself (#9740).
#[must_use]
pub const fn binds_revision(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether a hand-back has the short form, which names the request it answers
/// (#9740).
#[must_use]
pub const fn names_requests(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether a red CI run reaches the owner whole (#10500).
///
/// That is every failed job with each fault that its log shows, and what was not
/// checked yet. No push repairs it while a job may still fail.
#[must_use]
pub const fn reads_every_fault(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether a reviewer has an id of its own, apart from the CLI it runs on, and
/// the panel and its prices come from the tables of [`crate::review_engine::panel`].
#[must_use]
pub const fn names_reviewers(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether a brief's commands run with its paths as they are filled in, quoted where a
/// shell needs it (#10670). Else the templates have quotes of their own.
#[must_use]
pub const fn quotes_paths(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether the `session` command reconciles, dispatches and waits, and gives
/// the session agent one action at a time.
#[must_use]
pub const fn drives_session(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether one owner keeps a step from its first line to its merge, in one
/// conversation, and makes every repair itself.
#[must_use]
pub const fn keeps_owner(protocol: u8) -> bool {
    since_three(protocol)
}

/// Whether the run decides what is no wall itself, and asks the operator nothing else
/// (#10679).
#[must_use]
pub const fn decides_alone(protocol: u8) -> bool {
    since_three(protocol)
}

/// The behaviors that protocol 2 brought and protocol 3 keeps.
const fn since_two(protocol: u8) -> bool {
    protocol >= 2
}

/// Whether a released larch runs it. An earlier one's records are only read,
/// and a later one's belong to a later larch.
#[must_use]
pub const fn runs(protocol: u8) -> bool {
    OLDEST <= protocol && protocol <= NEWEST
}

/// The records' forms: tables read by column name, with every column, waiting
/// kind, session verdict, skill-step field, timeline phase and transcript
/// entry that version 58 did not know.
#[must_use]
pub const fn has_named_records(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether the epic's state block names its protocol, its last writer, a
/// limited run's count and a migration.
#[must_use]
pub const fn heads_its_state(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether `blocked_by` is checked again when a step lands.
#[must_use]
pub const fn checks_blockers_at_landing(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a skill step under way frees those it blocks in a project where
/// all its PRs merged.
#[must_use]
pub const fn frees_by_project(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a step frees nothing while a merge at another head is open.
#[must_use]
pub const fn waits_for_other_heads(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a person step's note holds steps without a waiting row.
#[must_use]
pub const fn holds_by_note(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether the scheduler keeps to a project's cap.
#[must_use]
pub const fn paces_projects(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether the scheduler keeps to a limited run's count.
#[must_use]
pub const fn limits_runs(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a free slot goes by a step's state before its place in the table.
#[must_use]
pub const fn ranks_slots_by_state(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether closing a merged step that still waits for something is no act.
#[must_use]
pub const fn ignores_waiting_closes(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether the scheduler's verdict counts the work that has yet to hand back,
/// the rows still open and a run's limit.
#[must_use]
pub const fn weighs_work_under_way(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether the session closes a skill step under way that nothing holds.
#[must_use]
pub const fn closes_skill_steps(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether steps wait for each other's agreement and merge as two events, so
/// that only a circle of events is a fault.
#[must_use]
pub const fn waits_by_event(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a skill step records its PRs' states, and a new start forgets them.
#[must_use]
pub const fn records_pr_states(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether `done` ends a step whose issue needed no PR.
#[must_use]
pub const fn ends_without_pr(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a split step's issue stays open until every part has merged.
#[must_use]
pub const fn waits_for_parts(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a step given up keeps its state for its next owner.
#[must_use]
pub const fn gives_up_in_place(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a finished step may differ from its issue's chore mark.
#[must_use]
pub const fn spares_finished_chores(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether child issues are counted by their status and close.
#[must_use]
pub const fn counts_children_by_close(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a landing takes the PRs and heads it is given.
#[must_use]
pub const fn lands_given_heads(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a landing's conflict is logged.
#[must_use]
pub const fn logs_conflicts(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether the loop driver is priced by session interval, apart from the
/// other agents.
#[must_use]
pub const fn prices_driver_apart(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether a disputed finding is settled by a vote of the panel.
#[must_use]
pub const fn has_vote(protocol: u8) -> bool {
    since_two(protocol) && !since_three(protocol)
}

/// Refuse a command of the vote where nobody votes.
///
/// # Errors
/// Says how such an epic settles what is disputed.
pub fn check_vote(protocol: u8) -> Result<(), String> {
    if has_vote(protocol) {
        Ok(())
    } else {
        Err(format!(
            "protocol {protocol} has no vote: its negotiators settle a review's claims by discussion"
        ))
    }
}

/// Refuse protocol 2's end of a review where the review ends by itself.
///
/// # Errors
/// Under protocol 3, whose command counts the rounds from the review's records
/// and whose owner decides no finding alone (#9556).
pub fn check_end_path(protocol: u8) -> Result<(), String> {
    if keeps_remainders(protocol) {
        return Err(format!(
            "a review of protocol {protocol} counts its own rounds and ends by itself: nobody reserves one, and no finding is decided alone"
        ));
    }
    Ok(())
}

/// Whether a fixer may make a round's fixes in the owner's place.
#[must_use]
pub const fn has_fixer(protocol: u8) -> bool {
    since_two(protocol) && !keeps_owner(protocol)
}

/// Whether the size of its context replaces an owner or a session agent.
#[must_use]
pub const fn replaces_by_context(protocol: u8) -> bool {
    since_two(protocol) && !keeps_owner(protocol)
}

/// The directory of the briefs that apply, below the skill's `references/`.
#[must_use]
pub const fn briefs(protocol: u8) -> &'static str {
    if since_three(protocol) { "v3" } else { "v2" }
}

#[cfg(test)]
#[path = "protocol/tests.rs"]
mod tests;
