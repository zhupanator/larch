//! What a protocol of `/implement-epic` does (#9548): one named question for
//! each behavior, answered here and nowhere else.
//!
//! Code asks for the behavior it is about and never compares the protocol's
//! number. Protocol 1 is version 58's, whose records are still read. Protocol
//! 2 runs. Protocol 3 can be reached from tests only: it gives protocol 2's
//! answer until the leaf of #10465 that changes a behavior changes its answer.

/// The behaviors that protocol 2 brought and protocol 3 keeps.
const fn since_two(protocol: u8) -> bool {
    protocol >= 2
}

/// Whether a released larch runs it. An earlier one's records are only read,
/// and a later one's belong to a later larch.
#[must_use]
pub const fn runs(protocol: u8) -> bool {
    protocol == 2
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
    since_two(protocol)
}

/// Whether a fixer may make a round's fixes in the owner's place.
#[must_use]
pub const fn has_fixer(protocol: u8) -> bool {
    since_two(protocol)
}

/// Whether the size of an owner's context replaces it.
#[must_use]
pub const fn replaces_owner_by_context(protocol: u8) -> bool {
    since_two(protocol)
}

/// The directory of the briefs that apply, below the skill's `references/`.
#[must_use]
pub const fn briefs(_protocol: u8) -> &'static str {
    "v2"
}

#[cfg(test)]
#[path = "protocol/tests.rs"]
mod tests;
