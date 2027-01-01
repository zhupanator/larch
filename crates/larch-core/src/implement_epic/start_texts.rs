//! What an installation must hold before an epic of protocol 3 starts on it
//! (#9577): the brief and the assignment of every role, and the prices.
//!
//! The executable has most of these texts built in. So a file that is gone or
//! differs shows that it isn't the executable of this installation.

use super::cost::prices::{Billing, PriceTable};
use crate::review_engine::panel::Panel;
use std::io;

/// A shipped file, and what the executable was built with.
type Text = (&'static str, &'static str);

macro_rules! shipped {
    ($($path:literal),+ $(,)?) => {
        [$(($path, include_str!(concat!("../../../../", $path)))),+]
    };
}

const PANEL: &str = "skills/implement-epic/panel.tsv";
const PRICES: &str = "skills/implement-epic/panel-prices.tsv";

/// The briefs of every role, the judge's and the shared review texts included.
const BRIEFS: [Text; 23] = shipped![
    "agents/epic-child-owner.md",
    "agents/epic-driver.md",
    "agents/epic-session.md",
    "skills/implement-epic/references/v3/grand-driver.md",
    "skills/implement-epic/references/v3/owner.md",
    "skills/implement-epic/references/v3/scope-child.md",
    "skills/implement-epic/references/v3/scope-epic.md",
    "skills/implement-epic/references/v3/session.md",
    "skills/implement-epic/references/v3/skill-step.md",
    "skills/shared/review/check.md",
    "skills/shared/review/choose.md",
    "skills/shared/review/confirm.md",
    "skills/shared/review/discuss.md",
    "skills/shared/review/focus.md",
    "skills/shared/review/generic.md",
    "skills/shared/review/repair-check.md",
    "skills/shared/review/repair.md",
    "skills/shared/review/search.md",
    "skills/shared/review/sort-existing.md",
    "skills/shared/review/sort-join.md",
    "skills/shared/review/sort-rules.md",
    "skills/shared/review/sort-same.md",
    "skills/shared/review/sort.md",
];

const TABLES: [Text; 2] = shipped![
    "skills/implement-epic/panel.tsv",
    "skills/implement-epic/panel-prices.tsv",
];

/// What the session of a debugged run reads besides.
const DEBUGGED: [Text; 1] = shipped!["skills/implement-epic/references/v3/debugged.md"];
/// Its path below the installation's root.
pub const DEBUGGED_RULES: &str = DEBUGGED[0].0;

/// Every file with what the executable was built with.
pub fn shipped() -> impl Iterator<Item = Text> {
    BRIEFS.into_iter().chain(DEBUGGED).chain(TABLES)
}

/// Everything that the installation read by `read`, which takes a path below its
/// root, lacks or has otherwise than this executable.
pub fn faults(read: impl Fn(&str) -> io::Result<String>) -> Vec<String> {
    let mut faults = Vec::new();
    for (path, built) in shipped() {
        let text = match read(path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                faults.push(format!("{path} is missing"));
                continue;
            }
            Err(error) => {
                faults.push(format!("{path}: {error}"));
                continue;
            }
        };
        let own = table_faults(path, &text);
        if own.is_empty() && text != built {
            faults.push(format!(
                "{path} is not the one that this executable was built with"
            ));
        }
        faults.extend(own);
    }
    faults
}

/// What a table says that no run could go by.
fn table_faults(path: &str, text: &str) -> Vec<String> {
    let fault = match path {
        PANEL => Panel::parse(text).err(),
        PRICES => match (PriceTable::parse(text), Panel::shipped()) {
            (Err(why), _) => Some(why),
            (Ok(prices), Ok(panel)) => {
                let unpriced: Vec<String> = (panel.reviewers().iter())
                    .filter(|one| {
                        [Billing::Metered, Billing::Subscription]
                            .iter()
                            .all(|mode| prices.lookup(&one.setup.model, *mode).is_err())
                    })
                    .map(|one| format!("{} ({})", one.role.id, one.setup.model))
                    .collect();
                (!unpriced.is_empty()).then(|| format!("no price for {}", unpriced.join(", ")))
            }
            // The panel's own fault is named with its file.
            (Ok(_), Err(_)) => None,
        },
        _ => None,
    };
    fault
        .map(|why| format!("{path}: {why}"))
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn installed(path: &str) -> io::Result<String> {
        shipped()
            .find(|(own, _)| *own == path)
            .map(|(_, text)| text.to_owned())
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    #[test]
    fn a_whole_installation_has_no_fault() {
        assert_eq!(faults(installed), Vec::<String>::new());
    }

    #[test]
    fn all_faults_are_named_at_once() {
        let judge = |line: &&str| !line.starts_with("child-judge\t");
        let found = faults(|path| {
            let text = installed(path)?;
            Ok(match path {
                "skills/shared/review/sort.md" => return Err(io::ErrorKind::NotFound.into()),
                "skills/shared/review/focus.md" => text + "One more.\n",
                PANEL => text.lines().filter(judge).collect::<Vec<_>>().join("\n"),
                PRICES => text.replace("gpt-6.3-astra\t", "gpt-0\t"),
                _ => text,
            })
        });
        assert_eq!(
            found,
            [
                "skills/shared/review/focus.md is not the one that this executable was built with",
                "skills/shared/review/sort.md is missing",
                "skills/implement-epic/panel.tsv: no row assigns child-judge",
                "skills/implement-epic/panel-prices.tsv: no price for child-generic (gpt-6.3-astra), epic-generic (gpt-6.3-astra)",
            ]
        );
    }

    /// A new brief of protocol 3 has to be here too. Two agents are protocol 2's.
    #[test]
    fn every_text_of_the_two_folders_and_each_agent_is_checked() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for folder in [
            "skills/implement-epic/references/v3",
            "skills/shared/review",
            "agents",
        ] {
            for entry in fs::read_dir(root.join(folder)).expect("folder") {
                let name = entry.expect("entry").file_name();
                let agent = name.to_string_lossy();
                let is_old = ["epic-fixer.md", "epic-owner.md"].contains(&&*agent);
                let is_ours = agent.starts_with("epic-") && !is_old;
                if folder == "agents" && !is_ours {
                    continue;
                }
                let path = format!("{folder}/{agent}");
                assert!(shipped().any(|(own, _)| own == path), "{path}");
            }
        }
    }
}
