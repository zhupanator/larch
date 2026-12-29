//! Whether a session recorded under another reference is one of the audited
//! epic's, from before its repository moved (#10185).
//!
//! A name proves nothing: anyone may take the old one once the repository has
//! left it. Only the forge's own answer counts, that the old name's repository,
//! found by its number, is the audited one now.

use super::forge_part::Asker;
use crate::implement_epic::{
    forge::{FailureKind, RunForge},
    table::project_of,
};
use std::collections::BTreeMap;

const OTHER_EPIC: &str = "that is another epic's number";
const GROUP: &str = "GitLab doesn't say where a group moved to";
const NOT_MOVED: &str = "its repository is not the audited one";
const UNKNOWN: &str =
    "the forge could not say whether that is the audited repository's earlier name";

/// What the forge said of each reference that a session's binding has.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Earlier {
    epic: String,
    recorded: BTreeMap<String, Result<(), &'static str>>,
}

/// The sigil and the number of a reference.
fn number(reference: &str) -> &str {
    let at = reference.rfind(['#', '&']).unwrap_or(reference.len());
    &reference[at..]
}

impl Earlier {
    /// Ask `forge` once about each reference of `recorded` that may be an
    /// earlier one of `epic`. `pause` waits a number of seconds before a failed
    /// read is asked again.
    pub async fn ask(
        forge: &dyn RunForge,
        epic: &str,
        recorded: impl IntoIterator<Item = String>,
        pause: impl AsyncFn(u64),
    ) -> Self {
        let mut asker = Asker::new(forge, pause);
        let mut earlier = Self {
            epic: epic.to_owned(),
            recorded: BTreeMap::new(),
        };
        for reference in recorded {
            if earlier.recorded.contains_key(&reference) {
                continue;
            }
            let answer = if reference.eq_ignore_ascii_case(epic) {
                // No forge tells the case of a name's letters apart.
                Ok(())
            } else if number(&reference) != number(epic) {
                Err(OTHER_EPIC)
            } else if let Some(project) = project_of(epic) {
                match asker.answer(|| forge.read_epic(&reference)).await {
                    Err(error) if error.kind == FailureKind::Moved => {
                        let now = error.moved.filter(|place| place.id.is_some());
                        match now.and_then(|place| place.to) {
                            Some(now) if now.eq_ignore_ascii_case(project) => Ok(()),
                            Some(_) => Err(NOT_MOVED),
                            None => Err(UNKNOWN),
                        }
                    }
                    // The name is another repository's, or has no such issue.
                    Ok(_) => Err(NOT_MOVED),
                    Err(error)
                        if matches!(error.kind, FailureKind::NotFound | FailureKind::Elsewhere) =>
                    {
                        Err(NOT_MOVED)
                    }
                    Err(_) => Err(UNKNOWN),
                }
            } else {
                Err(GROUP)
            };
            earlier.recorded.insert(reference, answer);
        }
        earlier
    }

    /// Whether `reference` is the epic's own or a proven earlier one, or why not.
    ///
    /// # Errors
    /// Says why a session recorded under it is not the epic's.
    pub fn check(&self, reference: &str) -> Result<(), &'static str> {
        if reference == self.epic {
            return Ok(());
        }
        self.recorded
            .get(reference)
            .copied()
            .unwrap_or(Err(UNKNOWN))
    }

    /// The epic's reference, then its proven earlier ones.
    #[must_use]
    pub fn references(&self) -> Vec<&str> {
        let proven = self.recorded.iter().filter(|(_, answer)| answer.is_ok());
        std::iter::once(self.epic.as_str())
            .chain(proven.map(|(reference, _)| reference.as_str()))
            .collect()
    }
}
