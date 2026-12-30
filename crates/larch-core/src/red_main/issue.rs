//! The issues about a red default branch.
//!
//! They hold numbers, commits and the bounded names of a [`Failure`], and no
//! text of a log.

use super::claim::{Failure, Incident};
use std::fmt::Write as _;

const TITLE_CHARS: usize = 200;
/// The most failures that an issue lists.
const LISTED: usize = 20;

/// What an issue is for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// The default branch is red, and the claim's owner repairs it at once.
    Emergency,
    /// It turned green without a repair. Nobody has to wait for this one.
    Unrepaired,
}

/// The line that finds the issue again. It holds the incident's id alone, so
/// it never changes.
#[must_use]
pub fn marker(id: &str) -> String {
    format!("<!-- larch-red-main:{id} -->")
}

/// The issue's title.
#[must_use]
pub fn title(kind: Kind, incident: &Incident) -> String {
    let start = match kind {
        Kind::Emergency => "Emergency main fix",
        Kind::Unrepaired => "[BUG] Failed on main and turned green without a repair",
    };
    let first = incident.failures.first().map(Failure::display);
    let mut title = format!("{start}: {}", first.unwrap_or_default());
    if title.chars().count() > TITLE_CHARS {
        title = title.chars().take(TITLE_CHARS - 1).collect();
        title.push('…');
    }
    match incident.failures.len() {
        0 | 1 => title,
        more => format!("{title} (+{})", more - 1),
    }
}

/// The issue's body. `repository` is `owner/name` on github.com.
#[must_use]
pub fn body(kind: Kind, incident: &Incident, repository: &str) -> String {
    let mut body = match kind {
        Kind::Emergency => String::from(
            "The default branch is red. One session of larch has claimed the repair and works on it now. The others go on with their work, and their merges wait.\n",
        ),
        Kind::Unrepaired => String::from(
            "This failed on the default branch, which then turned green without a repair, so it may be flaky. Nobody has claimed it, and nothing waits for it.\n",
        ),
    };
    body.push_str("\n**Failed**\n\n");
    for failure in incident.failures.iter().take(LISTED) {
        let _ = writeln!(body, "- `{}`", failure.display());
    }
    let left = incident.failures.len().saturating_sub(LISTED);
    if left > 0 {
        let _ = writeln!(body, "- and {left} more");
    }
    let _ = writeln!(body, "\n{}", seen_in(incident, repository));
    let _ = writeln!(body, "- First red commit: {}", incident.first_red);
    match &incident.last_green {
        Some(commit) => {
            let _ = writeln!(body, "- Last green commit before it: {commit}");
        }
        None => body.push_str("- No green run before it was found.\n"),
    }
    let _ = write!(body, "\n{}\n", marker(&incident.id));
    body
}

/// The line that names the newest run with the failure, for a body or for a
/// comment on an issue that exists.
#[must_use]
pub fn seen_in(incident: &Incident, repository: &str) -> String {
    let run = incident.seen.run;
    format!(
        "- Run: https://github.com/{repository}/actions/runs/{run}, attempt {}",
        incident.seen.attempt
    )
}

#[cfg(test)]
mod tests {
    use super::{Kind, body, marker, seen_in, title};
    use crate::red_main::{
        FailureKey,
        claim::{Failure, Incident, Seen},
    };

    fn incident(tests: usize) -> Incident {
        let failures = (0..tests).map(|id| {
            Failure::from(&FailureKey {
                job: "rust-full shard 12".to_owned(),
                test: format!("larch-cli::integration a::t{id}"),
                is_unique: true,
            })
        });
        Incident {
            id: "d".repeat(32),
            issue: None,
            failures: failures.collect(),
            seen: Seen { run: 7, attempt: 2 },
            first_red: "bad".to_owned(),
            last_green: Some("good".to_owned()),
            began: 7,
            in_repair: false,
            merge_commits: Vec::new(),
        }
    }

    #[test]
    fn an_issue_names_the_failures_the_run_and_the_commits() {
        let one = incident(1);
        assert_eq!(
            title(Kind::Emergency, &one),
            "Emergency main fix: rust-full shard 12: larch-cli::integration a::t0"
        );
        let text = body(Kind::Emergency, &one, "o/r");
        for part in [
            "- `rust-full shard 12: larch-cli::integration a::t0`\n",
            "- Run: https://github.com/o/r/actions/runs/7, attempt 2\n",
            "- First red commit: bad\n",
            "- Last green commit before it: good\n",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(text.ends_with(&format!("{}\n", marker(&one.id))));
        assert!(text.contains(&seen_in(&one, "o/r")));
        assert!(title(Kind::Emergency, &incident(3)).ends_with("a::t0 (+2)"));
        assert!(body(Kind::Emergency, &incident(25), "o/r").contains("\n- and 5 more\n"));
    }

    #[test]
    fn an_unrepaired_failure_holds_nobody_up() {
        let text = body(Kind::Unrepaired, &incident(1), "o/r");
        assert!(text.contains("nothing waits for it"), "{text}");
        assert!(!title(Kind::Unrepaired, &incident(1)).contains("Emergency"));
    }
}
