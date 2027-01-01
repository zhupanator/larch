//! Whether the epic's description has room for new steps (#10051), found out
//! before anything is filed or added for them.

use super::{
    Run,
    checkpoint::{composed, session_start, state_to_write},
};
use larch_core::implement_epic::{
    blocks::{self, parts},
    forge::RunForge,
    found::{AGAINST_NONE, filed_row},
    table::StateTable,
    utc_now,
};
use std::collections::BTreeMap;

/// The number of an issue that isn't filed yet: as long as a real one gets.
const UNFILED: u32 = 9_999_900;

/// What the caller knows of an issue that isn't filed yet.
pub(super) struct Unfiled {
    pub title: String,
    /// It repairs a finding that is kept private.
    pub private: bool,
}

/// The reference that stands for the `index`th issue of `project` still to be
/// filed.
pub(super) fn unfiled(project: &str, index: usize) -> String {
    format!("{project}#{}", UNFILED as usize + index)
}

/// Refuse the steps that `table` has and the run's state lacks when the
/// description could not hold them, its state folded into comments as far as it
/// goes. `new` are the issues still to be filed for them, by [`unfiled`] reference.
/// Writes nothing, and asks the forge nothing about these.
///
/// # Errors
/// Gives the length the description would have and the forge's limit, or why
/// the next checkpoint could not write it at all.
pub(super) async fn check(
    forge: &dyn RunForge,
    run: &Run,
    table: &StateTable,
    new: &BTreeMap<String, Unfiled>,
) -> Result<(), String> {
    let epic = run.epic();
    let view = forge
        .read_epic(&epic)
        .await
        .map_err(|error| error.to_string())?;
    let body = parts::unfold(forge, &epic, &view.body).await?;
    let mut state = state_to_write(run, &body)?;
    state.table.clone_from(table);
    let today: String = utc_now().chars().take(10).collect();
    let filed = new.keys();
    state
        .found
        .extend(filed.map(|issue| filed_row(issue, "-", AGAINST_NONE, &today)));
    // The line naming the session counts too.
    let writer = session_start(run)
        .ok()
        .map(|(key, started)| blocks::writer_line(&key, &started));
    let told = (!view.open, writer.as_deref());
    let composed = composed(forge, run, state, &body, told, new).await?;
    let body = blocks::public_body(&composed.body)?;
    parts::plan_fold(&body, forge.kind()).map(drop).map_err(|why| {
        format!(
            "no room for the new steps, so nothing is filed or added: {why}. Make the epic's own text shorter, then run this again"
        )
    })
}
