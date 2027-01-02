//! `larch implement-epic`: the deterministic commands behind `/implement-epic`
//! (#9096).
//!
//! Each verb works on one session's run directory and, where it must, on the
//! forge through [`larch_core::implement_epic::forge::RunForge`]. The skill's
//! agents call these verbs and read their line-oriented output; the verbs
//! never interpret issue text, comments, or hand-backs beyond their fixed
//! grammars. Only the session agent writes the state tables.

pub mod account;
mod addressing;
pub mod admission;
mod advancing;
mod allowance;
mod answering;
mod approvals;
mod assignments;
mod attempts;
mod authorizing;
pub mod binding;
pub mod bindings;
pub mod call_forms;
mod carrying;
mod checkpoint;
mod checks;
pub mod cleaning;
pub mod clone;
mod closing;
mod cost_table;
mod debugging;
mod deciding;
mod deciding_alone;
mod declined;
mod ending_by_word;
mod epic_check;
mod epic_driver;
mod epic_resolution;
mod epic_snapshot;
pub mod evidence_gate;
mod fell_short;
mod finding;
mod fixing;
mod gating;
mod grand_findings;
mod granting;
pub mod handles;
pub mod holding;
pub mod installation;
mod installation_refusal;
mod instructions;
mod issuing;
mod job_answer;
mod land_check;
mod landed;
mod landing;
mod landing_left;
mod lasting;
mod late_costs;
mod ledger;
mod leftover;
mod lift_carry;
mod lifting;
pub mod locks;
mod loop_driver;
mod looping;
mod merge_target;
mod migrating;
pub mod moving;
mod one_owner;
mod open_costs;
mod operator_answers;
mod origins;
mod outage;
mod outcomes;
mod outside;
mod outstanding;
mod owed_checks;
mod own_merge;
mod own_text;
mod pacing;
mod panel_briefs;
mod posting;
pub mod programs;
mod progress;
mod publishing;
mod readers;
mod record_session;
mod recording;
mod recovering;
pub mod red_main;
mod red_round;
mod relocating;
mod remainders;
mod removing;
mod repair_children;
mod replying;
mod reports;
mod resolving;
mod restricting;
mod review_anew;
pub mod review_cli;
pub mod review_first;
pub mod reviewers;
mod reviewing;
mod revision;
mod room;
pub mod round_files;
mod round_inputs;
mod round_names;
mod rows;
mod rule;
mod rule_change;
mod same;
mod scripted;
mod session_command;
mod session_requests;
mod settling_merged;
mod shared_note;
mod splitting;
mod step_log;
pub mod step_places;
mod steps;
mod telling;
mod unfinished;
pub mod urgent;
pub mod version;
mod waitlist;
pub mod watching;
mod work;

pub use epic_snapshot::EpicSnapshotArgs;
pub use ledger::suffix as id_suffix;
pub use merge_target::MergeTargetArgs;
pub use resolving::ResolutionArgs;
pub use rows::RowsArgs;

#[cfg(test)]
mod tests;

