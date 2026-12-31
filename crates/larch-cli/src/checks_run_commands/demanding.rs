//! The check of another program (#10535): it starts only when the list of
//! demanded checks names it, and the line that its rule names holds its words at
//! the revision that the default branch accepted. So no change adds a command
//! for itself.

use super::{Place, subject};
use crate::review_engine_commands::checks::{list_in, recordable};
use larch_core::{
    ObjectId,
    checked_run::{CheckCommand, one_line, rule_place, startable},
    review_engine::checks::Demand,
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
    let directory =
        (place.working_directory.strip_prefix(&place.repo_root)).unwrap_or_else(|_| Path::new(""));
    let mut why = format!(
        "{}: it names no such check in this directory",
        file.display()
    );
    for demand in &demanded.checks {
        if demand.words == words && Path::new(&demand.directory) == directory {
            match head_of(place).and_then(|head| by_rule(place, &head, demand)) {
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

/// The check of `demand` for `commit`, by the line that its rule names.
///
/// # Errors
/// Why larch doesn't start it.
pub(super) fn by_rule(
    place: &Place,
    commit: &ObjectId,
    demand: &Demand,
) -> Result<CheckCommand, String> {
    let (file, number) = rule_place(&demand.rule)?;
    let base = (place.accepted_base(commit)?)
        .ok_or("no branch of origin is known here, so nothing is accepted")?;
    let at = format!(
        "{} at {}, the accepted base of this change",
        demand.rule,
        base.to_hex()
    );
    let text = place
        .text_at(&base, file)?
        .ok_or_else(|| format!("{at}: there is no such file"))?;
    let line = text
        .lines()
        .nth(number - 1)
        .ok_or_else(|| format!("{at}: there is no such line"))?;
    CheckCommand::demanded(&demand.words, line, &place.repo_root, &demand.directory).map_err(
        |why| {
            format!(
                "{at}: {why}; it says: {}",
                one_line(line.trim(), LINE_CHARS)
            )
        },
    )
}
