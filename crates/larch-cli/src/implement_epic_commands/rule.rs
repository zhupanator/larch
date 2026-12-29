//! `rule`: an operator's rule written into the epic's description (#9160).
//!
//! Under the epic's write lock, the same lock every checkpoint takes, each
//! try reads the description, puts the entry into that copy, folds the body
//! as a checkpoint does, and writes it with the compare-before-write. A
//! description changed since the read is made again on a new read, at most 5
//! tries. The entry is then read back from the epic.

use super::{
    Outcome, RuleArgs, Run, Verb,
    binding::{Pace, epic_host, normalize_epic, with_forge},
    bindings::env,
    checkpoint::{clean_parts, post_parts},
    locks::{EpicLocks, lock_dir, unlock, write_line},
    read_file,
};
use larch_core::implement_epic::{
    blocks::{self, parts},
    draft,
    forge::{FailureKind, RunForge},
    rules,
    settings::{Settings, limits},
    utc_now,
};
use larch_core::{
    DescriptionWriter, check_shared_description_write, redact_issue_description_outbound,
};
use std::path::PathBuf;

/// The refusal of `verb` after 5 tries of which at least one found the
/// description changed.
#[must_use]
pub fn changed_five_times(verb: &str) -> String {
    format!(
        "the epic's description changed between the read and the write, 5 times: the epic is left as it is; run {verb} again"
    )
}

/// The refusal of `verb` after 5 tries whose writes each failed on a server error or
/// timeout and whose reads each found the description unchanged: the forge
/// failing, not another writer. `last` is the last try's failure.
#[must_use]
pub fn write_failed(verb: &str, last: &str) -> String {
    format!(
        "the epic's description could not be written: {} tries failed ({last}); the epic is left as it is; run {verb} again",
        limits::EPIC_WRITE_TRIES
    )
}

pub fn rule(args: &RuleArgs) -> Verb {
    let text = match &args.file {
        Some(path) => read_file(path)?,
        None => std::io::read_to_string(std::io::stdin())
            .map_err(|error| format!("standard input: {error}"))?,
    };
    let date = args
        .date
        .clone()
        .unwrap_or_else(|| utc_now().chars().take(10).collect());
    let entry = rules::entry(&date, &args.scope, &args.question, &text)?;
    let epic = normalize_epic(&args.epic)?;
    let settings = Run::settings()?;
    with_forge(&epic, async |forge, pace| {
        write_rule(forge, pace, &settings, &epic, &entry).await
    })
}

/// The refusal of a rule the description's redaction would change: the run
/// would obey other words than the operator's.
pub const NEEDS_PUBLIC_WORDING: &str = "rule needs public wording: the epic can't show this entry as it is written, since a local path or a secret in it would be redacted; nothing was written, and the same text is refused again: ask the operator for wording that can be published";

/// Write `entry` into `epic`'s description under the epic's write lock.
///
/// # Errors
/// Refuses an entry its publication would change, before any read or write,
/// as [`tries`] does, and when the lock can't be had.
pub async fn write_rule(
    forge: &dyn RunForge,
    pace: &Pace,
    settings: &Settings,
    epic: &str,
    entry: &[String],
) -> Result<Outcome, String> {
    let shown = entry.join("\n") + "\n";
    if redact_issue_description_outbound(&shown).as_ref() != Ok(&shown) {
        return Err(NEEDS_PUBLIC_WORDING.to_owned());
    }
    let written = write_change(forge, pace, settings, epic, &Change::Rule(entry)).await?;
    let mut lines = vec![format!("rule\t{}\t{epic}", written.word)];
    lines.extend(written.left);
    Ok(Outcome::ok(lines))
}

/// A change of the epic's description outside every block larch writes.
pub enum Change<'a> {
    /// An operator's rule's entry.
    Rule(&'a [String]),
    /// The `Parallel:` limit of a project (#10081).
    Parallel { project: &'a str, n: usize },
}

impl Change<'_> {
    const fn verb(&self) -> &'static str {
        match self {
            Self::Rule(_) => "rule",
            Self::Parallel { .. } => "parallel",
        }
    }

    fn holds(&self, body: &str) -> Result<bool, String> {
        match self {
            Self::Rule(entry) => rules::holds(body, entry),
            Self::Parallel { project, n } => Ok(draft::holds_parallel(body, project, *n)),
        }
    }

    fn apply(&self, body: &str) -> Result<String, String> {
        match self {
            Self::Rule(entry) => rules::insert_entry(body, entry),
            Self::Parallel { project, n } => Ok(draft::set_parallel(body, project, *n)),
        }
    }
}