use crate::red_main_commands::{
    Paused, enter_for_epic, is_green_for_epic, is_open_for_epic, session_process,
};
use clap::{Args, Subcommand};
use larch_core::implement_epic::{
    already_done, ended_by_word,
    ops::RunLists,
    owed_check,
    repair_children::kept as repair_entries,
    settings::Settings,
    table::{
        FoundRow, MovedRow, StateTable, Step, WaitingRow, parse_found_for, parse_list,
        parse_moved_for, parse_waiting_for, render_found_for, render_list, render_moved,
        render_waiting,
    },
    unreviewed,
};
use larch_core::shell_quote;
use std::{
    fs,
    io::Write as _,
    num::NonZeroU8,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// The `implement-epic` verbs.
#[derive(Subcommand)]
pub enum ImplementEpicCommand {
    /// Create a session's run directory and load the epic's state (section 1, The session agent).
    #[command(name = "start-run")]
    StartRun(StartRunArgs),
    /// Validate a drafted state table and keep it (section 3, Plan drafting).
    Draft(DraftArgs),
    /// Print the plan table and the state block exactly as the next
    /// checkpoint writes them, from the run directory alone (#9164).
    ///
    /// Reads the state, waiting, found and moved tables and the run's
    /// `epic.md`; calls no forge and writes nothing. Prints the plan table,
    /// an empty line, then the state block. Exits 1 with `show: the steps
    /// wait for each other in a cycle` on stderr when they do.
    Show(RunArgs),
    /// Go on with the session and print its next action (#9739). Protocol 3
    /// alone has it.
    ///
    /// It reconciles what runs, prepares and hands out the starts that the
    /// scheduler allows, starts the steps' own jobs, and waits for all of them
    /// together. The first line is `action <kind> <name>`, then a `<field>
    /// <value>` line each. Kinds: `start`, `stop`, `confirm`, `record`,
    /// `judge`, `wait` and `end`. Answer the last action with the next call.
    Session(SessionArgs),
    /// Take or end a turn of a step's one owner (#9829). Protocol 3 alone has it.
    ///
    /// Without `--account` it prints the owner's open request, with everything
    /// that became due since: run it when you are woken, and before each push.
    /// With `--account <file>`, after the hand-back, it ends the turn. Where the
    /// host can't wake an owner it then waits for the next request, for as long
    /// as one call may, and says when to call again. The first line is
    /// `request <name>`, `wait: …` or `end: …`.
    OwnerTurn(OwnerTurnArgs),
    /// Replace what a landed PR of the epic says of itself, where a settled finding of
    /// the step is about it (#10685). Without `--pr` it gives each such text.
    OwnText(OwnTextArgs),
    /// Take or answer the questions of the epic's review (#9563). For the driver
    /// alone, by its handle.
    ///
    /// Without `--answer` it prints a line `ask <name> <file>` for each question
    /// that is open. With `--answer <name> --file <file>` it takes the answer to
    /// one, checks it, and prints what is left. Where the host can't wake the
    /// driver it then waits for the next request, for as long as one call may.
    /// The first line is `request <name>`, `wait: …` or `end: …`.
    #[command(name = "grand-turn")]
    GrandTurn(GrandTurnArgs),
    /// Take the present round of the epic's review as far as it goes (#9563).
    ///
    /// The `session` command starts it as a job, one at a time. It calls the
    /// reviewers, keeps what the driver has to judge, posts the settled findings
    /// and files their children. Asked again it goes on from the records. With
    /// `--lost <launch>` it calls nobody: the named launch, whose end nobody
    /// knows, counts as a failed attempt from then on.
    #[command(name = "grand-review")]
    GrandReview(GrandReviewArgs),
    /// Check the merged result of the epic's review as far as it goes (#9567).
    ///
    /// The `session` command starts it as a job, once a cycle's search is over: for
    /// the cycle's repairs when all of them ended, for PRs that landed after the
    /// last snapshot, and for findings that have no child yet. What is due it
    /// takes from the records. `--lost` is as for `grand-review`.
    #[command(name = "grand-check")]
    GrandCheck(GrandReviewArgs),
    /// List the call forms of a role, `owner`, `session` or `skill`, one a line
    /// (#9558). `--handle <handle>` stands for its run, step or step directory.
    Forms(call_forms::FormsArgs),
    /// Take the epic's resolution as far as it goes (#9568).
    ///
    /// The `session` command starts it as a job, one at a time, once the last cycle
    /// is over. It freezes what is still serious, has the three negotiators choose
    /// what is done about each harm, files each remedy as a child, checks what that
    /// landed, and tells people of what is left. Asked again it goes on from the
    /// records. `--lost` is as in `grand-review`.
    #[command(name = "grand-resolve")]
    GrandResolve(GrandReviewArgs),
    /// Keep a note that several steps share once in the state table (#10051).
    ///
    /// `--name <name> --file <file>` stores its text, or changes it: the steps
    /// that name it and aren't finished get the new text, a finished one keeps
    /// the text it ran with. `--steps <steps>` or `--open` names it in those
    /// steps, in place of its text where a note has it, else after the note;
    /// with `--off` it is taken out of them. `--gather` moves the passages that
    /// notes repeat into shared notes, with every step's whole note unchanged.
    /// `set` and `add` name one as `|<name>|` in the note they write.
    /// Prints `stored <name> <steps it reached>`, `named |<name>| <steps>`,
    /// `left |<name>| <steps>`, or a `gathered <name> <characters> <steps>`
    /// line each and `state table <before> -> <after> characters`.
    #[command(name = "shared-note")]
    SharedNote(SharedNoteArgs),
    /// File one part of a cross-repo step as its own sub-issue (section 3, Plan drafting).
    Split(SplitArgs),
    /// Protocol 2: record an owner's split of its step at the start (#9165).
    ///
    /// Reads `split.md` and each `part-<i>.md` from the step's directory and
    /// checks them all first: a fault prints `split refused <why>` and exits
    /// 1 with nothing posted, filed or changed. So does `split unsettled part
    /// <i>: <why>`, when which issue is a part, or whose, is for a person to
    /// settle. Then posts the split on the step's issue once, files parts 2 up
    /// once each as children of the epic, adds their steps first, adds them to
    /// every dependent of the step, and notes the split on the step. Safe to
    /// run again.
    #[command(name = "split-start")]
    SplitStart(StepOnlyArgs),
    /// Move a step through one transition and sync its child issue (section 3, Transitions).
    Step(StepArgs),
    /// Set columns of a step (section 3, State table).
    Set(SetArgs),
    /// Add a step (section 3, State table).
    Add(AddArgs),
    /// Run the scheduler (section 3, The scheduler).
    Next(RunArgs),
    /// Fill a brief into a file and print the one-line Agent prompt (section 1, Agent topology and The step owner).
    Brief(BriefArgs),
    /// Append one phase line to a step's log (section 1, The step owner).
    Log(LogArgs),
    /// Set an owner's deadline (section 3, Waiting without turns).
    Deadline(DeadlineArgs),
    /// Record an owner hand-back in one operation (section 1, The owner's hand-back). Under
    /// protocol 2 a replay changes nothing, and a forge failure exits 3 with
    /// an `unrecorded` line, to run again; `--reply` records an owner's reply
    /// that came with no hand-back file, when it is in the hand-back's form.
    Record(RecordArgs),
    /// Protocol 2: stop the bgjob jobs left running in one step directory,
    /// or in every step directory of the run, by their registry entries.
    #[command(name = "stop-jobs")]
    StopJobs(StopJobsArgs),
    /// Protocol 2: reconcile the steps a broken session left with what of it may still run (#9777)
    Recover(RecoverArgs),
    /// Check a worker hand-back's counts against its file (section 5, Checks of fixes).
    #[command(name = "check-worker")]
    CheckWorker(CheckWorkerArgs),
    /// Print the next round number of a step directory (section 4, Round files on a PR); under
    /// protocol 2 fetch, then reserve it under the step's round lock.
    Round(RoundArgs),
    /// Post a round file on a PR of the step (section 4, Round files on a PR).
    #[command(name = "round-post")]
    RoundPost(RoundPostArgs),
    /// Restore round files from the step's PRs (section 4, Round files on a PR).
    #[command(name = "round-fetch")]
    RoundFetch(RoundFetchArgs),
    /// Protocol 2: make one reviewer's file the one comment of it that counts.
    #[command(name = "round-adopt")]
    RoundAdopt(RoundAdoptArgs),
    /// Protocol 2: count the step's review rounds and reserve the next, up to 3.
    #[command(name = "round-review")]
    RoundReview(RoundFetchArgs),
    /// Protocol 2: run the step's first review: record its panel, reserve its
    /// round, bind it to the PRs as they are, write each reviewer's brief and
    /// start the job that runs the panel. Again, it goes on in the same round
    /// and gives each reviewer's outcome.
    #[command(name = "review-first")]
    ReviewFirst(ReviewFirstArgs),
    /// Protocol 2: the owner records its completed push, so that the session
    /// can take the step on without it; `keep` when going on is cheaper.
    Transfer(TransferArgs),
    /// Protocol 2: the session takes a transferred step through its CI and
    /// first review, and writes the hand-back they end in.
    Advance(AdvanceArgs),
    /// Protocol 2: what a successor needs of the step, from its records.
    View(StepOnlyArgs),
    /// Protocol 2: count the step's review rounds, reserving nothing.
    #[command(name = "round-count")]
    RoundCount(RoundFetchArgs),
    /// Protocol 2: check a review round's triage and votes, and tally every
    /// item (#9185).
    ///
    /// Reads `triage-<n>.md`, every `findings-<n>-<reviewer>.md` and the vote
    /// files `vote-<n>-<k>-<party>.md` of discussion rounds 1 and 2 from the
    /// step directory, in one scan, and nothing from the forge. Prints one
    /// tab-separated line per item, `item <m> <fix|drop|open> <fix id or ->
    /// <blocking|not blocking|-> <how>`, then any `outage <k> opus due`,
    /// `outage <k> opus voted` or `outage <k> fix` line, the `settled` line,
    /// and `due discuss 1`, `due discuss 2` or `due compile`. Exits 1 with
    /// every fault found and nothing on stdout when a file is out of form.
    Settle(SettleArgs),
    /// Protocol 2: the checks of a round of fixes (#9188): `plan` gives each
    /// finding to its raisers, `substitute` names who checks for a failed
    /// reviewer, and `merge` makes the round's findings file of the checks.
    Checks(checks::ChecksArgs),
    /// Protocol 2: decide alone a finding the panel kept whose last fix is
    /// still short (#9189), or a blocking finding of the check after
    /// agreement whose unchecked last fix is short (#9190).
    ///
    /// Requires `findings-<round>.md` to hold the finding, and a panel round
    /// up to `round` to have kept it unless `round` is the check after
    /// agreement, where the finding must block. Adds `## <finding>. <why>` to
    /// `decided-<round>.md`, logs phase `decided` with `<round> <finding>
    /// <why>`, posts the file as a round file on the step's first PR, and
    /// comments the decision there. Each part is done once, so running it
    /// again with the same finding and words changes nothing; other words
    /// for a decided finding are refused.
    Decide(DecideArgs),
    /// Protocol 2: whether a step's review ran and agreed to the heads it is
    /// about to land (#9191).
    ///
    /// Reads the step's round files, only those this run wrote or fetched
    /// from the step's PRs as the run's own account's comments, its
    /// `cli-usage.tsv`, and the forge where a landed head is not one a review
    /// or check read. Prints one tab-separated line: `reviewed <step> <how>`
    /// (exit 0) or `blocked no review of <head>: <why>` (exit 4). Exits 1,
    /// the reason on stderr, for a step that is none of the run's, heads
    /// that don't match the PRs in number, and a forge read that fails.
    Reviewed(ReviewedArgs),
    /// Make a fresh clone of a step for one agent (#9169).
    Clone(CloneArgs),
    /// Stage a step for one reviewer call and call it (#9179).
    #[command(name = "review-cli")]
    ReviewCli(ReviewCliArgs),
    /// Run a review or check round to its list of findings (#9990).
    ///
    /// Makes every `--call` at once, each with its one retry, and has the
    /// new findings sorted. Prints each call's lines after its reviewer's
    /// name, `sort-findings`' lines, `## <finding>, …: blocking: <title>`
    /// and its text for each finding left to settle, and last
    /// `answered <n> ran <reviewers> failed <reviewers or ->`. Any other last
    /// line is of a round that is not done; the same command goes on with it.
    #[command(name = "review-panel")]
    ReviewPanel(ReviewPanelArgs),
    /// Have an independent judge sort a round's new findings (#9990).
    ///
    /// Prints `call <cli> <attempt> <status>` for each call,
    /// `file <id> <title>` for each older defect `found-sorted` files, and last
    /// `sorted …`, `unfiltered …` when every call failed, or `clean`.
    #[command(name = "sort-findings")]
    SortFindings(SortFindingsArgs),
    /// Wait for CI on one commit (section 6, Wait for CI on one commit).
    #[command(name = "ci-wait")]
    CiWait(CiWaitArgs),
    /// Read what a PR owes before it may merge (#9197).
    #[command(subcommand)]
    Approvals(ApprovalsCommand),
    /// Land a step's PRs at their agreed heads (section 6, The landing's course).
    Land(LandArgs),
    /// Record a landing's outcome (section 6, The landing's course).
    #[command(name = "land-record")]
    LandRecord(LandRecordArgs),
    /// Protocol 3: read again from the forge what the epic landed, and print it
    /// (section 6, What landed).
    Landed(RunArgs),
    /// Protocol 3: freeze what a cycle of the epic's review reads, or make the
    /// frozen trees of a saved snapshot again (section 6, The epic's snapshot
    /// and map).
    #[command(name = "epic-snapshot")]
    EpicSnapshot(EpicSnapshotArgs),
    /// Delete a merged step's clones and their build output.
    Clean(CleanArgs),
    /// Wait for the default branch's CI on a merge commit (section 6, Post-merge).
    #[command(name = "post-merge")]
    PostMerge(PostMergeArgs),
    /// Make a reformat step's PR by script (section 3, Reformat steps).
    #[command(name = "reformat-do")]
    ReformatDo(StepOnlyArgs),
    /// Check a reformat PR against the formatters (section 3, Reformat steps).
    #[command(name = "reformat-check")]
    ReformatCheck(StepOnlyArgs),
    /// Record a reformat verdict, or fall back to the full path (section 3, Reformat steps).
    #[command(name = "reformat-record")]
    ReformatRecord(ReformatRecordArgs),
    /// Run a chore step's guarded actions (section 3, Chore steps).
    Chore(StepOnlyArgs),
    /// Record a skill step's hand-back (section 3, Skill steps).
    #[command(name = "skill-record")]
    SkillRecord(StepOnlyArgs),
    /// Gather a skill step's reports into `reports.md`; wait for targets,
    /// move an answered report aside, or record a relayed one (#9205).
    Reports(ReportsArgs),
    /// The session agent's watcher wait (section 3, Waiting without turns).
    Watch(WatchArgs),
    /// File what a run found and make it a step (section 3, What a run finds).
    Found(Box<FoundArgs>),
    /// File the older defects a step's sorted rounds found, each once (#9990).
    ///
    /// Prints `found`'s lines for each filed now, `kept <round> <id> <issue>`
    /// for one filed before, `unread <why>` for a record that tells nothing.
    #[command(name = "found-sorted")]
    FoundSorted(StepOnlyArgs),
    /// File the older defects that the epic's own review (#9574) or a step's (#9738)
    /// sent to be filed, each once.
    ///
    /// Prints a line for each, that of the epic's after its review's name: `filed`, `kept`, `same`,
    /// `private`, or `look`, `maybe` and `word`, which ask for an answer.
    #[command(name = "file-older")]
    FileOlder(OlderArgs),
    /// Move a todo step's issue out of the run (section 3, What a run finds).
    Move(MoveArgs),
    /// Log an anomaly, and file it when `SKILL_BUGS_REPO` is set (section 3, What a run finds).
    Anomaly(AnomalyArgs),
    /// Measure an agent's last-request context (section 1, Context limits); under protocol 2,
    /// `--step` measures the step's owner and logs the reading (#9170).
    Context(ContextArgs),
    /// Protocol 2: an owner's foreground `bgjob` wait, with its context
    /// reading at a job's first wait (#9170).
    Wait(JobWaitArgs),
    /// Protocol 2: the owner's foreground wait for its fixer's hand-back
    /// file `<step dir>/fixer-<n>.md` (#9175).
    ///
    /// Looks at once, then every `AWAIT_POLL` seconds for at most
    /// `AWAIT_SECONDS`, touching nothing in the step directory. Present: the
    /// file whole, then `await: exit 0`. Absent: `await: running`. At its
    /// first call for a file it first prints the owner's context line, kept
    /// in `<file>.context`. `--ended` looks once, and with no file logs
    /// `handback: fix <n> attempt <k>: ended with no file` and exits 1;
    /// `--attempt <k>` names the attempt a relayed report is of, and a
    /// `--ended` for an attempt already handled prints `await: fix <n>
    /// attempt <k>: handled already` and waits as without it. With no file,
    /// a wait without `--ended` fails the same once the run's transcript
    /// shows the round's fixers of the run's own lineage ended, and ends
    /// `await: end unread: <why>` in place of `await: running` when it
    /// cannot read that (#9444), a fixer with no `"finished": true` whose
    /// files are unchanged for 900 seconds or whose `finished` is not a
    /// boolean included (#9446).
    #[command(name = "await-file")]
    AwaitFile(AwaitFileArgs),
    /// Protocol 2: check a fixer's hand-back file `fixer-<n>.md` and its
    /// answers against `findings-<n>.md` and `decisions-<n>.md` (#9175).
    ///
    /// On success logs `handback: fix <n> <heads> fixed <n> disputed <n>
    /// later <n>`, renames `candidate-answers-<n>.md` to `answers-<n>.md`,
    /// and prints `answers <path>` and `heads <heads>`. On a refusal prints
    /// every fault, exits 1, and renames nothing.
    #[command(name = "fixer-check")]
    FixerCheck(FixerCheckArgs),
    /// Price the session and check the tripwire (section 3, Cost accounting and the tripwire).
    Price(PriceArgs),
    /// Protocol 2: set the run's tripwire limit, kept for its loop, or read
    /// the last pricing's tripwire lines (#9155).
    Tripwire(TripwireArgs),
    /// Write the run's state into the epic and sync its children (section 3, Checkpoints).
    Checkpoint(CheckpointArgs),
    /// Record a session that ended without its last checkpoint from its
    /// transcripts (protocol 2).
    #[command(name = "record-session")]
    RecordSession(RecordSessionArgs),
    /// Sync the epic's child issues (section 3, Child issue sync).
    Sync(RunArgs),
    /// Reopen an issue a person or a push closed while its step was
    /// unfinished, on the operator's word.
    Reopen(ReopenArgs),
    /// Add a waiting row (section 3, The waiting list).
    #[command(name = "waiting-add")]
    WaitingAdd(WaitingAddArgs),
    /// Ask the forge which waiting rows are settled (section 3, The waiting list).
    #[command(name = "waiting-check")]
    WaitingCheck(RunArgs),
    /// Settle a waiting row (section 3, The waiting list).
    #[command(name = "waiting-settle")]
    WaitingSettle(WaitingSettleArgs),
    /// Protocol 2: end an issue step in review whose PRs merged with what no
    /// reviewer read, on the operator's word (#10275).
    ///
    /// The first call asks: it prints `waiting <q> added`. After `loop-answer`
    /// recorded `accept unread`, run it again: it prints `settled <q>` and ends
    /// the step, its review column `-`, naming the unread commits in its note
    /// and on its issue. Any other answer changes nothing.
    #[command(name = "settle-merged")]
    SettleMerged(StepOnlyArgs),
    /// Protocol 3: decide what is open without the operator, once, or give its step up
    /// (#10679).
    ///
    /// It refuses a question that waits at a wall, and one decided before. The decision
    /// and its reason go into the note of each step it holds, and into the hand-back.
    /// With `--give-up` a row holds the step instead, and the rest goes on.
    #[command(name = "settle-alone")]
    SettleAlone(SettleAloneArgs),
    /// Print each waiting row in full; calls no forge and writes nothing.
    #[command(name = "waiting-show")]
    WaitingShow(RunArgs),
    /// Check a continuation's form and keep it (section 1, The session agent).
    Continuation(FileArgs),
    /// Carry the step files a protocol-2 continuation names and print
    /// `ahead` hand-backs (section 1, The session agent).
    #[command(name = "continuation-read")]
    ContinuationRead(ContinuationReadArgs),
    /// Keep what became of an entry of the continuation the run read: that its
    /// action is about to begin, or how it was done (#9791).
    #[command(name = "continuation-mark")]
    ContinuationMark(ContinuationMarkArgs),
    /// Close the epic when everything is done and write the summary (section 1, The session agent).
    Finish(FileArgs),
    /// Start the next session of the loop (section 7, The loop driver).
    #[command(name = "loop-start")]
    LoopStart(LoopStartArgs),
    /// Read a session's hand-back and tell the loop what to do (section 7, The loop driver).
    #[command(name = "loop-end")]
    LoopEnd(LoopEndArgs),
    /// Record the operator's answer to one question (section 7, The loop driver). Under
    /// protocol 2 it also takes the operator's word on a person step: the
    /// ref is the person row's step (#9408).
    #[command(name = "loop-answer")]
    LoopAnswer(LoopAnswerArgs),
    /// Protocol 2: record the operator's standing grant (#9203): every lift
    /// question about an agreed step's PR in the projects of their instruction
    /// `lift approvals for <projects>` settles as a lift, for the loop under
    /// way. Prints `granted <g>
    /// <projects>`.
    #[command(name = "loop-grant")]
    LoopGrant(LoopGrantArgs),
    /// Protocol 2: end every open standing grant of the loop (#9203).
    /// Prints `ended <g>` for each, or `ended none`.
    #[command(name = "loop-hold")]
    LoopHold(LoopHoldArgs),
    /// Go on with a stopped loop whose epic's repository has another name now:
    /// put the new name in the loop, its runs and the epic (#10130). Only the
    /// operator runs it.
    #[command(name = "loop-relocate")]
    LoopRelocate(LoopRelocateArgs),
    /// Whether this larch can go on with a stopped run, for `patch use --epic`.
    MoveCheck(MoveCheckArgs),
    /// Protocol 2: record a message of the operator's for the session
    /// (#9734), refused unless this host's transcript holds it as the
    /// operator's. Prints `word <w>`.
    #[command(name = "loop-word")]
    LoopWord(LoopWordArgs),
    /// Protocol 2: record an agent's report as evidence (#9734), with the
    /// origin the host gives for the agent. Prints `report <r> <from>`.
    #[command(name = "loop-report")]
    LoopReport(LoopReportArgs),
    /// Protocol 2: print the operator's words and the agents' reports that
    /// wait for this run's session, apart (#9734).
    Inbox(InboxArgs),
    /// Answer one head that the migration of an epic from protocol 1 held
    /// (#9141): give its full SHA.
    Migrate(MigrateArgs),
    /// Merge conflicts that are only Markdown table rows, in a clone where a
    /// merge is under way (#9194).
    Rows(RowsArgs),
    /// Merge a PR's current target branch into its branch in the owner's
    /// clone, for a conflict round after agreement (#9195): never a rebase.
    ///
    /// Prints `resolver <git|rows>` and `clean <new head>`, or
    /// `conflicts <paths>` with the merge left in progress; writes the
    /// round's `findings-<n>.md` and records a `conflict` note.
    #[command(name = "merge-target")]
    MergeTarget(MergeTargetArgs),
    /// Give a merge of the target resolved by hand after the last fix a round
    /// of its own, its resolution to be read alone (#9910).
    ///
    /// Writes the reserved round's `findings-<n>.md` and prints
    /// `read <PR> <from> <head> <paths>` for each PR.
    Resolution(ResolutionArgs),
    /// Decide whether the operator's lift of a PR at `--from` carries to a
    /// conflict round's head `--to` (#9202); print `carry <PR> <from> <to>:
    /// carried` or `...: not carried: <why>`, and record it in the step's
    /// `carry-<i>.txt` whenever both heads can be read.
    #[command(name = "lift-carry")]
    LiftCarry(lift_carry::LiftCarryArgs),
    /// Write an operator's rule into the epic's description, quoted, under
    /// `### The operator's rules` (#9160).
    ///
    /// The rule's text comes from `--file`, else from standard input. Prints
    /// `rule written <epic>`, or `rule there <epic>` when the section already
    /// holds the entry, tab-separated.
    Rule(RuleArgs),
    /// Protocol 2: set a project's `Parallel:` limit in the epic's
    /// description and for the run's next pass of `next` (#10081).
    ///
    /// Prints `parallel written <project> <n>`, or `parallel there …` when
    /// the epic's line says so already, tab-separated.
    Parallel(ParallelArgs),
    /// Protocol 2: the id by which `SendMessage` reaches a step's owner or
    /// the session agent at work, as `agent <id> <description>` (#10081).
    #[command(name = "agent-id")]
    AgentId(AgentIdArgs),
    /// Probe the review panel's CLIs against `reviewers.tsv` (#9176).
    Reviewers(ReviewersArgs),
    /// Print the per-step cost table of the run's session, or with `--all`
    /// of every session of the epic (#9156).
    ///
    /// Reads the run's state, its session priced now (else its costs
    /// comment), the epic's trusted costs and timeline comments, and each
    /// PR's size; writes nothing. Prints a first line naming the sessions
    /// and what is unknown, then the table in a code fence. Exits 1 on a run
    /// with no state or a costs comment it can't read.
    Table(TableArgs),
    /// Print a step's review panel, the recorded one again (#9990).
    Panel(PanelArgs),
    /// Protocol 2: tally one round of a work outside steps (#9184).
    ///
    /// Reads each named reviewer's `answer-<round>-<cli>.md` in
    /// `steps/@<qref>/`; a reviewer with none whose retry failed is out and
    /// counts for no one. Prints `answer <cli> agreed|open <k>|out` per
    /// reviewer, then `agreed <round>`, `open <round> next <round + 1>`, or
    /// at round 3 `capped 3 question <ref>` after adding the points still
    /// open, with each reviewer's position, as a question (`capped 3
    /// operator` with `--cap-rule`). An ended work prints `ended <how>`.
    #[command(name = "work-round")]
    WorkRound(WorkRoundArgs),
}

#[derive(Args)]
pub struct WorkRoundArgs {
    #[arg(long)]
    run: PathBuf,
    /// The operator's question the work answers, `q<n>`.
    #[arg(long)]
    work: String,
    #[arg(long)]
    round: u32,
    /// The reviewers the operator named, comma-separated.
    #[arg(long)]
    reviewers: String,
    /// The operator's agreement rule: all, all-but-one or majority.
    #[arg(long, default_value = "all")]
    rule: String,
    /// The operator said what happens at the cap: add no question.
    #[arg(long)]
    cap_rule: bool,
}

#[derive(Args)]
pub struct ParallelArgs {
    #[arg(long)]
    run: PathBuf,
    /// The project's path, as the epic's `Parallel:` line gives it.
    #[arg(long)]
    project: String,
    /// How many of its steps may be under way at once, 1 or more.
    #[arg(long)]
    n: usize,
}

#[derive(Args)]
pub struct AgentIdArgs {
    #[arg(long, requires = "step")]
    run: Option<PathBuf>,
    /// The step whose newest owner is sought.
    #[arg(long, requires = "run")]
    step: Option<String>,
    /// The loop directory, for the session agent under way.
    #[arg(long = "loop", conflicts_with = "run", required_unless_present = "run")]
    dir: Option<PathBuf>,
    /// The host's session directory, in place of the recorded one.
    #[arg(long)]
    transcripts: Option<PathBuf>,
}

#[derive(Args)]
pub struct RuleArgs {
    /// The epic: `owner/repo#n`, `group&iid`, a URL of either, or a bare number.
    #[arg(long)]
    epic: String,
    /// What the rule covers, one line with no tab and no `|` (`step s4`, `the run`).
    #[arg(long)]
    scope: String,
    /// The question the rule answered (`q3`), or `-`.
    #[arg(long)]
    question: String,
    /// The day the operator gave it, `YYYY-MM-DD`; today in UTC by default.
    #[arg(long)]
    date: Option<String>,
    /// The rule's text; standard input without it.
    #[arg(long)]
    file: Option<PathBuf>,
}

#[derive(Args)]
pub struct PanelArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// A reviewer a run's rule adds to every review of the step, whatever its
    /// risk (`fable`); repeatable, each printed once.
    #[arg(long = "add")]
    add: Vec<String>,
}

