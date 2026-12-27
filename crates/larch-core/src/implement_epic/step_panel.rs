//! The review panel of a step (#9171, #9990), under protocol 2.
//!
//! Every reviewed step gets the two [`ORDINARY`] reviewers, then each one the
//! operator added with `--add`. `panel` records what it gave in the step's log
//! ([`panel_note`]), and every later reader takes that record ([`last_panel`]):
//! nothing else in the log tells a step's panel, a risk line of an earlier run
//! included.

use super::{
    panel_pins::{Cli, PanelPins},
    timeline::parse_timeline,
};

/// The reviewers every reviewed step gets, in order. A new loop needs one of
/// them, and Opus stands in for a review neither gave.
pub const ORDINARY: [Cli; 2] = [Cli::Codex, Cli::Sonnet];

/// The ordinary reviewers a review was `given` to, an earlier run's Cursor
/// among them, when `read` says that none of them gave it: once each is out,
/// Opus stands in. `None` when one gave it or none was asked.
pub fn unread_ordinary<'a>(given: &[&'a str], read: impl Fn(&str) -> bool) -> Option<Vec<&'a str>> {
    let mut ordinary = Vec::new();
    for cli in ORDINARY.into_iter().chain([Cli::Cursor]) {
        ordinary.extend(given.iter().copied().find(|name| *name == cli.as_str()));
    }
    let unread = !ordinary.is_empty() && !ordinary.iter().any(|name| read(name));
    unread.then_some(ordinary)
}

/// The reviewers an `--add` names, each one the pins file lists.
///
/// # Errors
/// Names a reviewer the pins file does not list, and the ones it does.
pub fn reviewers(names: &[String], pins: &PanelPins) -> Result<Vec<Cli>, String> {
    let known: Vec<Cli> = Cli::ALL
        .into_iter()
        .filter(|cli| pins.pins().iter().any(|pin| pin.cli == *cli))
        .collect();
    names
        .iter()
        .map(|name| {
            Cli::parse(name)
                .filter(|cli| known.contains(cli))
                .ok_or_else(|| {
                    let known: Vec<&str> = known.iter().map(|cli| cli.as_str()).collect();
                    format!(
                        "unknown reviewer `{name}`: reviewers.tsv lists {}",
                        known.join(" ")
                    )
                })
        })
        .collect()
}

/// A step's panel: the one `recorded` for it, else the [`ORDINARY`] two, then
/// each added reviewer once.
#[must_use]
pub fn panel(recorded: Option<Vec<Cli>>, added: &[Cli]) -> Vec<Cli> {
    let mut panel = recorded.unwrap_or_else(|| ORDINARY.to_vec());
    for cli in added {
        if !panel.contains(cli) {
            panel.push(*cli);
        }
    }
    panel
}

/// Leads the note of the panel a step was given.
const PANEL_NOTE: &str = "its review panel: ";

/// The note of the panel a step was given, `--add` included.
#[must_use]
pub fn panel_note(panel: &[Cli]) -> String {
    let names: Vec<&str> = panel.iter().map(|cli| cli.as_str()).collect();
    format!("{PANEL_NOTE}{}", names.join(" "))
}

/// The panel a step was given: its log's last [`panel_note`]; `None` when
/// `panel` never ran for it.
#[must_use]
pub fn last_panel(log: &str) -> Option<Vec<Cli>> {
    let (entries, _) = parse_timeline(&format!("### step\n{log}"));
    entries
        .iter()
        .rev()
        .filter(|entry| entry.phase == "note")
        .find_map(|entry| {
            let names = entry.text.strip_prefix(PANEL_NOTE)?;
            names.split(' ').map(Cli::parse).collect()
        })
}

/// `panel <reviewer> <reviewer>…`.
#[must_use]
pub fn panel_line(panel: &[Cli]) -> String {
    let names: Vec<&str> = panel.iter().map(|cli| cli.as_str()).collect();
    format!("panel {}", names.join(" "))
}

#[cfg(test)]
mod tests;
