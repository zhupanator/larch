//! A rule of a repository that is in a step's way (#9558).
//!
//! The step's owner judges whether the step can meet its purpose within the
//! rule. Where it can, the change to the rule that the owner would want is filed
//! outside the epic, and the step goes on. Where it can't, the operator is asked,
//! and that step alone waits. The `session` command does both from the lines of
//! the recorded hand-back.

use super::{
    Run, Verb, binding::with_forge, named_step, read_file, read_optional_file,
    repair_children::is_kept_private, session_requests::last_request, waitlist::ask_once,
    write_atomic,
};
use larch_core::{
    implement_epic::{
        brief::span_words, found::AGAINST_NONE, landed::digest, sorting::record::is_private,
        table::one_line,
    },
    redact_issue_text_outbound,
};
use std::{fmt::Write as _, path::Path};

/// The step's file: the digest and the end of each change that was dealt with, so
/// that a hand-back recorded again files and asks nothing twice.
const SETTLED: &str = "rule-changes.tsv";

/// How much of the owner's reason a question quotes. The file has the rest.
const QUOTED: usize = 600;

/// How the name begins of larch's copy of a change that a question tells in part.
const ASKED: &str = "rule-asked-";

/// What a question quotes of the `reason`: all of it, or whole sentences or words and that
/// the rest is in `file`. Its name has the digest of the whole, which keeps two long
/// reasons apart.
fn quoted(reason: &str, file: &str) -> String {
    let Some((end, _)) = reason.char_indices().nth(QUOTED) else {
        return reason.to_owned();
    };
    let head = &reason[..end];
    let sentence = head.rfind(". ").map(|at| at + 1);
    let end = sentence.or_else(|| head.rfind(' ')).unwrap_or(end);
    let left = reason[end..].chars().count();
    format!(
        "{} […] {left} more characters are left out here: {file} of the step's directory on the run's machine has the whole",
        &reason[..end]
    )
}

/// How the name begins of a file with a change that no question tells.
pub(super) const RULE: &str = "rule-kept-";

/// Whether what is said of `step` stays on this machine.
fn is_kept(run: &Run, step: &str) -> Result<bool, String> {
    with_forge(&run.epic(), async |forge, _| {
        let table = run.table()?;
        let step = named_step(&table, step)?;
        is_kept_private(forge, (&run.epic(), Some(run)), (&table, step)).await
    })
}

/// Whether `why` asks for a change of a rule.
pub(super) fn is_question(why: &str) -> bool {
    why.starts_with("May step ") && why.contains(" change a rule of its repository? ")
}

/// The path that `rest` of a line is, with the quotes of a printed command or without.
fn named_file(rest: &str) -> Option<String> {
    if rest.starts_with(['\'', '"'])
        && let [word] = &span_words(rest)[..]
    {
        return Some(word.clone());
    }
    (!rest.is_empty()).then(|| rest.to_owned())
}

/// Take `line` of `step`'s recorded hand-back, where it tells of a rule in the
/// way: `found rule <project> <file>` or `escalate rule <file>`. Whether it is
/// one, and dealt with.
///
/// # Errors
/// Says what keeps it from being filed or asked: the line then stays the
/// session's.
pub(super) fn settle(
    run: &Run,
    (step, dir): (&str, &Path),
    line: &str,
    verb: &dyn Fn(&[&str]) -> Verb,
) -> Result<bool, String> {
    let unnamed = || "it names no project and no file as the brief has them".to_owned();
    let (kind, project, file) = if let Some(rest) = line.strip_prefix("found rule") {
        let (project, file) = rest.trim().split_once(' ').ok_or_else(unnamed)?;
        ("found", Some(project), file)
    } else if let Some(rest) = line.strip_prefix("escalate rule") {
        ("escalate", None, rest)
    } else {
        return Ok(false);
    };
    let file = named_file(file.trim()).ok_or_else(unnamed)?;
    let path = super::real_path(&dir.join(file))?;
    if !path.starts_with(super::real_path(dir)?) {
        return Err("the file isn't in the step's directory".to_owned());
    }
    let text = read_file(&path)?;
    let (title, body) = text
        .trim()
        .split_once('\n')
        .unwrap_or_else(|| (text.trim(), ""));
    let (title, body) = (title.trim_start_matches('#').trim(), body.trim());
    if title.is_empty() || body.is_empty() {
        return Err("the file has no title in its first line, or nothing below it".to_owned());
    }
    // The same change is filed once. A question that was answered may be asked again
    // by another request.
    let asked = if project.is_none() {
        last_request(dir)?.map_or_default(|request| request.name())
    } else {
        String::new()
    };
    let key = format!("{kind}\t{asked}\t{}\t", digest(&text));
    let mut settled = read_optional_file(&dir.join(SETTLED))?;
    if settled.lines().any(|line| line.starts_with(&key)) {
        return Ok(true);
    }
    let end = if let Some(project) = project {
        let done = verb(&[
            "found",
            "--run",
            &run.dir.display().to_string(),
            "--kind",
            "work",
            "--outside",
            "--step",
            step,
            "--project",
            project,
            "--title",
            title,
            "--body-file",
            &path.display().to_string(),
            "--against",
            AGAINST_NONE,
        ])?;
        done.lines.join(" ")
    } else {
        // The epic shows a question to all its readers. Whole first: a part of a token
        // isn't known as one.
        let redacted = |text: &str| redact_issue_text_outbound(text).map_err(|why| why.to_string());
        let question = if is_private(&text, []) || is_kept(run, step)? {
            // The owner's name for the file may tell of it too, and another change may
            // have the same one.
            let name = format!("{RULE}{}.md", digest(&text));
            write_atomic(&dir.join(&name), &text)?;
            format!(
                "May step {step} change a rule of its repository? Its owner says that nothing within the rule meets the step's purpose, and why is only on the run's machine: {name} of the step's directory"
            )
        } else {
            let title = one_line(&redacted(title)?);
            let reason = one_line(&redacted(body)?);
            let name = format!("{ASKED}{}.md", digest(&text));
            let quoted = quoted(&reason, &name);
            if quoted != reason {
                write_atomic(&dir.join(&name), &text)?;
            }
            format!(
                "May step {step} change a rule of its repository? {title}. Its owner says that nothing within the rule meets the step's purpose: {quoted}"
            )
        };
        ask_once(run, &[step.to_owned()], &question)?
    };
    let _ = writeln!(settled, "{key}{}", one_line(&end));
    write_atomic(&dir.join(SETTLED), &settled)?;
    Ok(true)
}