#[derive(Args)]
pub struct TableArgs {
    /// The session's run directory.
    #[arg(long)]
    run: PathBuf,
    /// Every session of the epic, from its costs comments.
    #[arg(long)]
    all: bool,
}

#[derive(Args)]
pub struct ReviewersArgs {
    /// Also append each line to `<run>/reviewers.log` with its UTC time, and
    /// hold the run's epic to the account and identities it began with.
    #[arg(long)]
    run: Option<PathBuf>,
    /// Go on with the epic under this session's account in place of the
    /// earlier one, only when the operator said so. Each reviewer starts a
    /// new conversation.
    #[arg(long, requires = "run")]
    replace_account: bool,
}

#[derive(Args)]
pub struct ReportsArgs {
    /// The skill step's directory, holding `reports/` and `reports.md`.
    #[arg(long)]
    step_dir: PathBuf,
    /// Gather until each target has a report, at most `AWAIT_SECONDS`:
    /// targets comma-separated, or `none`.
    #[arg(long, conflicts_with_all = ["answered", "relayed"])]
    wait: Option<String>,
    /// Gather, then move this target's report aside before it is answered.
    #[arg(long, conflicts_with = "relayed")]
    answered: Option<String>,
    /// Record the report of this target that came by message, from `--file`.
    #[arg(long, requires = "file")]
    relayed: Option<String>,
    /// The relayed report's file.
    #[arg(long, requires = "relayed")]
    file: Option<PathBuf>,
    /// Protocol 3: a project that the skill will change, before its first
    /// change there: records where its default branch stands.
    #[arg(long, conflicts_with_all = ["wait", "answered", "relayed"])]
    project: Option<String>,
}

#[derive(Args)]
pub struct RunArgs {
    /// The session's run directory.
    #[arg(long)]
    run: PathBuf,
}

#[derive(Args)]
pub struct SessionArgs {
    #[arg(long)]
    run: PathBuf,
    /// The request whose Agent call was made.
    #[arg(long, requires = "agent", conflicts_with_all = ["failed", "done"])]
    started: Option<String>,
    /// The id of the agent that call started.
    #[arg(long, requires = "started")]
    agent: Option<String>,
    /// The request whose Agent call made no agent.
    #[arg(long, requires = "why", conflicts_with = "done")]
    failed: Option<String>,
    /// What the host answered to that call, or to the declined one.
    #[arg(long)]
    why: Option<String>,
    /// The action that a call was for which the host, or a person, declined.
    #[arg(long, requires_all = ["why", "call"], conflicts_with_all = ["started", "failed", "done", "host"])]
    declined: Option<String>,
    /// That call: the verb or the tool, without its arguments.
    #[arg(long, requires = "declined")]
    call: Option<String>,
    /// The line of the inbox that it was about, by its id.
    #[arg(long, requires = "declined")]
    word: Option<String>,
    /// The steps that can't go on without the call, or that the line's words forbid.
    #[arg(long, requires = "declined")]
    holds: Option<String>,
    /// The job whose result is recorded.
    #[arg(long)]
    done: Option<String>,
    /// Whether this session can message an agent whose turn has ended.
    #[arg(long, value_enum, conflicts_with_all = ["started", "failed", "done"])]
    host: Option<HostMode>,
    /// Only pauses are left: wait in this call for up to nine minutes.
    #[arg(long)]
    rest: bool,
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum HostMode {
    /// It has a tool for that, such as `SendMessage`.
    Wakes,
    /// It has none: an owner waits in its turn.
    Waits,
}

#[derive(Args)]
pub struct OwnerTurnArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// End the turn: the file with what the next one, or a successor, has to
    /// know. It replaces the account of the turn before.
    #[arg(long)]
    account: Option<PathBuf>,
}

#[derive(Args)]
pub struct OwnTextArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The PR whose title and description are replaced.
    #[arg(long, requires = "text")]
    pr: Option<String>,
    /// The file with the new text: the title, a blank line, the description.
    #[arg(long, requires = "pr")]
    text: Option<PathBuf>,
    /// A PR or an issue that a finding names and that stays as it is: larch replaces no
    /// text of an issue and no comment, and a PR's words may be right.
    #[arg(long)]
    left: Option<String>,
}

#[derive(Args)]
pub struct GrandTurnArgs {
    #[arg(long)]
    run: PathBuf,
    /// Whose driver answers, `@cycle-<n>`.
    #[arg(long)]
    step: String,
    /// Which of the cycle's drivers answers, from 1.
    #[arg(long)]
    attempt: u32,
    /// The question's name, as its `ask` line has it.
    #[arg(long, requires = "file")]
    answer: Option<String>,
    /// The file with the answer.
    #[arg(long, requires = "answer")]
    file: Option<PathBuf>,
}

#[derive(Args)]
pub struct OlderArgs {
    #[arg(long)]
    run: PathBuf,
    /// The review that is meant: `@cycle-1` or a step. Without it all of the epic's own.
    #[arg(long)]
    step: Option<String>,
    /// What the agent says of the filings that wait: under `## <round> <claim>` the lines
    /// `at: <issues that it read>`, `same: <the one that is the defect>`, and for words
    /// of its own `title:`, `failure:` and `evidence: <kind> <where>: <what>`.
    #[arg(long, requires = "step")]
    looked: Option<PathBuf>,
}

#[derive(Args)]
pub struct GrandReviewArgs {
    #[arg(long)]
    run: PathBuf,
    /// A launch whose end nobody knows, as the job named it.
    #[arg(long)]
    lost: Vec<String>,
}

#[derive(Args, Default)]
pub struct SharedNoteArgs {
    #[arg(long)]
    run: PathBuf,
    /// The shared note's name: letters, digits, `.`, `_`, `-`.
    #[arg(long, required_unless_present = "gather")]
    name: Option<String>,
    /// A file with its text, which is kept on one line.
    #[arg(long)]
    file: Option<PathBuf>,
    /// The steps to name it in, comma-separated.
    #[arg(long, value_delimiter = ',')]
    steps: Vec<String>,
    /// Every step that isn't finished.
    #[arg(long, conflicts_with = "steps")]
    open: bool,
    /// Take it out of the steps instead.
    #[arg(long, conflicts_with = "file")]
    off: bool,
    /// Move the passages that several notes repeat into shared notes.
    #[arg(long, conflicts_with_all = ["name", "file", "steps", "open", "off"])]
    gather: bool,
}

#[derive(Args)]
pub struct StepOnlyArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
}

#[derive(Args)]
pub struct CleanArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// Protocol 2: PRs of the step the state does not list yet,
    /// comma-separated, read while the state lists none.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
}

/// The `approvals` verbs.
#[derive(Subcommand)]
pub enum ApprovalsCommand {
    /// Print what one PR at a head owes before it may merge, read from its
    /// own base branch: `none`, `lift <what>` or `kept <why>`.
    ///
    /// Prints one line and exits 0; writes nothing. Exits 1 on a malformed
    /// argument.
    Read(ApprovalsReadArgs),
    /// Put back what a killed or failed GitLab approval lift left: the state
    /// files given, or with none every leftover in the state directory.
    ///
    /// Prints one line a file, `<word> <state file> [<detail>]`, then its
    /// `merged, left`, `auto-merge not set again` and `merged in the window`
    /// lines. Exits 3 when any file is `left`, otherwise 0. Run it from a
    /// clone on the lift's GitLab host.
    Restore(ApprovalsRestoreArgs),
}

#[derive(Args)]
pub struct ApprovalsRestoreArgs {
    /// A state file to restore; repeatable.
    #[arg(long)]
    state: Vec<PathBuf>,
}

#[derive(Args)]
pub struct ApprovalsReadArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    pr: String,
    /// The head the PR must have, 40 hex.
    #[arg(long)]
    head: String,
}

#[derive(Args)]
pub struct LandArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// Protocol 2: the step's PRs, in order, when its owner lands it before
    /// the state records them. Comes with `--heads`.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
    /// Protocol 2: the agreed head of each `--prs` PR, 40 hex, in the same order.
    #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
    heads: Vec<String>,
    /// Protocol 2: run every check the landing makes and merge nothing; one
    /// line a PR. Writes nothing and takes no lock. Refused under protocol 1.
    #[arg(long)]
    check: bool,
}

#[derive(Args)]
pub struct RecordArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// Protocol 2: the reply of the step's newest owner's Agent call, which
    /// came with no hand-back recorded.
    #[arg(long)]
    reply: Option<PathBuf>,
    /// Protocol 2: check the reply's form alone, changing nothing.
    #[arg(long, requires = "reply")]
    check: bool,
}

#[derive(Args)]
pub struct RecoverArgs {
    #[arg(long)]
    run: PathBuf,
    /// The question whose recorded answer says the agents it names stopped.
    #[arg(long)]
    confirmed: Option<String>,
}

#[derive(Args)]
pub struct StopJobsArgs {
    #[arg(long)]
    run: PathBuf,
    /// The one step whose jobs to stop; every step of the run without it.
    #[arg(long)]
    step: Option<String>,
}

#[derive(Args)]
pub struct FileArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    file: PathBuf,
}

#[derive(Args)]
pub struct ContinuationReadArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    file: Option<PathBuf>,
}

#[derive(Args)]
pub struct ContinuationMarkArgs {
    #[arg(long)]
    run: PathBuf,
    /// The entry's number, as `continuation-read` prints it.
    #[arg(long)]
    entry: usize,
    /// Its action is about to begin.
    #[arg(long, required_unless_present = "done", conflicts_with = "done")]
    begun: bool,
    /// How it was done.
    #[arg(long)]
    done: Option<String>,
}

#[derive(Args)]
pub struct StartRunArgs {
    #[arg(long)]
    scratch: PathBuf,
    #[arg(long)]
    epic: String,
    #[arg(long)]
    session: u32,
    /// The run's protocol, which must be given: the one that `loop-start` printed.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=3))]
    protocol: u8,
    /// Protocol 2: the loop driver's transcript (`<id>.jsonl`), as
    /// `loop-start` resolved it; else found by `CLAUDE_CODE_SESSION_ID`.
    #[arg(long)]
    transcript: Option<PathBuf>,
    /// Protocol 2: the session's id, as `loop-start` printed it; it names
    /// the run directory and keys the session's comments.
    #[arg(long, requires = "loop_dir")]
    session_id: Option<String>,
    /// Protocol 2: the loop directory, as `loop-start` printed it.
    #[arg(long = "loop", requires = "session_id")]
    loop_dir: Option<PathBuf>,
    /// Protocol 2: the limited run's `<n>/<since>`, as `loop-start`
    /// printed its `limit` line (#9161).
    #[arg(long)]
    limit: Option<String>,
}

