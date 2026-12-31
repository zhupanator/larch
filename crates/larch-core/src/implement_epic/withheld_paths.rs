//! A step's log as the timeline comment publishes it where the epic's readers
//! may not all read the step's project (#9971).
//!
//! Each list of file paths that larch wrote is their count, one item of the
//! note's own form, so every reader reads on. A landing's conflict names its
//! paths in its cause, which goes whole. The log itself keeps them all.

use super::{
    conflict_round::ConflictNote,
    table::project_of,
    timeline::{LandingNote, RowsNote, Text, parse},
};
use std::{collections::BTreeSet, fmt::Write as _};

const WITHHELD: &str = "paths withheld: ";
const CAUSE: &str = "cause withheld";

/// `paths` as the one item that counts them; none stay none.
fn count(paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    vec![format!("{WITHHELD}{}", paths.len())]
}

/// Whether `path` of a note is such a count and names no path.
#[must_use]
pub fn is_count(path: &str) -> bool {
    path.strip_prefix(WITHHELD)
        .is_some_and(|count| count.parse::<usize>().is_ok())
}

/// The note of a log line that names paths, with what stands before it.
fn note(line: &str) -> Option<(&str, Text)> {
    let (before, text) = line.split_once(" note: ")?;
    let text = parse("note", text).ok()??;
    let names = match &text {
        Text::Rows(note) => !(note.conflicts.is_empty() && note.merged.is_empty()),
        Text::Conflict(note) => !note.paths.is_empty(),
        Text::Landing(LandingNote::Conflict { .. }) => true,
        _ => false,
    };
    names.then_some((before, text))
}

/// The projects of the PRs whose conflicts `log` names paths of; `None` when
/// it names no path.
#[must_use]
pub fn projects(log: &str) -> Option<BTreeSet<String>> {
    let notes: Vec<Text> = log.lines().filter_map(note).map(|(_, text)| text).collect();
    let project = |text: &Text| match text {
        Text::Conflict(ConflictNote { pr, .. })
        | Text::Landing(LandingNote::Conflict { pr, .. }) => project_of(pr).map(str::to_owned),
        _ => None,
    };
    (!notes.is_empty()).then(|| notes.iter().filter_map(project).collect())
}

/// `log` with each path list as its count.
#[must_use]
pub fn withheld(log: &str) -> String {
    let mut text = String::with_capacity(log.len());
    for line in log.split_inclusive('\n') {
        let end = if line.ends_with('\n') { "\n" } else { "" };
        match note(line.trim_end_matches(['\r', '\n'])) {
            Some((before, Text::Rows(note))) => {
                let note = RowsNote {
                    conflicts: count(&note.conflicts),
                    merged: count(&note.merged),
                };
                let _ = write!(text, "{before} note: {note}{end}");
            }
            Some((before, Text::Conflict(note))) => {
                let note = ConflictNote {
                    paths: count(&note.paths),
                    ..note
                };
                let _ = write!(text, "{before} note: {note}{end}");
            }
            Some((before, Text::Landing(LandingNote::Conflict { pr, .. }))) => {
                let note = LandingNote::Conflict {
                    pr,
                    why: CAUSE.to_owned(),
                };
                let _ = write!(text, "{before} note: {note}{end}");
            }
            _ => text.push_str(line),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::{is_count, projects, withheld};
    use crate::implement_epic::timeline::parse_timeline_for;

    #[test]
    fn a_withheld_log_reads_as_before_with_counts_for_paths() {
        let commit = "c".repeat(40);
        let log = format!(
            "- 2026-12-14T10:00:00Z note: conflict 2 o/lib#4: merged {commit}, conflicts secret/a%2Cb.rs,secret/c.rs\n\
             - 2026-12-14T10:01:00Z note: conflict 3 o/lib#4: merged {commit}, clean -\n\
             - 2026-12-14T10:02:00Z note: rows: conflicts secret/a.md; merged secret/b.md secret/c%20d.md\n\
             - 2026-12-14T10:03:00Z note: rows: clean; merged -\n\
             - 2026-12-14T10:03:30Z note: landing: ends conflict o/app#5: secret/e.rs secret/f.rs\n\
             - 2026-12-14T10:04:00Z start: s1 own"
        );
        let public = withheld(&log);
        assert_eq!(
            public,
            format!(
                "- 2026-12-14T10:00:00Z note: conflict 2 o/lib#4: merged {commit}, conflicts paths%20withheld:%202\n\
                 - 2026-12-14T10:01:00Z note: conflict 3 o/lib#4: merged {commit}, clean -\n\
                 - 2026-12-14T10:02:00Z note: rows: conflicts paths%20withheld:%201; merged paths%20withheld:%202\n\
                 - 2026-12-14T10:03:00Z note: rows: clean; merged -\n\
                 - 2026-12-14T10:03:30Z note: landing: ends conflict o/app#5: cause withheld\n\
                 - 2026-12-14T10:04:00Z start: s1 own"
            )
        );
        let (entries, bad) = parse_timeline_for(&format!("### s1\n{public}\n"), 2);
        assert!(bad.is_empty(), "{bad:?}");
        assert!(entries.iter().all(|entry| entry.form().is_ok()));
        assert!(is_count("paths withheld: 2") && !is_count("paths withheld: a.rs"));
        assert_eq!(
            projects(&log),
            Some(["o/app".to_owned(), "o/lib".to_owned()].into())
        );
        assert_eq!(
            projects("- 2026-12-14T10:03:00Z note: rows: clean; merged -\n"),
            None
        );
    }
}
