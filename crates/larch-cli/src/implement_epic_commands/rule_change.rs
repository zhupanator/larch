//! A rule of a repository that is in a step's way (#9558).
//!
//! The step's owner judges whether the step can meet its purpose within the
//! rule. Where it can, the change to the rule that the owner would want is filed
//! outside the epic, and the step goes on. Where it can't, the operator is asked,
//! and that step alone waits. The `session` command does both from the lines of
//! the recorded hand-back.

use super::{
    Run, Verb, read_file, read_optional_file, session_requests::last_request, waitlist::ask_once,
    write_atomic,
};
use larch_core::implement_epic::{
    brief::span_words, found::AGAINST_NONE, landed::digest, sorting::record::is_private,
    table::one_line,
};
use std::{fmt::Write as _, path::Path};

/// The step's file: the digest and the end of each change that was dealt with, so
/// that a hand-back recorded again files and asks nothing twice.
const SETTLED: &str = "rule-changes.tsv";

/// How much of the owner's reason a question quotes. The file has the rest.
const QUOTED: usize = 600;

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
        // The epic shows a question to all its readers.
        let question = if is_private(&text, []) {
            format!(
                "May step {step} change a rule of its repository? Its owner says that nothing within the rule meets the step's purpose, and why is only on the run's machine: {} of the step's directory",
                path.file_name().unwrap_or_default().display()
            )
        } else {
            let quoted: String = one_line(body).chars().take(QUOTED).collect();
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