#[derive(Args)]
pub struct DraftArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    file: PathBuf,
    /// Where each blocker comes from, and why: `<step>`, `<blocker>`,
    /// `stated|ordered|inferred|merge_after|dropped` and the reason or `-`,
    /// tab-separated. The forge's blocking links are read and kept anyway.
    #[arg(long)]
    blockers: Option<PathBuf>,
    /// The operator declared no skill steps.
    #[arg(long)]
    no_skill_steps: bool,
}

#[derive(Args)]
pub struct SplitArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long)]
    project: String,
    #[arg(long)]
    title: String,
    #[arg(long)]
    body_file: PathBuf,
}

#[derive(Args)]
pub struct StepArgs {
    #[arg(long)]
    run: PathBuf,
    /// start, review, agreed, merged, close, already-done, give-up, or drop;
    /// under protocol 2 also done.
    operation: String,
    step: String,
    /// The PR of `already-done`, or the one-line why of `done`.
    argument: Option<String>,
    /// Protocol 3, for `done` in place of a why: the question whose recorded answer ends
    /// the step, or `-` to ask it.
    #[arg(long, conflicts_with = "argument", allow_hyphen_values = true)]
    answer: Option<String>,
}

#[derive(Args)]
pub struct SetArgs {
    #[arg(long)]
    run: PathBuf,
    step: String,
    /// `<column>=<value>` pairs.
    #[arg(required = true)]
    fields: Vec<String>,
    /// Allow a lower first-review count.
    #[arg(short = 'f')]
    force: bool,
}

#[derive(Args)]
pub struct AddArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long)]
    kind: String,
    #[arg(long)]
    issue: Option<String>,
    #[arg(long)]
    blocked_by: Option<String>,
    #[arg(long)]
    merge_after: Option<String>,
    #[arg(long)]
    note: Option<String>,
    /// Insert the step as row 1.
    #[arg(long)]
    first: bool,
}

/// `brief --number`: a whole number. Its refusal says what the number is,
/// since a discussion's files are named `<round>-<k>`.
fn brief_number(text: &str) -> Result<u32, String> {
    text.parse().map_err(|_| {
        "want one whole number, a round's or a successor's; for --role discuss the review round \
         alone, as 1 for discuss-1-1.md"
            .to_owned()
    })
}

#[derive(Args)]
pub struct BriefArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long, required_unless_present = "work", default_value = "")]
    step: String,
    /// Protocol 2: the operator's question (`q<n>`) whose work outside
    /// steps the agent does, in place of `--step` (#9184).
    #[arg(long)]
    work: Option<String>,
    /// owner, implementer, reviewer, fixer, checker, or skill; under
    /// protocol 2 also discuss.
    #[arg(long)]
    role: String,
    #[arg(long)]
    template: PathBuf,
    /// Why a step with a predecessor gets a new owner.
    #[arg(long)]
    why: Option<String>,
    /// A round number for a reviewer, fixer or checker, or a successor's
    /// number. A checker's is the round of the findings checked, not the
    /// check's own; a discussion's is the review round alone.
    #[arg(long, value_parser = brief_number)]
    number: Option<u32>,
    /// A file whose text fills `{{context}}`, or the context line of
    /// `{{note_line}}` or `{{context_line}}`; refused for a template with
    /// none of them.
    #[arg(long)]
    context_file: Option<PathBuf>,
    /// A file whose text fills `{{findings}}`; refused for a template
    /// without it.
    #[arg(long)]
    findings_file: Option<PathBuf>,
    /// `key=value` fills.
    #[arg(long = "set")]
    values: Vec<String>,
    /// Protocol 2: the plan's words for the step's size, written as the
    /// `size:` line that opens `{{context}}`.
    #[arg(long)]
    size: Option<String>,
    /// Protocol 2: the reviewer CLI (`codex`, `cursor`, `opus` or `fable`)
    /// a review's, discussion vote's or check's brief is for.
    #[arg(long)]
    reviewer: Option<String>,
}

#[derive(Args)]
pub struct LogArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long)]
    phase: String,
    #[arg(long)]
    text: String,
}

#[derive(Args)]
pub struct DeadlineArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long, default_value_t = 10)]
    minutes: u64,
    /// The owner waits on CI.
    #[arg(long)]
    ci: bool,
    /// The owner is late: ask it to stop, give its fixer more time, or say
    /// whether the step's agents have ended.
    #[arg(long, conflicts_with_all = ["minutes", "ci"])]
    late: bool,
}

/// The arguments of `check-worker`'s other forms, which clap refuses with
/// protocol 2's `--kind compiled --dir --round`.
const COMPILED_CONFLICTS: [&str; 12] = [
    "file",
    "counts",
    "run",
    "step",
    "fixed",
    "disputed",
    "later",
    "findings",
    "decisions",
    "blocking",
    "not_blocking",
    "only",
];

#[derive(Args)]
pub struct CheckWorkerArgs {
    /// The worker's file: findings and answers.
    #[arg(long, required_unless_present = "dir", conflicts_with_all = ["dir", "round"])]
    file: Option<PathBuf>,
    /// findings or answers; under protocol 2 also compiled and checked.
    #[arg(long)]
    kind: String,
    /// The claimed counts, comma-separated: version 58's form, and protocol
    /// 2's `findings`.
    #[arg(long, conflicts_with_all = ["dir", "round"])]
    counts: Option<String>,
    /// Protocol 2's compiled: the step directory, inside a run's `steps`.
    #[arg(long, requires = "round", conflicts_with_all = COMPILED_CONFLICTS)]
    dir: Option<PathBuf>,
    /// Protocol 2's compiled: the review round whose list to check.
    #[arg(
        long,
        requires = "dir",
        conflicts_with_all = COMPILED_CONFLICTS,
        value_parser = clap::value_parser!(u32).range(1..)
    )]
    round: Option<u32>,
    /// The run; its protocol says which form applies. Protocol 2's `answers`
    /// needs it.
    #[arg(long, requires = "step")]
    run: Option<PathBuf>,
    #[arg(long, requires = "run")]
    step: Option<String>,
    /// Protocol 2's `answers`: the claimed counts of each kind.
    #[arg(long)]
    fixed: Option<usize>,
    #[arg(long)]
    disputed: Option<usize>,
    #[arg(long)]
    later: Option<usize>,
    /// Protocol 2's `answers`: the findings file they answer; `checked`:
    /// the findings file checked, in its step directory.
    #[arg(long)]
    findings: Option<PathBuf>,
    /// Protocol 2's `answers`: the owner's decisions a fixer's answers follow.
    #[arg(long, requires = "findings")]
    decisions: Option<PathBuf>,
    /// Protocol 2's `answers`: the step's PRs, to hold the answers to their
    /// heads as the landing will.
    #[arg(long, requires_all = ["run", "findings"])]
    prs: Option<String>,
    /// Protocol 2's `checked`: the claimed blocking count.
    #[arg(long)]
    blocking: Option<u32>,
    /// Protocol 2's `checked`: the claimed not-blocking count.
    #[arg(long)]
    not_blocking: Option<u32>,
    /// Protocol 2's `checked`: the findings the check was given,
    /// comma-separated.
    #[arg(long)]
    only: Option<String>,
}

#[derive(Args)]
pub struct RoundArgs {
    /// A step directory: version 58's form, which reserves nothing.
    #[arg(long, required_unless_present = "run", conflicts_with_all = ["run", "step", "prs"])]
    dir: Option<PathBuf>,
    #[arg(long, requires = "step")]
    run: Option<PathBuf>,
    #[arg(long, requires = "run")]
    step: Option<String>,
    /// PRs of the step the state does not list yet, comma-separated.
    #[arg(long, value_delimiter = ',', requires = "run")]
    prs: Vec<String>,
}

#[derive(Args)]
pub struct RoundPostArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The file's name in the step directory.
    #[arg(long)]
    file: String,
    /// What the file is; protocol 1 needs it, protocol 2 says it from the name.
    #[arg(long)]
    what: Option<String>,
    /// The PR to post on. Protocol 2 needs it; protocol 1 takes the step's
    /// first PR, before the state records it or as recorded.
    #[arg(long)]
    pr: Option<String>,
    /// Protocol 2: the question about this pending post the operator answered.
    #[arg(long)]
    answered: Option<String>,
    /// With `--answered`: the id of the comment the operator named.
    #[arg(long, requires = "answered", conflicts_with = "again")]
    comment: Option<String>,
    /// With `--answered`: the operator allowed one more post.
    #[arg(long, requires = "answered")]
    again: bool,
}

#[derive(Args)]
pub struct RoundFetchArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// Protocol 2: PRs of the step the state does not list yet, comma-separated.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
}

#[derive(Args)]
pub struct ReviewFirstArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The step's PRs in order, lowest of a stack first, comma-separated. A
    /// later call may leave them out: they are the open preparation's.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
    /// A reviewer the operator added (`fable`); repeatable.
    #[arg(long = "add")]
    add: Vec<String>,
    /// A file whose text each reviewer's brief gets after the step's note. A
    /// later call writes the briefs again, so it gives the file again.
    #[arg(long)]
    context_file: Option<PathBuf>,
    /// Whose call is `uncertain`, a reviewer or `sort`, the judge: count that
    /// call as a failed attempt, as the `uncertain` line says; repeatable.
    #[arg(long)]
    spent: Vec<String>,
    /// Protocol 3: the owner's clone, on the branch of the change; once for each
    /// change, the lowest of a stack first. Only the first call needs it.
    #[arg(long)]
    clone: Vec<PathBuf>,
    /// Protocol 3: a file with the title, in its first line, and the description
    /// that the PR of a change is to have; once for each change without a PR.
    #[arg(long)]
    pr_text: Vec<PathBuf>,
    /// Protocol 3: the branch that a change without a PR goes to; once for each,
    /// in their order. Without one it is the project's default branch.
    #[arg(long)]
    target: Vec<String>,
    /// Protocol 3: the owner's answer is to this request, by the name that a call
    /// gave it.
    #[arg(long, requires = "answer")]
    request: Option<String>,
    /// Protocol 3: the file with the owner's answer.
    #[arg(long, requires = "request")]
    answer: Option<PathBuf>,
    /// Run the panel here: what the job that `review-first` starts is given.
    #[arg(long, hide = true)]
    in_job: bool,
}

#[derive(Args)]
pub struct TransferArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The step's PRs in order, comma-separated.
    #[arg(long, value_delimiter = ',', required = true)]
    prs: Vec<String>,
    /// Each PR's pushed head, 40 hexadecimal digits, comma-separated.
    #[arg(long, value_delimiter = ',', required = true)]
    heads: Vec<String>,
    /// The engineering evidence, under its fixed headings.
    #[arg(long)]
    file: PathBuf,
    /// A reviewer the operator added; repeatable.
    #[arg(long = "add")]
    add: Vec<String>,
    #[arg(long)]
    transcripts: Option<PathBuf>,
}

#[derive(Args)]
pub struct AdvanceArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The job that runs it, for the record.
    #[arg(long, default_value = "-")]
    job: String,
    /// Set the step's transfer and operation aside instead, for this reason:
    /// an owner then goes on as after any other hand-back.
    #[arg(long)]
    drop: Option<String>,
}

#[derive(Args)]
pub struct ReviewedArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The step's PRs in the state's order, comma-separated.
    #[arg(long, value_delimiter = ',', required = true)]
    prs: Vec<String>,
    /// One head per PR, comma-separated: 40 hexadecimal digits, or `-` for a
    /// merged PR.
    #[arg(
        long,
        value_delimiter = ',',
        required = true,
        allow_hyphen_values = true
    )]
    heads: Vec<String>,
    /// One merge commit per PR, comma-separated, `-` for none (the default).
    #[arg(long, value_delimiter = ',', allow_hyphen_values = true)]
    merged: Vec<String>,
    /// Fetch the step's round files from all its PRs first when its files
    /// show no review or hold files carried from an earlier run directory.
    #[arg(long)]
    fetch: bool,
}

#[derive(Args)]
pub struct RoundAdoptArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The PR whose comments settle the file.
    #[arg(long)]
    pr: String,
    /// The reviewer's file's name in the step directory.
    #[arg(long)]
    file: String,
}

#[derive(Args)]
pub struct SettleArgs {
    /// The step directory.
    #[arg(long)]
    dir: PathBuf,
    /// The review round `n` whose triage to settle.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    round: u32,
}

#[derive(Args)]
pub struct DecideArgs {
    /// The step directory, inside a run's `steps`.
    #[arg(long)]
    dir: PathBuf,
    /// The round `q` of the findings that hold the finding short: the
    /// check of the panel's last fix, the panel's own list, or the check
    /// after agreement.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    round: u32,
    /// The finding's number.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    finding: u32,
    /// Why the owner decides it so, one line.
    #[arg(long)]
    why: String,
    /// The step's first PR, while the state lists none for the step.
    #[arg(long)]
    pr: Option<String>,
}

#[derive(Args)]
pub struct CloneArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The step's PRs in order, comma-separated, in place of the state's.
    #[arg(long)]
    prs: Option<String>,
    /// The branch to check out when no PR is unmerged.
    #[arg(long)]
    branch: Option<String>,
}

#[derive(Args, Clone, Debug)]
pub struct SortFindingsArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    #[arg(long)]
    round: u32,
    /// The step's PRs in order, comma-separated.
    #[arg(long)]
    prs: String,
    /// The judge's clone, at the PRs' branches.
    #[arg(long)]
    clone: PathBuf,
    /// `sort`: count the judge's `uncertain` call as a failed attempt, as the
    /// `uncertain` line says.
    #[arg(long)]
    spent: Option<String>,
}

#[derive(Args, Clone, Debug)]
pub struct ReviewPanelArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// review or check.
    #[arg(long)]
    role: String,
    #[arg(long)]
    round: u32,
    /// The step's PRs in order, comma-separated.
    #[arg(long)]
    prs: String,
    /// One reviewer's call, given once for each: `<cli>`, or for a check
    /// `<cli>:<findings>` as `checks plan` prints them and
    /// `<substitute>/<reviewer>:<findings>`; its filled-in brief; its own
    /// clone.
    #[arg(long, num_args = 3, value_names = ["REVIEWER", "BRIEF", "CLONE"], required = true)]
    call: Vec<String>,
    /// A check's findings file.
    #[arg(long)]
    findings: Option<PathBuf>,
    /// A check's answers file.
    #[arg(long)]
    answers: Option<PathBuf>,
    /// A check's heads the fix started from, one per PR, `-` for a merged PR.
    #[arg(long, allow_hyphen_values = true)]
    before: Option<String>,
    /// As `review-cli` takes it.
    #[arg(long)]
    paths: Option<String>,
    /// Whose call is `uncertain`, a reviewer or `sort`, the judge: count that
    /// call as a failed attempt, as the `uncertain` line says; repeatable.
    #[arg(long)]
    spent: Vec<String>,
}

