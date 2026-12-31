//! The check of another program (#10535): it starts only when the list of
//! demanded checks names it, and the line that its rule names holds its words at
//! the revision that the default branch accepted. So no change adds a command
//! for itself.

use super::{Place, subject};
use crate::review_engine_commands::checks::{list_in, recordable};
use larch_core::{
    ObjectId,
    checked_run::{CheckCommand, leaves_to_ci, one_line, rule_place, startable},
    review_engine::checks::{Demand, LeftTo},
};
use std::path::Path;

/// Most characters of a rule's line that a refusal quotes.
const LINE_CHARS: usize = 200;

/// The check of `words` in `place`, by the list in `file`.
///
/// # Errors
/// Why larch doesn't start it.
pub(super) fn command(
    place: &Place,
    words: &[String],
    file: &Path,
) -> Result<CheckCommand, String> {
    startable(words, place.at_top())?;
    recordable(words)?;
    let demanded = list_in(file)?;
    let directory = place.directory();
    let mut why = format!(
        "{}: it names no such check in this directory",
        file.display()
    );
    for demand in &demanded.checks {
        if demand.words == words && Path::new(&demand.directory) == directory {
            match head_of(place).and_then(|head| by_rule(place, &head, demand)?) {
                Ok(command) => return Ok(command),
                Err(error) => why = error,
            }
        }
    }
    Err(why)
}

fn head_of(place: &Place) -> Result<ObjectId, String> {
    subject::head_of(&place.repository).ok_or_else(|| "the checkout has no commit".to_owned())
}

/// The check of `demand` for `commit`, by the line that its rule names, or why
/// larch doesn't start it.
///
/// # Errors
/// When what was accepted can't be read.
pub(super) fn by_rule(
    place: &Place,
    commit: &ObjectId,
    demand: &Demand,
) -> Result<Result<CheckCommand, String>, String> {
    if let Err(why) = startable(&demand.words, demand.directory.is_empty()) {
        return Ok(Err(why));
    }
    Ok(
        accepted_line(place, commit, &demand.rule)?.and_then(|(at, line)| {
            CheckCommand::demanded(&demand.words, &line, &place.repo_root, &demand.directory)
                .map_err(|why| refused(&at, &why, &line))
        }),
    )
}

fn refused(at: &str, why: &str, line: &str) -> String {
    let line = one_line(line.trim(), LINE_CHARS);
    format!("{at}: {why}; it says: {line}")
}

/// The CI check that the repository lets judge `demand` for `commit` when the machine has
/// no room, `None` where the entry names none, or why the entry's line doesn't say so.
///
/// # Errors
/// When what was accepted can't be read.
pub(super) fn left_to(
    place: &Place,
    commit: &ObjectId,
    demand: &Demand,
) -> Result<Result<Option<String>, String>, String> {
    let Some(LeftTo { rule, check }) = &demand.ci else {
        return Ok(Ok(None));
    };
    Ok(accepted_line(place, commit, rule)?.and_then(|(at, line)| {
        leaves_to_ci(&line, &demand.words, &demand.directory, check)
            .map(|()| Some(check.clone()))
            .map_err(|why| refused(&at, &why, &line))
    }))
}

/// The same for the check of `words` in `place` by the list in `file`.
///
/// # Errors
/// As [`left_to`], and why its line doesn't say so.
pub(super) fn left_by(
    place: &Place,
    words: &[String],
    file: &Path,
) -> Result<Option<String>, String> {
    let directory = place.directory();
    for demand in &list_in(file)?.checks {
        if demand.ci.is_some() && demand.words == words && Path::new(&demand.directory) == directory
        {
            return left_to(place, &head_of(place)?, demand)?;
        }
    }
    Ok(None)
}

/// The line that `rule` names, at the accepted base of `commit`, and the words for that
/// place, or why there is none.
///
/// # Errors
/// When what was accepted can't be read.
fn accepted_line(
    place: &Place,
    commit: &ObjectId,
    rule: &str,
) -> Result<Result<(String, String), String>, String> {
    let (file, number) = match rule_place(rule) {
        Ok(found) => found,
        Err(why) => return Ok(Err(why)),
    };
    let Some(base) = place.accepted_base(commit)? else {
        return Ok(Err(
            "no branch of origin is known here, so nothing is accepted".to_owned(),
        ));
    };
    let at = format!(
        "{} at {}, the accepted base of this change",
        rule,
        base.to_hex()
    );
    let Some(text) = place.text_at(&base, file)? else {
        return Ok(Err(format!("{at}: there is no such file")));
    };
    let Some(line) = text.lines().nth(number - 1) else {
        return Ok(Err(format!("{at}: there is no such line")));
    };
    Ok(Ok((at, line.to_owned())))
}
