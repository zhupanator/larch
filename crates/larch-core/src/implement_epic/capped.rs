//! How long an epic's `Parallel:` lines held ready steps back (#10466).
//!
//! `next` writes a note into the run's log whenever the steps that a line
//! holds change. The notes reach the epic with each session's timeline, and
//! the summary adds them up.

use super::timeline::{Entry, parse_timeline};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// The steps each project's line holds back.
pub type Held = BTreeMap<String, Vec<String>>;

fn read(entry: &Entry) -> Option<(&str, &str)> {
    (entry.label == "run" && entry.phase == "note")
        .then(|| noted(&entry.text))
        .flatten()
}

/// The project of a note of [`changes`], and the steps it says are held.
pub(super) fn noted(text: &str) -> Option<(&str, &str)> {
    text.strip_prefix("parallel ")?.split_once(" holds ")
}

/// The notes to add to the run's log, whose text is `log`, when its lines hold
/// the steps `held` now: none where the last note says the same.
#[must_use]
pub fn changes(log: &str, held: &Held) -> Vec<String> {
    let entries = parse_timeline(&format!("### run\n{log}")).0;
    let last: BTreeMap<&str, &str> = entries.iter().filter_map(read).collect();
    let projects: BTreeSet<&str> = held
        .keys()
        .map(String::as_str)
        .chain(last.keys().copied())
        .collect();
    projects
        .into_iter()
        .filter_map(|project| {
            let now = held
                .get(project)
                .filter(|steps| !steps.is_empty())
                .map_or_else(|| "none".to_owned(), |steps| steps.join(","));
            (last.get(project).copied().unwrap_or("none") != now)
                .then(|| format!("parallel {project} holds {now}"))
        })
        .collect()
}

/// The seconds each project's line held steps back in one session. What it
/// still held at the end counts to the session's last entry.
fn seconds(session: &[Entry]) -> BTreeMap<&str, i64> {
    let end = session.iter().map(|entry| entry.time).max().unwrap_or(0);
    let mut since: BTreeMap<&str, i64> = BTreeMap::new();
    let mut total: BTreeMap<&str, i64> = BTreeMap::new();
    for entry in session {
        let Some((project, steps)) = read(entry) else {
            continue;
        };
        if steps == "none" {
            if let Some(from) = since.remove(project) {
                *total.entry(project).or_default() += entry.time - from;
            }
        } else {
            since.entry(project).or_insert(entry.time);
        }
    }
    for (project, from) in since {
        *total.entry(project).or_default() += end - from;
    }
    total
}

/// `summary` with a line for each `Parallel:` line that held ready steps back
/// for a minute or more over `sessions`. `whole` says that every session's
/// timeline could be read.
#[must_use]
pub fn reported(sessions: &[Vec<Entry>], whole: bool, summary: &str) -> String {
    let mut total: BTreeMap<&str, i64> = BTreeMap::new();
    for session in sessions {
        for (project, held) in seconds(session) {
            *total.entry(project).or_default() += held;
        }
    }
    let mut text = summary.trim_end().to_owned();
    for (project, held) in total {
        let minutes = held / 60;
        if minutes == 0 {
            continue;
        }
        let least = if whole { "" } else { "at least " };
        let _ = write!(
            text,
            "\n\nThe line `Parallel: {project}` held ready steps back for {least}{} h {} min.",
            minutes / 60,
            minutes % 60
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::timeline::line;

    fn held(steps: &[&str]) -> Held {
        Held::from([(
            "acme/app".to_owned(),
            steps.iter().map(|step| (*step).to_owned()).collect(),
        )])
    }

    #[test]
    fn only_a_change_is_noted() {
        let mut log = String::new();
        assert_eq!(changes(&log, &Held::new()), Vec::<String>::new());
        for (now, noted) in [
            (held(&["s2", "s3"]), Some("parallel acme/app holds s2,s3")),
            (held(&["s2", "s3"]), None),
            (held(&["s3"]), Some("parallel acme/app holds s3")),
            (Held::new(), Some("parallel acme/app holds none")),
            (Held::new(), None),
        ] {
            let notes = changes(&log, &now);
            assert_eq!(notes.first().map(String::as_str), noted);
            for note in notes {
                log.push_str(&line("2026-01-01T00:00:00Z", "note", &note));
                log.push('\n');
            }
        }
    }

    #[test]
    fn the_summary_adds_the_sessions_up() {
        let session = |lines: &[(&str, &str, &str)]| {
            let text = lines
                .iter()
                .map(|(label, time, text)| {
                    let line = line(&format!("2026-01-01T{time}:00Z"), "note", text);
                    format!("### {label}\n{line}\n")
                })
                .collect::<Vec<_>>()
                .concat();
            parse_timeline(&text).0
        };
        let first = session(&[
            ("run", "01:00", "parallel acme/app holds s2,s3"),
            ("run", "01:10", "parallel acme/app holds s3"),
            ("run", "01:30", "parallel acme/app holds none"),
            ("run", "01:40", "parallel acme/lib holds x"),
            ("run", "01:40", "parallel acme/lib holds none"),
        ]);
        // Still held when the session ended.
        let second = session(&[
            ("run", "03:00", "parallel acme/app holds s3"),
            ("s1", "03:20", "parallel acme/app holds none"),
            ("s1", "03:45", "landed"),
        ]);
        assert_eq!(
            reported(&[first.clone(), second], true, "Done.\n"),
            "Done.\n\nThe line `Parallel: acme/app` held ready steps back for 1 h 15 min."
        );
        assert!(reported(&[first], false, "Done.").contains("for at least 0 h 30 min."));
        assert_eq!(reported(&[], true, "Done."), "Done.");
    }
}