/// `review-cli`'s options, every one checked by the command itself so a
/// malformed or missing one is a refusal (exit 1), never clap's exit 2.
#[derive(Args, Clone, Debug, Default)]
pub struct ReviewCliArgs {
    #[arg(long)]
    run: Option<PathBuf>,
    #[arg(long)]
    step: Option<String>,
    /// The reviewer: codex, cursor, opus or fable.
    #[arg(long)]
    cli: Option<String>,
    /// review, discuss or check.
    #[arg(long)]
    role: Option<String>,
    /// The filled-in brief, staged as brief.md.
    #[arg(long)]
    brief: Option<PathBuf>,
    /// The reviewer's own clone, with every PR branch of the step.
    #[arg(long)]
    clone: Option<PathBuf>,
    /// `<n>` for a review or check, `<n>-<k>` (k 1 or 2) for a vote.
    #[arg(long)]
    round: Option<String>,
    /// 1, or 2 for the one retry.
    #[arg(long)]
    attempt: Option<String>,
    /// The step's PRs in order, lowest of a stack first, comma-separated.
    #[arg(long)]
    prs: Option<String>,
    /// A check's findings file.
    #[arg(long)]
    findings: Option<PathBuf>,
    /// A check's answers file.
    #[arg(long)]
    answers: Option<PathBuf>,
    /// A check's heads the fix started from, one per PR, `-` for a merged PR.
    #[arg(long, allow_hyphen_values = true)]
    before: Option<String>,
    /// The findings a check is limited to, comma-separated.
    #[arg(long)]
    only: Option<String>,
    /// The reviewer whose findings a substitute (`--cli`) checks.
    #[arg(long = "for")]
    for_cli: Option<String>,
    /// A vote's discussion thread.
    #[arg(long)]
    thread: Option<PathBuf>,
    /// The only paths `diff-<i>.patch` holds, comma-separated: all that a
    /// scripted reformat's recheck found beyond the formatters (#9789).
    #[arg(long)]
    paths: Option<String>,
    /// The PR the reviewer's file is posted on.
    #[arg(long)]
    post: Option<String>,
    /// Protocol 2: the operator's question (`q<n>`) whose work outside
    /// steps the call reviews, in place of `--step` (#9184).
    #[arg(long)]
    work: Option<String>,
    /// The work's inputs, comma-separated files, staged beside `brief.md`.
    #[arg(long)]
    inputs: Option<String>,
}

#[derive(Args)]
pub struct CiWaitArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    pr: String,
    /// The head commit; under protocol 2 its full 40-digit SHA.
    #[arg(long)]
    head: String,
    /// Start the PR's CI once when its head has a CI configuration and no
    /// pipeline (protocol 2 only).
    #[arg(long)]
    start: bool,
    /// End a red only once no job runs any more, so that it names every
    /// failed one, or at the wait's limit. It retries no job: run it after a
    /// wait that ended red (protocol 2 only).
    #[arg(long)]
    ended: bool,
    /// Log the wait's `wait` and `pipeline` lines in this step's log
    /// (protocol 2 only).
    #[arg(long)]
    step: Option<String>,
}

#[derive(Args)]
pub struct LandRecordArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The landing's output file.
    #[arg(long)]
    file: PathBuf,
}

#[derive(Args)]
pub struct PostMergeArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    project: String,
    #[arg(long)]
    commit: String,
    /// The commit was red and is reported: the issue `<project>#<n>`, or the
    /// run's anomaly `A<n>`. Waits for nothing.
    #[arg(long)]
    reported: Option<String>,
}

#[derive(Args)]
pub struct ReformatRecordArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The do or check output file.
    #[arg(long)]
    file: PathBuf,
}

#[derive(Args)]
pub struct WatchArgs {
    #[arg(long)]
    run: PathBuf,
    /// The Claude Code session directory holding `subagents/`.
    #[arg(long)]
    transcripts: Option<PathBuf>,
    /// Protocol 2: a wait while winding down, which ends neither on a trip
    /// nor on an unpriced session.
    #[arg(long)]
    tripped: bool,
}

/// What `found` does otherwise for a child that repairs an epic's findings
/// (#9566): a title tells no issue then, only `--issue` or the marker.
#[derive(Clone)]
struct Repairs {
    /// The new step's note, which names the findings.
    note: String,
    /// Where it is kept that the issue is about to be made, and then which it is: a
    /// creation whose reply was lost isn't made again at once, and a run without the
    /// step finds the issue.
    pending: PathBuf,
    /// The names of the findings, a line each.
    findings: String,
    /// One of them is kept private, whether or not its text is on this machine.
    private: bool,
    /// The private texts that the new step's directory has before the step can
    /// start, by file name.
    kept: Vec<(String, String)>,
}

#[derive(Args, Clone, Default)]
pub struct FoundArgs {
    #[arg(long)]
    run: PathBuf,
    /// bug, work, or person.
    #[arg(long)]
    kind: String,
    /// The step it was found in; under protocol 2 also `-` for none.
    #[arg(long)]
    step: String,
    #[arg(long)]
    project: String,
    #[arg(long)]
    title: String,
    #[arg(long)]
    body_file: PathBuf,
    /// The merged step it is a bug of (protocol 1).
    #[arg(long)]
    bug_of: Option<String>,
    /// Protocol 2, required: the merged step it is a bug of, or `none`.
    #[arg(long)]
    against: Option<String>,
    /// Protocol 2: labels for a new issue, comma-separated (`bug` is added
    /// once for a bug).
    #[arg(long)]
    labels: Option<String>,
    /// Protocol 2: the new step's name, else `b<n>`, `w<n>` or `p<n>`.
    #[arg(long)]
    name: Option<String>,
    /// Protocol 2: the new step's `blocked_by`, comma-separated steps, each
    /// may be `<step>:agreed`.
    #[arg(long)]
    blocked_by: Option<String>,
    /// Protocol 2: the new step's `merge_after`, as `--blocked-by`.
    #[arg(long)]
    merge_after: Option<String>,
    /// Protocol 2: comment on this issue number of `--project`, open and with
    /// exactly `--title`; no title search is made.
    #[arg(long)]
    issue: Option<u64>,
    /// The body's own line that tells a retry the filing is there already.
    #[arg(skip)]
    marker: Option<String>,
    /// What the repair child of an epic's review is filed with.
    #[arg(skip)]
    repairs: Option<Repairs>,
    /// The landed commit of `--project` whose red default-branch CI the bug
    /// is: `post-merge` gave its result.
    #[arg(long)]
    commit: Option<String>,
    /// Steps a person step holds.
    #[arg(long)]
    holds: Option<String>,
    /// File it outside the epic: no step, and no child of the epic.
    #[arg(long, conflicts_with_all = ["name", "blocked_by", "merge_after", "holds", "commit"])]
    outside: bool,
}

#[derive(Args)]
pub struct MoveArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The epic it moves to; none takes it out of this epic alone.
    #[arg(long)]
    to: Option<String>,
}

#[derive(Args)]
pub struct AnomalyArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long, required_unless_present_any = ["entry", "open"])]
    what: Option<String>,
    #[arg(long = "where", required_unless_present_any = ["entry", "open"])]
    place: Option<String>,
    #[arg(long, required_unless_present_any = ["entry", "open"])]
    instead: Option<String>,
    /// Under `/run-and-debug` (#9915), as the options below: the description
    /// of the agent that met the bug of larch.
    #[arg(long)]
    by: Option<String>,
    /// The step it was met on.
    #[arg(long)]
    step: Option<String>,
    /// The step can't go on without its repair.
    #[arg(long)]
    blocking: bool,
    /// Keep it out of the epic: a suspected security problem or private
    /// evidence.
    #[arg(long)]
    private: bool,
    /// The entry `A<n>` or `P<n>` whose issue `--filed` names. No option of
    /// a report goes with it: the entry's kind says whether it is published.
    #[arg(long, requires = "filed", conflicts_with_all = ["what", "place", "instead", "by", "step", "blocking", "private", "open"])]
    entry: Option<String>,
    /// Its issue `<owner>/<repo>#<n>`, the entry it repeats, or
    /// `none: <why>` when it was no bug of larch.
    #[arg(long, requires = "entry")]
    filed: Option<String>,
    /// List the notices with no issue yet.
    #[arg(long, conflicts_with_all = ["what", "place", "instead", "by", "step", "blocking", "private"])]
    open: bool,
}

#[derive(Args)]
pub struct ContextArgs {
    #[arg(long)]
    run: PathBuf,
    /// The agent's description.
    #[arg(long, required_unless_present = "step", conflicts_with = "step")]
    description: Option<String>,
    /// Protocol 2: measure this step's owner, and log the reading as the
    /// step's `context` note.
    #[arg(long, conflicts_with = "driver")]
    step: Option<String>,
    #[arg(long)]
    transcripts: Option<PathBuf>,
    /// Measure against `DRIVER_CONTEXT` instead of `CONTEXT`.
    #[arg(long)]
    driver: bool,
}

#[derive(Args)]
pub struct JobWaitArgs {
    #[arg(long)]
    run: PathBuf,
    /// The step whose owner waits; its directory is the job's tmpdir.
    #[arg(long)]
    step: String,
    /// The `bgjob` job's step name.
    #[arg(long)]
    job: String,
    #[arg(long)]
    transcripts: Option<PathBuf>,
}

#[derive(Args)]
pub struct AwaitFileArgs {
    #[arg(long)]
    run: PathBuf,
    /// The step whose owner waits.
    #[arg(long)]
    step: String,
    /// The fixer's hand-back file: `<step dir>/fixer-<n>.md`.
    #[arg(long)]
    file: PathBuf,
    /// The fixer's call has ended: look once, and fail with no file.
    #[arg(long)]
    ended: bool,
    /// The fixer attempt `--ended` is of, from the relayed report: 1, or 2
    /// for the successor. Default: the round's newest.
    #[arg(long, requires = "ended", value_parser = clap::value_parser!(u32).range(1..=2))]
    attempt: Option<u32>,
    #[arg(long)]
    transcripts: Option<PathBuf>,
}

#[derive(Args)]
pub struct FixerCheckArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    step: String,
    /// The round of `findings-<n>.md` the fixer answers.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    round: u32,
    /// The step's PRs, or those the state does not list yet, comma-separated.
    #[arg(long, value_delimiter = ',')]
    prs: Vec<String>,
}

#[derive(Args)]
pub struct PriceArgs {
    #[arg(long, required_unless_present = "date")]
    run: Option<PathBuf>,
    #[arg(long)]
    transcripts: Option<PathBuf>,
    /// Print the date the prices were read, and nothing else.
    #[arg(long)]
    date: bool,
}

#[derive(Args)]
pub struct TripwireArgs {
    #[arg(long)]
    run: PathBuf,
    /// The new limit in dollars a step.
    #[arg(long)]
    set: Option<String>,
}

#[derive(Args)]
pub struct CheckpointArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    transcripts: Option<PathBuf>,
    /// Record a session that died without its last checkpoint, with no averages.
    #[arg(long)]
    late: bool,
    /// The epic closed: drop the continuation block.
    #[arg(long)]
    epic_closed: bool,
    /// Protocol 2: one line for the session row's note (no tab, no `|`).
    #[arg(long)]
    note: Option<String>,
}

#[derive(Args)]
pub struct RecordSessionArgs {
    /// The epic the session ran.
    #[arg(long)]
    epic: String,
    /// The session's number.
    #[arg(long)]
    session: u32,
    /// The session's run directory: its key, number, anomalies and drain.
    #[arg(long, required_unless_present = "key", conflicts_with = "key")]
    run: Option<PathBuf>,
    /// The session's key, when its run directory is gone.
    #[arg(long)]
    key: Option<String>,
    /// The loop driver's transcript, when neither the run nor a binding names it.
    #[arg(long)]
    transcript: Option<PathBuf>,
    /// One line for the session row's note (no tab, no `|`).
    #[arg(long)]
    note: String,
}

#[derive(Args)]
pub struct ReopenArgs {
    #[arg(long)]
    run: PathBuf,
    /// The step whose issue a person closed; required, as the operator's word.
    #[arg(long)]
    person: Option<String>,
}

#[derive(Args)]
pub struct WaitingAddArgs {
    #[arg(long)]
    run: PathBuf,
    /// approval, decision, person, or question; author under protocol 2.
    #[arg(long)]
    kind: String,
    /// The ref; a question takes the next q<n>. Under protocol 2 a
    /// question's q<n> retries the add that gave it, and `-` takes the next.
    #[arg(long, default_value = "")]
    reference: String,
    #[arg(long, default_value = "-")]
    holds: String,
    #[arg(long)]
    why: String,
    /// Protocol 2: bind the question to this PR of an agreed step it holds,
    /// at the head the step is agreed at (#9202).
    #[arg(long)]
    lift: Option<String>,
    /// Protocol 3: the wall that a question waits at: login, money, access, approval,
    /// person or order.
    #[arg(long, conflicts_with = "lift")]
    wall: Option<String>,
}

#[derive(Args)]
pub struct SettleAloneArgs {
    #[arg(long)]
    run: PathBuf,
    /// The question of the waiting list that it settles.
    #[arg(long, conflicts_with_all = ["step", "asked"])]
    question: Option<String>,
    /// The step that something is open of, or `-`.
    #[arg(long, requires = "asked")]
    step: Option<String>,
    /// What is open, in a line.
    #[arg(long, requires = "step")]
    asked: Option<String>,
    #[arg(long, required_unless_present = "give_up")]
    decision: Option<String>,
    /// Hold the step, and go on with the rest.
    #[arg(long, conflicts_with = "decision")]
    give_up: bool,
    #[arg(long)]
    why: String,
}