/// A change that the epic's description holds.
pub struct Written {
    /// `written`, or `there` when it needed no write.
    pub word: &'static str,
    /// Any `part <id> left` lines.
    pub left: Vec<String>,
    /// The description as last read, with the change.
    pub body: String,
}

/// Make `change` in `epic`'s description under the epic's write lock.
///
/// # Errors
/// As [`tries`], and when the lock can't be had.
pub async fn write_change(
    forge: &dyn RunForge,
    pace: &Pace,
    settings: &Settings,
    epic: &str,
    change: &Change<'_>,
) -> Result<Written, String> {
    let owned = env("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let locks = EpicLocks::new(
        &lock_dir(settings, &owned),
        forge.kind(),
        &epic_host(epic)?,
        epic,
    );
    let line = write_line(change.verb(), epic, "-");
    super::moving::hold_epic(pace, &locks.write, &line, epic, None).await?;
    let result = tries(forge, epic, change).await;
    unlock(&locks.write, &line);
    result
}

async fn read(forge: &dyn RunForge, epic: &str) -> Result<String, String> {
    forge
        .read_epic(epic)
        .await
        .map(|view| view.body)
        .map_err(|error| error.to_string())
}

/// The body to write: `before` unfolded, with the change, folded as a
/// checkpoint folds it. A protocol-1 epic is never folded.
fn compose(
    unfolded: &str,
    change: &Change<'_>,
    forge: &dyn RunForge,
) -> Result<parts::FoldPlan, String> {
    let body = blocks::public_body(&change.apply(unfolded)?)?;
    let protocol = blocks::read_block(unfolded, "state")
        .map(|content| blocks::state_protocol(&content))
        .transpose()?;
    let (limit, unit) = parts::limit(forge.kind());
    let size = parts::size(&body, forge.kind());
    if protocol == Some(1) && size > limit {
        return Err(format!(
            "the epic body would be {size} {unit} with the {}, over {limit}, and a protocol-1 epic is never folded: the epic is left as it is",
            change.verb()
        ));
    }
    parts::plan_fold(&body, forge.kind())
}

/// The tries: `there` when the description holds the change before any
/// write, `written` once a write is read back.
async fn tries(forge: &dyn RunForge, epic: &str, change: &Change<'_>) -> Result<Written, String> {
    let mut sent = false;
    let mut posted = Vec::new();
    // Whether any try found the description changed, the last write
    // failure, and the body a failed write was sent against.
    let mut moved = false;
    let mut failed = String::new();
    let mut lost: Option<String> = None;
    for attempt in 0..=limits::EPIC_WRITE_TRIES {
        let before = read(forge, epic).await?;
        if let Some(sent_on) = lost.take() {
            moved |= sent_on != before;
        }
        if change.holds(&before)? {
            return Ok(Written {
                word: if sent { "written" } else { "there" },
                left: Vec::new(),
                body: before,
            });
        }
        if attempt == limits::EPIC_WRITE_TRIES {
            break;
        }
        let unfolded = parts::unfold(forge, epic, &before).await?;
        let plan = compose(&unfolded, change, forge)?;
        let ids = post_parts(forge, epic, &plan, &parts::listings(&before)?, &mut posted).await?;
        let body = plan.render(&ids)?;
        check_shared_description_write(&before, &body, DescriptionWriter::ImplementEpic)
            .map_err(|reason| format!("the body write is refused: {reason}"))?;
        sent = true;
        match forge.write_epic_body(epic, &before, &body).await {
            Ok(()) => {
                let read = read_back(forge, epic, change).await?;
                return Ok(Written {
                    word: "written",
                    left: clean_parts(forge, epic, &body).await,
                    body: read,
                });
            }
            // A changed body is made again on a new read; a lost answer is
            // told by that read.
            Err(failure) if failure.kind == FailureKind::Conflict => moved = true,
            Err(failure) if matches!(failure.kind, FailureKind::Timeout | FailureKind::Other) => {
                failed = failure.to_string();
                lost = Some(before);
            }
            Err(failure) => return Err(failure.to_string()),
        }
    }
    if moved {
        Err(changed_five_times(change.verb()))
    } else {
        Err(write_failed(change.verb(), &failed))
    }
}

/// Read the epic again and check that it holds the change: its description.
async fn read_back(
    forge: &dyn RunForge,
    epic: &str,
    change: &Change<'_>,
) -> Result<String, String> {
    let body = read(forge, epic).await?;
    if change.holds(&body)? {
        Ok(body)
    } else {
        let verb = change.verb();
        Err(format!(
            "the {verb} isn't read back from {epic}: run {verb} again, which writes it where it isn't there"
        ))
    }
}