#[derive(Args)]
pub struct WaitingSettleArgs {
    #[arg(long)]
    run: PathBuf,
    #[arg(long)]
    reference: String,
    /// Protocol 1: the answer to log (`-` when not given). Protocol 2
    /// refuses it for every row: a question or person row's answer is the
    /// operator's words recorded by `loop-answer`, and no other row takes
    /// one.
    #[arg(long)]
    answer: Option<String>,
    /// Protocol 2: settle a question bound to this PR on the operator's
    /// recorded `lift`, writing the run's lift of it (#9202).
    #[arg(long)]
    lift: Option<String>,
    /// Protocol 2: settle a question or person row that has no recorded
    /// answer, because it is no longer asked; the why is logged (#9734).
    #[arg(long, conflicts_with = "lift")]
    withdrawn: Option<String>,
}

#[derive(Args)]
pub struct LoopStartArgs {
    #[arg(long)]
    scratch: PathBuf,
    #[arg(long)]
    epic: String,
    /// A continuation file for the first pass.
    #[arg(long)]
    continuation: Option<PathBuf>,
    /// Protocol 2: the loop driver's transcript (`<id>.jsonl`); else found
    /// by `CLAUDE_CODE_SESSION_ID`.
    #[arg(long)]
    transcript: Option<PathBuf>,
    /// Protocol 2: start a limited run of at most this many steps (#9161).
    #[arg(long)]
    limit: Option<String>,
    /// The checks of the loop's runs are urgent, from here on (#10413).
    #[arg(long)]
    asap: bool,
    /// A person starts or resumes the loop with this session (#10622).
    #[arg(long)]
    by_person: bool,
    /// The lifecycle context of the skill that invoked this one: under
    /// `/run-and-debug` the session reports larch's bugs as it works (#9915).
    #[arg(long)]
    parent_context: Option<PathBuf>,
}

#[derive(Args)]
pub struct MigrateArgs {
    #[arg(long)]
    scratch: PathBuf,
    #[arg(long)]
    epic: String,
    /// Read and resolve, but write nothing.
    #[arg(long)]
    dry_run: bool,
    /// The step a held head belongs to.
    #[arg(long)]
    step: String,
    /// `<PR>=<full SHA>`: the answer to the step's held head.
    #[arg(long)]
    head: String,
}

#[derive(Args)]
pub struct LoopEndArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The operator cancelled the invocation: a loop that would go on stops
    /// as `cancelled` (protocol 2).
    #[arg(long)]
    cancel: bool,
    /// The host, or the operator, has said that the session's agent ended or
    /// never started, whatever the host's records show (#10624).
    #[arg(long)]
    ended: bool,
}

#[derive(Args)]
pub struct LoopAnswerArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The question's `q<n>`, or under protocol 2 a person row's step.
    #[arg(long, required_unless_present = "open", requires = "answer")]
    reference: Option<String>,
    #[arg(long, allow_hyphen_values = true, requires = "reference")]
    answer: Option<String>,
    /// Only print those of these questions, comma-separated, that the running
    /// session still waits for, as `loop-end` prints them, or `none`.
    #[arg(long, conflicts_with_all = ["reference", "answer", "grant"])]
    open: Option<String>,
    /// `lift` or `hold`: required for a question bound to a PR's head
    /// (protocol 2), refused for any other.
    #[arg(long, value_parser = ["lift", "hold"])]
    grant: Option<String>,
}

#[derive(Args)]
pub struct LoopGrantArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The projects, comma-separated, each in its forge's path form.
    #[arg(long)]
    projects: String,
    /// The operator's words, verbatim; they must name every project.
    #[arg(long, allow_hyphen_values = true)]
    words: String,
}

#[derive(Args)]
pub struct MoveCheckArgs {
    #[arg(long)]
    epic: String,
    /// The stopped run's loop directory.
    #[arg(long)]
    at: PathBuf,
}

#[derive(Args)]
pub struct LoopHoldArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The operator's words, verbatim.
    #[arg(long, allow_hyphen_values = true)]
    words: String,
}

#[derive(Args)]
pub struct LoopRelocateArgs {
    /// The loop's directory, as `loop-end` named it.
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The repository's old name, when it is a step's and not the epic's own.
    #[arg(long)]
    from: Option<String>,
    /// The repository's present name, `<owner>/<repo>`.
    #[arg(long)]
    to: String,
    /// Check everything and say what would change, without changing it.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
pub struct LoopWordArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The operator's whole message, verbatim.
    #[arg(long, allow_hyphen_values = true)]
    words: String,
}

#[derive(Args)]
pub struct LoopReportArgs {
    #[arg(long = "loop")]
    dir: PathBuf,
    /// The reporting agent's id, from its notice.
    #[arg(long)]
    agent: String,
    /// The report, verbatim.
    #[arg(long, allow_hyphen_values = true)]
    report: String,
}

#[derive(Args)]
pub struct InboxArgs {
    #[arg(long)]
    run: PathBuf,
    /// The `w<n>`, `r<n>` and notice rows acted on, comma-separated: marked, and
    /// not printed again.
    #[arg(long, value_delimiter = ',')]
    done: Vec<String>,
}

/// A verb's result: its output lines and exit code.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Outcome {
    pub lines: Vec<String>,
    pub code: u8,
}

impl Outcome {
    pub const fn ok(lines: Vec<String>) -> Self {
        Self { lines, code: 0 }
    }

    pub const fn with_code(lines: Vec<String>, code: u8) -> Self {
        Self { lines, code }
    }
}

pub type Verb = Result<Outcome, String>;

/// Dispatch one verb.
pub fn run(command: ImplementEpicCommand) -> ExitCode {
    let ends = matches!(
        command,
        ImplementEpicCommand::LoopStart(_) | ImplementEpicCommand::LoopEnd(_)
    );
    let result = dispatch(command);
    if ends && let Some(line) = refused_terminal(&result) {
        println!("{line}");
    }
    // Some verbs refuse with a result of their own.
    let refused = result.as_ref().map_or(true, |outcome| outcome.code == 1);
    let said = result.is_err();
    let result = result.map_err(|why| call_forms::hide_values(&why));
    let code = emit(result.map(|mut outcome| {
        if refused {
            for line in &mut outcome.lines {
                *line = call_forms::hide_values(line);
            }
        }
        outcome
    }));
    let beside = if refused {
        call_forms::beside(said)
    } else {
        Vec::new()
    };
    for line in beside {
        eprintln!("{}", handles::shown(&line));
    }
    code
}

/// The `terminal` line beside the refusal of a `loop-start` or `loop-end`,
/// which ends the driver's invocation (#9795).
fn refused_terminal<T>(result: &Result<T, String>) -> Option<String> {
    let failed = larch_core::implement_epic::looping::Terminal::Failed;
    result.is_err().then(|| failed.line())
}

/// The line that tells a refusal. It alone says `refused`: an error that names
/// its verb begins `<verb>: `.
fn refusal(error: &str) -> String {
    format!(
        "refused {}",
        handles::shown(&error.replace(['\r', '\n'], " "))
    )
}

/// Print a verb's lines on stdout and exit with its code, or print
/// `refused <why>` on stderr and exit 1.
pub fn emit(result: Verb) -> ExitCode {
    let mut stdout = std::io::stdout().lock();
    match result {
        Ok(outcome) => {
            for line in &outcome.lines {
                let _ = writeln!(stdout, "{}", handles::shown(line));
            }
            ExitCode::from(outcome.code)
        }
        Err(error) => {
            eprintln!("{}", refusal(&error));
            ExitCode::from(1)
        }
    }
}

/// Refuse a verb of a cancelled session's agent (#10628), by its handle or `--run`. What
/// ends its work goes on: a job, which stops by itself where it may, and the verbs that
/// stop jobs, clean, count costs or set the limit.
fn refuse_cancelled(command: &ImplementEpicCommand) -> Result<(), String> {
    use ImplementEpicCommand as C;
    if matches!(
        command,
        C::Land(_)
            | C::Advance(AdvanceArgs { drop: None, .. })
            | C::ReviewFirst(ReviewFirstArgs { in_job: true, .. })
            | C::Chore(_)
            | C::ReformatDo(_)
            | C::ReformatCheck(_)
            | C::EpicSnapshot(_)
            | C::GrandReview(_)
            | C::GrandCheck(_)
            | C::GrandResolve(_)
            | C::PostMerge(PostMergeArgs { reported: None, .. })
            | C::CheckWorker(_)
            | C::StopJobs(_)
            | C::Clean(_)
            | C::Price(_)
            | C::RecordSession(_)
            | C::Tripwire(_)
    ) {
        return Ok(());
    }
    let Some(Ok(run)) = named_run(command).map(Run::open) else {
        return Ok(());
    };
    if !ledger::is_cancelled(&run)? {
        return Ok(());
    }
    Err(format!(
        "session {} has ended, since {}: end your turn, and start, send, push and write nothing more",
        run.session().0,
        ledger::CANCELLATION
    ))
}

fn dispatch(command: ImplementEpicCommand) -> Verb {
    refuse_protocol(&command)?;
    refuse_cancelled(&command)?;
    if let Some(root) = installation::admit_verb(&command)? {
        return Err(installation::hand_over(&root));
    }
    recovering::admit(&command)?;
    unfinished::admit(&command)?;
    progress::admit_work(&command)?;
    landed::before(&command)?;
    let step = round_names::step_of(&command);
    round_names::in_result(step, landed::after(command, dispatch_verb))
}

/// The protocol check before each command, the one place that refuses for all
/// of them, before anything is read further or written: a run, its loop or a
/// loop whose `protocol` file holds none that this larch runs or that differ, a
/// new run of such a protocol, and version 58's `round --dir`. `loop-start`, `loop-relocate` and `migrate`
/// check the loop they find.
fn refuse_protocol(command: &ImplementEpicCommand) -> Result<(), String> {
    use ImplementEpicCommand as C;
    match command {
        C::StartRun(args) => {
            bindings::runs().check("the run asked for", args.protocol)?;
        }
        // Version 58's call.
        C::Round(RoundArgs { dir: Some(_), .. }) => {
            return bindings::runs().check("`round --dir`", 1);
        }
        _ => {}
    }
    if let Some(dir) = named_loop(command) {
        return check_loop_pin(dir);
    }
    // A path that is no run directory is left to the verb to refuse.
    let Some(Ok(run)) = named_run(command).map(Run::open) else {
        return Ok(());
    };
    // Processes are stopped whatever became of the loop.
    match loop_driver::loop_dir_of(&run) {
        Some(dir) if dir.join("epic").is_file() && !matches!(command, C::StopJobs(_)) => {
            check_run_of(&dir, &run.dir)
        }
        _ => check_pin(&run.dir).map(drop),
    }
}

/// Refuse the run directory `run` of the loop directory `dir` unless this larch
/// runs the protocol that both are pinned to.
///
/// # Errors
/// That refusal.
fn check_run_of(dir: &Path, run: &Path) -> Result<(), String> {
    let (of_run, of_loop) = (check_pin(run)?, check_pin(dir)?);
    bindings::runs()
        .agreed(&[
            (&run.display().to_string(), Some(of_run)),
            (&dir.display().to_string(), Some(of_loop)),
        ])
        .map(drop)
}

/// The loop directory a verb names. `loop-relocate` checks its own.
fn named_loop(command: &ImplementEpicCommand) -> Option<&Path> {
    use ImplementEpicCommand as C;
    match command {
        C::StartRun(args) => args.loop_dir.as_deref(),
        C::LoopEnd(args) => Some(&args.dir),
        C::LoopAnswer(args) => Some(&args.dir),
        C::LoopGrant(args) => Some(&args.dir),
        C::LoopHold(args) => Some(&args.dir),
        C::LoopWord(args) => Some(&args.dir),
        C::LoopReport(args) => Some(&args.dir),
        C::MoveCheck(args) => Some(&args.at),
        C::AgentId(args) => args.dir.as_deref(),
        _ => None,
    }
}

/// Refuse the loop directory `dir` unless this larch runs its protocol.
///
/// # Errors
/// That refusal, for a directory that is no loop's too.
fn check_loop_pin(dir: &Path) -> Result<(), String> {
    if !dir.join("epic").is_file() {
        return Err(format!("{} is no loop directory", dir.display()));
    }
    check_pin(dir).map(drop)
}

/// The protocol of the run or loop directory `dir`, which its `protocol` file
/// holds.
///
/// # Errors
/// Refuses one of a protocol that this larch doesn't run, or whose file is
/// lost or damaged, and the file error.
pub fn check_pin(dir: &Path) -> Result<u8, String> {
    let path = dir.join("protocol");
    let what = dir.display().to_string();
    let found = match fs::read_to_string(&path) {
        Ok(text) => {
            let pin = text.strip_suffix('\n').unwrap_or(&text);
            let exact = |protocol: &NonZeroU8| pin == protocol.to_string();
            match pin.parse().ok().filter(exact) {
                Some(protocol) => {
                    let protocol = protocol.get();
                    return bindings::runs().check(&what, protocol).map(|()| protocol);
                }
                None => format!("holds `{}`", pin.escape_debug()),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "is missing".to_owned(),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    Err(bindings::runs().pin_refused(&what, &found))
}

/// The run of `check-worker`: its compiled form names it by the step directory
/// alone.
fn checked_run(args: &CheckWorkerArgs) -> Option<&Path> {
    let of_step = || args.dir.as_deref()?.parent().and_then(Path::parent);
    args.run.as_deref().or_else(of_step)
}

/// The run directory a verb names.
#[allow(clippy::too_many_lines)] // One table, a line for each verb.
fn named_run(command: &ImplementEpicCommand) -> Option<&Path> {
    use ImplementEpicCommand as C;
    match command {
        C::Draft(DraftArgs { run, .. })
        | C::Session(SessionArgs { run, .. })
        | C::SharedNote(SharedNoteArgs { run, .. })
        | C::Split(SplitArgs { run, .. })
        | C::SplitStart(StepOnlyArgs { run, .. })
        | C::Step(StepArgs { run, .. })
        | C::Set(SetArgs { run, .. })
        | C::Add(AddArgs { run, .. })
        | C::Show(RunArgs { run, .. })
        | C::Next(RunArgs { run, .. })
        | C::Landed(RunArgs { run, .. })
        | C::EpicSnapshot(EpicSnapshotArgs { run, .. })
        | C::Sync(RunArgs { run, .. })
        | C::WaitingCheck(RunArgs { run, .. })
        | C::WaitingShow(RunArgs { run, .. })
        | C::Brief(BriefArgs { run, .. })
        | C::Log(LogArgs { run, .. })
        | C::Record(RecordArgs { run, .. })
        | C::Checkpoint(CheckpointArgs { run, .. })
        | C::Deadline(DeadlineArgs { run, .. })
        | C::StopJobs(StopJobsArgs { run, .. })
        | C::Recover(RecoverArgs { run, .. })
        | C::RoundPost(RoundPostArgs { run, .. })
        | C::RoundFetch(RoundFetchArgs { run, .. })
        | C::RoundReview(RoundFetchArgs { run, .. })
        | C::RoundCount(RoundFetchArgs { run, .. })
        | C::ReviewFirst(ReviewFirstArgs { run, .. })
        | C::OwnerTurn(OwnerTurnArgs { run, .. })
        | C::OwnText(OwnTextArgs { run, .. })
        | C::GrandTurn(GrandTurnArgs { run, .. })
        | C::GrandReview(GrandReviewArgs { run, .. })
        | C::GrandCheck(GrandReviewArgs { run, .. })
        | C::GrandResolve(GrandReviewArgs { run, .. })
        | C::Transfer(TransferArgs { run, .. })
        | C::Advance(AdvanceArgs { run, .. })
        | C::View(StepOnlyArgs { run, .. })
        | C::RoundAdopt(RoundAdoptArgs { run, .. })
        | C::Reviewed(ReviewedArgs { run, .. })
        | C::Clone(CloneArgs { run, .. })
        | C::CiWait(CiWaitArgs { run, .. })
        | C::Approvals(ApprovalsCommand::Read(ApprovalsReadArgs { run, .. }))
        | C::Land(LandArgs { run, .. })
        | C::LandRecord(LandRecordArgs { run, .. })
        | C::Clean(CleanArgs { run, .. })
        | C::PostMerge(PostMergeArgs { run, .. })
        | C::ReformatDo(StepOnlyArgs { run, .. })
        | C::ReformatCheck(StepOnlyArgs { run, .. })
        | C::ReformatRecord(ReformatRecordArgs { run, .. })
        | C::Chore(StepOnlyArgs { run, .. })
        | C::SkillRecord(StepOnlyArgs { run, .. })
        | C::SettleMerged(StepOnlyArgs { run, .. })
        | C::Watch(WatchArgs { run, .. })
        | C::FoundSorted(StepOnlyArgs { run, .. })
        | C::FileOlder(OlderArgs { run, .. })
        | C::Move(MoveArgs { run, .. })
        | C::Anomaly(AnomalyArgs { run, .. })
        | C::Context(ContextArgs { run, .. })
        | C::Parallel(ParallelArgs { run, .. })
        | C::Wait(JobWaitArgs { run, .. })
        | C::AwaitFile(AwaitFileArgs { run, .. })
        | C::FixerCheck(FixerCheckArgs { run, .. })
        | C::Tripwire(TripwireArgs { run, .. })
        | C::Reopen(ReopenArgs { run, .. })
        | C::WaitingAdd(WaitingAddArgs { run, .. })
        | C::SettleAlone(SettleAloneArgs { run, .. })
        | C::WaitingSettle(WaitingSettleArgs { run, .. })
        | C::Inbox(InboxArgs { run, .. })
        | C::Continuation(FileArgs { run, .. })
        | C::Finish(FileArgs { run, .. })
        | C::ContinuationRead(ContinuationReadArgs { run, .. })
        | C::ContinuationMark(ContinuationMarkArgs { run, .. })
        | C::MergeTarget(MergeTargetArgs { run, .. })
        | C::Resolution(ResolutionArgs { run, .. })
        | C::Panel(PanelArgs { run, .. })
        | C::SortFindings(SortFindingsArgs { run, .. })
        | C::ReviewPanel(ReviewPanelArgs { run, .. })
        | C::WorkRound(WorkRoundArgs { run, .. })
        | C::Table(TableArgs { run, .. }) => Some(run),
        C::LiftCarry(args) => Some(&args.run),
        C::Found(args) => Some(&args.run),
        C::Round(RoundArgs { run, .. })
        | C::ReviewCli(ReviewCliArgs { run, .. })
        | C::Price(PriceArgs { run, .. })
        | C::RecordSession(RecordSessionArgs { run, .. })
        | C::Reviewers(ReviewersArgs { run, .. })
        | C::Rows(RowsArgs { run, .. })
        | C::AgentId(AgentIdArgs { run, .. }) => run.as_deref(),
        C::CheckWorker(args) => checked_run(args),
        C::Settle(SettleArgs { dir, .. })
        | C::Decide(DecideArgs { dir, .. })
        | C::Reports(ReportsArgs { step_dir: dir, .. }) => dir.parent().and_then(Path::parent),
        C::Checks(args) => checks::run_of(args),
        // The loop verbs are `named_loop`'s; the rest name no run.
        // No catch-all: a new verb must be placed here.
        C::StartRun(_)
        | C::Forms(_)
        | C::LoopStart(_)
        | C::LoopEnd(_)
        | C::LoopAnswer(_)
        | C::LoopGrant(_)
        | C::LoopHold(_)
        | C::LoopRelocate(_)
        | C::MoveCheck(_)
        | C::LoopWord(_)
        | C::LoopReport(_)
        | C::Migrate(_)
        | C::Rule(_)
        | C::Approvals(ApprovalsCommand::Restore(_)) => None,
    }
}

/// `next`: the scheduler's lines, those of a red default branch first.
fn next_steps(run: &Run) -> Verb {
    if session_command::repairs_nothing(run)? {
        // Asking takes the repair on.
        return steps::next(run);
    }
    let is_gitlab = binding::is_gitlab(&run.epic());
    let enter = |project: &str| {
        let paused = |issues: &[String]| red_main::pauses(run, project, issues);
        let was_tried = red_main::tries_of(run, &project.to_ascii_lowercase())? > 0;
        let paused: Option<Paused<'_>> = was_tried.then_some(&paused);
        enter_for_epic(project, is_gitlab, paused)
    };
    let session = session_process().map(drop);
    let is_open = |project: &str, issue: u64| is_open_for_epic(project, is_gitlab, issue);
    let is_green = |project: &str| is_green_for_epic(project, is_gitlab);
    red_main::before_steps(
        run,
        steps::next(run)?,
        session,
        &enter,
        (&is_open, &is_green),
    )
}

#[allow(clippy::too_many_lines)] // One table, a line for each verb.
fn dispatch_verb(command: ImplementEpicCommand) -> Verb {
    use ImplementEpicCommand as C;
    match command {
        C::StartRun(args) => checkpoint::start_run(&args),
        C::Draft(args) => steps::draft(&args),
        C::Show(args) => steps::show(&args),
        C::Session(args) => session_command::session(&args),
        C::Forms(args) => Ok(call_forms::forms(&args)),
        C::SharedNote(args) => shared_note::shared_note(&args),
        C::Split(args) => steps::split(&args),
        C::SplitStart(args) => splitting::split_start(&args),
        C::Step(args) => steps::step(&args),
        C::Set(args) => steps::set(&args),
        C::Add(args) => steps::add(&args),
        C::Next(args) => next_steps(&Run::open(&args.run)?),
        C::Brief(args) => steps::brief(&args),
        C::Log(args) => steps::log(&args),
        C::Deadline(args) => steps::deadline(&args),
        C::Record(args) => replying::record(&args),
        C::StopJobs(args) => replying::stop_jobs(&args),
        C::Recover(args) => recovering::recover(&args),
        C::CheckWorker(args) => steps::check_worker(&args),
        C::Round(args) => round_files::round(&args),
        C::RoundPost(args) => round_files::round_post(&args),
        C::RoundFetch(args) => round_files::round_fetch(&args),
        C::RoundAdopt(args) => round_files::round_adopt(&args),
        C::RoundReview(args) => round_files::round_review(&args),
        C::ReviewFirst(args) => review_first::review_first(&args),
        C::OwnerTurn(args) => one_owner::owner_turn(&args),
        C::OwnText(args) => own_text::own_text(&args),
        C::GrandTurn(args) => epic_driver::turn(&args),
        C::GrandReview(args) => epic_driver::review(&args),
        C::GrandCheck(args) => epic_check::check(&args),
        C::GrandResolve(args) => epic_resolution::resolve(&args),
        C::Transfer(args) => advancing::transfer(&args),
        C::Advance(args) => advancing::advance(&args),
        C::View(args) => advancing::view(&args),
        C::RoundCount(args) => round_files::round_count(&args),
        C::Settle(args) => steps::settle(&args),
        C::Checks(args) => checks::checks(&args),
        C::Decide(args) => deciding::decide(&args),
        C::Reviewed(args) => reviewing::reviewed(&args),
        C::Clone(args) => clone::clone_verb(&args),
        C::ReviewCli(args) => review_cli::review_cli_verb(&args),
        C::ReviewPanel(args) => review_cli::panel::review_panel_verb(&args),
        C::SortFindings(args) => review_cli::sorting::sort_findings_verb(&args),
        C::CiWait(args) => landing::ci_wait_verb(&args),
        C::Approvals(ApprovalsCommand::Read(args)) => approvals::approvals_read(&args),
        C::Approvals(ApprovalsCommand::Restore(args)) => approvals::approvals_restore(&args),
        C::Land(args) => landing::land_verb(&args),
        C::LandRecord(args) => landing::land_record(&args),
        C::Landed(args) => landed::landed(&args),
        C::EpicSnapshot(args) => epic_snapshot::snapshot_verb(&args),
        C::Clean(args) => cleaning::clean(&args),
        C::PostMerge(args) => landing::post_merge_verb(&args),
        C::ReformatDo(args) => scripted::reformat_do(&args),
        C::ReformatCheck(args) => scripted::reformat_check(&args),
        C::ReformatRecord(args) => scripted::reformat_record(&args),
        C::Chore(args) => scripted::chore(&args),
        C::SkillRecord(args) => steps::skill_record(&args),
        C::Reports(args) => reports::reports(&args),
        C::Watch(args) => watching::watch(&args),
        C::Found(args) => steps::found(&args),
        C::FoundSorted(args) => finding::sorted::found_sorted(&args),
        C::FileOlder(args) => finding::judged::of_epic::file_older(&args),
        C::Move(args) => steps::move_out(&args),
        C::Anomaly(args) => steps::anomaly(&args),
        C::Context(args) => watching::context(&args),
        C::Wait(args) => watching::job_wait(&args),
        C::AwaitFile(args) => fixing::await_file(&args),
        C::FixerCheck(args) => fixing::fixer_check(&args),
        C::Price(args) => watching::price(&args),
        C::Tripwire(args) => watching::tripwire_verb(&args),
        C::Checkpoint(args) => checkpoint::checkpoint_verb(&args),
        C::RecordSession(args) => record_session::record_session(&args),
        C::Sync(args) => checkpoint::sync_verb(&args),
        C::Reopen(args) => checkpoint::reopen(&args),
        C::WaitingAdd(args) => steps::waiting_add(&args),
        C::SettleAlone(args) => deciding_alone::settle_alone(&args),
        C::WaitingCheck(args) => checkpoint::waiting_check(&args),
        C::WaitingSettle(args) => steps::waiting_settle(&args),
        C::SettleMerged(args) => settling_merged::settle_merged(&args),
        C::WaitingShow(args) => waitlist::waiting_show(&args),
        C::Continuation(args) => steps::continuation(&args),
        C::ContinuationRead(args) => carrying::read(&args.run, args.file.as_deref()),
        C::ContinuationMark(args) => instructions::mark(&args),
        C::Finish(args) => checkpoint::finish(&args),
        C::LoopStart(args) => looping::start(&args),
        C::LoopEnd(args) => looping::end(&args),
        C::LoopAnswer(args) => looping::answer(&args),
        C::LoopGrant(args) => granting::grant(&args),
        C::LoopHold(args) => granting::hold(&args),
        C::LoopRelocate(args) => relocating::relocate(&args, &binding::Pace::real()),
        C::MoveCheck(args) => moving::check(&args),
        C::LoopWord(args) => origins::word(&args),
        C::LoopReport(args) => origins::report(&args),
        C::Inbox(args) => origins::inbox(&args),
        C::Migrate(args) => migrating::migrate(&args),
        C::Rows(args) => rows::rows(&args),
        C::MergeTarget(args) => merge_target::merge_target_verb(&args),
        C::Resolution(args) => resolving::resolution(&args),
        C::LiftCarry(args) => lift_carry::lift_carry(&args),
        C::Rule(args) => rule::rule(&args),
        C::Parallel(args) => pacing::parallel(&args),
        C::AgentId(args) => addressing::agent_id_of(&args),
        C::Reviewers(args) => reviewers::reviewers(args.run.as_deref(), args.replace_account),
        C::Panel(args) => steps::panel(&args),
        C::WorkRound(args) => work::work_round(&args),
        C::Table(args) => cost_table::table_verb(&args),
    }
}

/// A limited run's `<n>/<since>` (#9161), in the run and the loop directory.
pub const LIMIT_FILE: &str = "limit";
/// The steps a limited run has counted, one per line (#9161).
pub const COUNTED_FILE: &str = "counted";

#[cfg(test)]
thread_local! {
    /// How many times this thread read and parsed the state of a run.
    static TABLES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One session's run directory.
#[derive(Clone, Debug)]
pub struct Run {
    pub dir: PathBuf,
}

/// The run's record that its session winds down: the first drain's time and context,
/// where one began it.
const DRAINING: &str = "draining";

/// `path` as one argument of a command that is printed for an agent, or filled into its
/// brief.
fn argument(path: &Path) -> String {
    shell_quote(&path.display().to_string())
}

/// How a brief of `protocol` has a path: as an [`argument`], and as it is in those of
/// protocol 2, which have their own quotes.
fn brief_place(protocol: u8) -> fn(&Path) -> String {
    if larch_core::implement_epic::protocol::quotes_paths(protocol) {
        argument
    } else {
        |path| path.display().to_string()
    }
}

impl Run {
    /// Open an existing run directory.
    ///
    /// # Errors
    /// Refuses a directory that holds no `epic` file.
    pub fn open(dir: &Path) -> Result<Self, String> {
        if !dir.join("epic").is_file() {
            return Err(format!("{} is no run directory", dir.display()));
        }
        Ok(Self {
            dir: real_dir(dir)?,
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// A file's text, or empty when it is missing.
    #[must_use]
    pub fn read(&self, name: &str) -> String {
        read_unchanged(&self.path(name)).unwrap_or_default()
    }

    /// A file that writes build on: its text, empty when it is missing.
    ///
    /// # Errors
    /// Names the file when it is there but can't be read.
    pub fn read_kept(&self, name: &str) -> Result<String, String> {
        granting::read_ledger(&self.path(name))
    }

    /// [`Self::read_kept`] of a table that one command reads often: it is read
    /// once from the disk while it does not change.
    ///
    /// # Errors
    /// As [`Self::read_kept`].
    fn read_table(&self, name: &str) -> Result<String, String> {
        read_unchanged(&self.path(name)).or_else(|_| self.read_kept(name))
    }

    /// Write a file atomically.
    ///
    /// # Errors
    /// Names the file that could not be written.
    pub fn write(&self, name: &str, text: &str) -> Result<(), String> {
        write_atomic(&self.path(name), text)
    }

    pub fn exists(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    /// Whether the session winds down: it begins nothing more.
    #[must_use]
    pub fn drains(&self) -> bool {
        self.exists(DRAINING)
    }

    /// Have the session wind down, by the first `record` of it, which stays.
    ///
    /// # Errors
    /// Fails on a file error other than the record existing.
    fn drain(&self, record: &str) -> Result<(), String> {
        watching::keep_first(&self.path(DRAINING), record)
    }

    /// The epic reference.
    #[must_use]
    pub fn epic(&self) -> String {
        self.read("epic").trim().to_owned()
    }

    /// The session number and key.
    #[must_use]
    pub fn session(&self) -> (u32, String) {
        let text = self.read("session");
        let mut words = text.split_whitespace();
        let number = words.next().and_then(|word| word.parse().ok()).unwrap_or(1);
        (number, words.next().unwrap_or("session").to_owned())
    }

    /// The state, each step whose hand-back's recording is unfinished as it
    /// was before it (#9790).
    ///
    /// # Errors
    /// Refuses a malformed table, and an unfinished recording it can't read.
    pub fn table(&self) -> Result<StateTable, String> {
        let mut table = self.saved_table()?;
        unfinished::hide(self, &mut table)?;
        Ok(table)
    }

    /// The state as `state.tsv` has it, unfinished recordings too.
    ///
    /// # Errors
    /// Refuses a malformed table, or one that is there but can't be read.
    fn saved_table(&self) -> Result<StateTable, String> {
        #[cfg(test)]
        TABLES_READ.set(TABLES_READ.get() + 1);
        StateTable::parse_for(&self.read_table("state.tsv")?, self.protocol()?)
    }

    /// [`Self::saved_table`] from the disk, to prove that a state was saved.
    ///
    /// # Errors
    /// As [`Self::saved_table`].
    fn table_on_disk(&self) -> Result<StateTable, String> {
        forget();
        self.saved_table()
    }

    /// Save a state [`Self::table`] gave, keeping what an unfinished
    /// recording saved of a step this caller did not move.
    ///
    /// # Errors
    /// Refuses an invalid table, writing nothing.
    pub fn save_table(&self, table: &StateTable) -> Result<(), String> {
        let mut table = table.clone();
        unfinished::keep(self, &mut table, None)?;
        self.keep_accepted(&mut table)?;
        self.save_table_whole(&table)
    }

    /// Save a state [`Self::table`] gave as the recording of `step`'s
    /// hand-back left it, keeping what those of other steps saved.
    ///
    /// # Errors
    /// Refuses an invalid table, writing nothing.
    fn save_recorded(&self, table: &StateTable, step: &str) -> Result<(), String> {
        let mut table = table.clone();
        unfinished::keep(self, &mut table, Some(step))?;
        self.keep_accepted(&mut table)?;
        self.save_table_whole(&table)
    }

    /// The state as `state.tsv` has it, empty when there is none yet.
    ///
    /// # Errors
    /// Refuses a malformed table, or one that is there but can't be read.
    fn kept_table(&self) -> Result<StateTable, String> {
        let text = self.read_kept("state.tsv")?;
        if text.is_empty() {
            return Ok(StateTable::default());
        }
        StateTable::parse_for(&text, self.protocol()?)
    }

    /// Give each step the merges accepted without a review (#10275) that its
    /// saved row has, and no other: a note is free text that many commands
    /// write, and only [`Self::save_accepting`] adds one. The CI checks that
    /// row owes (#9792) stay too: only [`Self::save_accepting`] ends one. So does the
    /// operator's word that ended a step (#10700), which only that adds.
    ///
    /// Two writes of `state.tsv` pass it by: `loop-relocate` (`relocating.rs`),
    /// which renames the project in what is saved, and the temporary run of a
    /// migration for the `reviewed` gate (`migrating.rs`), which has no saved row.
    ///
    /// # Errors
    /// Refuses a table without a step that has one, and a saved table that
    /// can't be read: nothing is lost by a write.
    fn keep_accepted(&self, table: &mut StateTable) -> Result<(), String> {
        let saved = self.kept_table()?;
        let accepted = |step: &&Step| unreviewed::of(step).next().is_some();
        for step in saved.steps.iter().filter(accepted) {
            if table.get(&step.name).is_none() {
                return Err(format!(
                    "the new table lacks `{}`, whose merge the operator accepted: nothing saved",
                    step.name
                ));
            }
        }
        for step in &mut table.steps {
            let had = saved.get(&step.name);
            step.note = unreviewed::kept(had, &step.note);
            step.note = owed_check::kept(had.map_or("", |had| &had.note), &step.note);
            step.note = already_done::kept(had, step);
            step.note = ended_by_word::kept(had, &step.note);
            step.note = repair_entries(had, step);
        }
        Ok(())
    }

    /// Save a state with the accepted merges and the owed CI checks it has:
    /// what the operator's answer or a check just settled, or what the epic
    /// holds.
    ///
    /// # Errors
    /// Refuses an invalid table, writing nothing.
    fn save_accepting(&self, table: &StateTable) -> Result<(), String> {
        let mut table = table.clone();
        unfinished::keep(self, &mut table, None)?;
        self.save_table_whole(&table)
    }

    /// Save a state as it is.
    ///
    /// # Errors
    /// Refuses an invalid table, writing nothing.
    fn save_table_whole(&self, table: &StateTable) -> Result<(), String> {
        let protocol = self.protocol()?;
        table.validate_for(protocol)?;
        self.write("state.tsv", &table.render_for(protocol))
    }

    /// # Errors
    /// Refuses a malformed list, or one that is there but can't be read.
    pub fn waiting(&self) -> Result<Vec<WaitingRow>, String> {
        parse_waiting_for(&self.read_kept("waiting.tsv")?, self.protocol()?)
    }

    /// # Errors
    /// Names the file that could not be written.
    pub fn save_waiting(&self, rows: &[WaitingRow]) -> Result<(), String> {
        self.write("waiting.tsv", &render_waiting(rows))
    }

    /// # Errors
    /// Refuses a malformed list, or one that is there but can't be read.
    pub fn found(&self) -> Result<Vec<FoundRow>, String> {
        parse_found_for(&self.read_table("found.tsv")?, self.protocol()?)
    }

    /// # Errors
    /// Names the file that could not be written.
    pub fn save_found(&self, rows: &[FoundRow]) -> Result<(), String> {
        self.write("found.tsv", &render_found_for(rows, self.protocol()?))
    }

    /// # Errors
    /// Refuses a malformed list, or one that is there but can't be read.
    pub fn moved(&self) -> Result<Vec<MovedRow>, String> {
        parse_moved_for(&self.read_table("moved.tsv")?, self.protocol()?)
    }

    /// # Errors
    /// Names the file that could not be written.
    pub fn save_moved(&self, rows: &[MovedRow]) -> Result<(), String> {
        self.write("moved.tsv", &render_moved(rows))
    }

    /// # Errors
    /// Refuses a list that is there but can't be read.
    pub fn lists(&self) -> Result<RunLists, String> {
        let list = |name| self.read_table(name).map(|text| parse_list(&text));
        Ok(RunLists {
            started: list("started")?,
            finished: list("finished")?,
            running: list("running")?,
        })
    }

    /// # Errors
    /// Names the file that could not be written.
    pub fn save_lists(&self, lists: &RunLists) -> Result<(), String> {
        self.write("started", &render_list(&lists.started))?;
        self.write("finished", &render_list(&lists.finished))?;
        self.write("running", &render_list(&lists.running))
    }

    /// The step's directory, created on demand, as its real path: a step
    /// directory linked in from an earlier run is the directory it names.
    ///
    /// # Errors
    /// Refuses an unsafe step name.
    pub fn step_dir(&self, step: &str) -> Result<PathBuf, String> {
        if !larch_core::implement_epic::is_token(step) {
            return Err(format!("`{step}` is not a step name"));
        }
        let dir = self.dir.join("steps").join(step);
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        real_dir(&dir)
    }

    /// The directory of a work outside steps (#9184), `steps/@<qref>`,
    /// created on demand, as its real path.
    ///
    /// # Errors
    /// Refuses a `qref` that is no question's ref.
    pub fn work_dir(&self, qref: &str) -> Result<PathBuf, String> {
        if !larch_core::implement_epic::work::is_qref(qref) {
            return Err(format!("`{qref}` is no question's ref (q<n>)"));
        }
        let dir = self
            .dir
            .join("steps")
            .join(larch_core::implement_epic::work::key(qref));
        fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        real_dir(&dir)
    }

    /// A step's directory, or a work's by its key `@<qref>`.
    ///
    /// # Errors
    /// As [`Run::step_dir`] and [`Run::work_dir`].
    pub fn item_dir(&self, name: &str) -> Result<PathBuf, String> {
        larch_core::implement_epic::work::qref_of(name)
            .map_or_else(|| self.step_dir(name), |qref| self.work_dir(qref))
    }

    /// The keys of the run's works outside steps: each `steps/@<qref>`
    /// directory, sorted.
    #[must_use]
    pub fn work_keys(&self) -> Vec<String> {
        let steps = self.dir.join("steps");
        let mut keys: Vec<String> = file_names(&steps)
            .into_iter()
            .filter(|name| {
                larch_core::implement_epic::work::is_key(name) && steps.join(name).is_dir()
            })
            .collect();
        keys.sort();
        keys
    }

    /// Append one line to a step's `log.md`, or the run's own `log.md` for `-`.
    ///
    /// # Errors
    /// Names the file that could not be written.
    pub fn log(&self, step: &str, line: &str) -> Result<(), String> {
        let path = if step == "-" {
            self.path("log.md")
        } else if larch_core::implement_epic::grand_driver::cycle_of(step).is_some() {
            // It is no step, and its own records are in the loop's folder.
            let dir = self.dir.join("steps").join(step);
            fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            dir.join("log.md")
        } else {
            self.step_dir(step)?.join("log.md")
        };
        let line = round_names::in_log_line(self, step, line);
        let (mut file, _held) = step_log::open(&path)?;
        writeln!(file, "{line}").map_err(|error| format!("{}: {error}", path.display()))
    }

    /// The run's protocol from `<run>/protocol`.
    ///
    /// # Errors
    /// As [`check_pin`].
    pub fn protocol(&self) -> Result<u8, String> {
        check_pin(&self.dir)
    }

    /// The run's settings, read through [`bindings::env`]. Unit tests share
    /// one process with the operator's environment and run in parallel, so
    /// under test a setting keeps its default unless the test thread sets it
    /// with `set_test_var`.
    ///
    /// # Errors
    /// Names a malformed setting.
    pub fn settings() -> Result<Settings, String> {
        Settings::from_lookup(bindings::env)
    }
}

pub use crate::implement_commands::write_atomic;

/// A directory's real path, with no symlinked ancestor: on macOS `/var` is a
/// link to `/private/var`, and larch's path guards refuse a linked ancestor.
///
/// # Errors
/// Names the directory that could not be resolved.
pub fn real_dir(dir: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(dir).map_err(|error| format!("{}: {error}", dir.display()))
}

/// A path's real form before it exists: its nearest existing ancestor's
/// real path with the rest joined on, so nothing is created.
///
/// # Errors
/// Names the ancestor that could not be resolved.
pub fn real_path(path: &Path) -> Result<PathBuf, String> {
    for ancestor in path.ancestors() {
        let base = if ancestor.as_os_str().is_empty() {
            Path::new(".")
        } else {
            ancestor
        };
        if fs::symlink_metadata(base).is_ok() {
            let real = real_dir(base)?;
            let rest = path.strip_prefix(ancestor).unwrap_or(path);
            return Ok(if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            });
        }
    }
    Err(format!("{}: no ancestor exists", path.display()))
}

/// The names of the entries in `dir`, or none when it cannot be read.
#[must_use]
pub fn file_names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir).map_or_default(|entries| {
        entries
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    })
}

/// Every name in `dir`, or the error that kept one from being read.
///
/// # Errors
/// A directory or an entry that can't be read.
pub fn all_file_names(dir: &Path) -> std::io::Result<Vec<String>> {
    fs::read_dir(dir)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect()
}

/// The step `name` of `table`.
///
/// # Errors
/// Refuses a name the table has no step for, and a step held because its note
/// can't be made whole (#10051): nobody reads a note without its shared part.
pub fn named_step<'a>(table: &'a StateTable, name: &str) -> Result<&'a Step, String> {
    let step = table.get(name).ok_or_else(|| format!("no step `{name}`"))?;
    larch_core::implement_epic::shared_notes::whole(step)?;
    Ok(step)
}

/// Read a file a caller named.
///
/// # Errors
/// Names the file that could not be read.
pub fn read_file(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

pub use larch_core::implement_epic::{
    read_optional_file,
    reread::{forget, read_unchanged},
};
