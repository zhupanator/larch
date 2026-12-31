//! The issues about a red default branch.
//!
//! They hold numbers, commits and the bounded names of a [`Failure`], and no
//! text of a log. Larch only adds to them, so what a person wrote stays.

use super::{
    checks::CHECKS,
    claim::{Failure, Incident, Seen},
};
use regex::Regex;
use std::{fmt::Write as _, sync::LazyLock};

/// GitHub refuses a body of more than 65536 characters. What would make one
/// longer than this becomes a comment.
pub const MAX_BODY: usize = 60_000;
const TITLE_CHARS: usize = 200;
/// How the body of each of these begins. Text that quotes one holds it later.
pub const MARKER: &str = "<!-- larch-red-main:";

static FAILURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<!-- larch-red-main-failure:([0-9a-f*]+\.[0-9a-f*]+) -->")
        .expect("failure marker pattern")
});
static RUN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:/actions/runs/(\d+), attempt (\d+)|, the last of which ended at (\d+))")
        .expect("run pattern")
});

/// What an issue is for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// The default branch is red, and the claim's owner repairs it at once.
    Emergency,
    /// It turned green without a proven repair. Nothing waits for this one.
    Unrepaired,
    /// The scan of the default branch has new alerts. Nothing waits for them.
    Alerts,
}

/// The first line, which finds the issue again. It holds the incident's id
/// alone, so it never changes.
#[must_use]
pub fn marker(id: &str) -> String {
    format!("{MARKER}{id} -->")
}

/// The issue's title.
#[must_use]
pub fn title(kind: Kind, incident: &Incident) -> String {
    let start = match kind {
        Kind::Emergency => "Emergency main fix",
        Kind::Unrepaired => "[BUG] Failed on main, then green without a proven repair",
        Kind::Alerts => "Code scanning on main",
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

/// What an issue of this `kind` says first, and what is added when one becomes
/// of this kind.
#[must_use]
pub const fn opening(kind: Kind) -> &'static str {
    match kind {
        Kind::Emergency => {
            "The default branch is red. One session of larch has claimed the repair and works on it now. The others go on with their work, and their merges wait.\n"
        }
        Kind::Unrepaired => {
            "This failed on the default branch, which is green again. Larch knows of no proven repair, so it may be flaky. Nobody has claimed it, and nothing waits for it.\n"
        }
        Kind::Alerts => {
            "The scan of the default branch has new alerts. The log of its run links to them. What an alert says is not public, so write nothing about a real weakness here. Fix the code, or let a person with that right dismiss a false alarm with its reason. The run stays red until then. Nobody has claimed it, and nothing waits for it.\n"
        }
    }
}

/// The issue's body. `repository` is `owner/name` on github.com.
#[must_use]
pub fn body(kind: Kind, incident: &Incident, repository: &str) -> String {
    let (marker, opening) = (marker(&incident.id), opening(kind));
    let mut body = format!("{marker}\n{opening}\n**Failed**\n\n");
    body.extend(incident.failures.iter().map(failure_line));
    let _ = write!(body, "\n{}", seen_line(incident, repository));
    let _ = writeln!(body, "- First red commit: {}", incident.first_red);
    if let Some(commit) = &incident.last_green {
        let _ = writeln!(body, "- Last green commit before it: {commit}");
    }
    body
}

/// The line about one failure, by which [`failures`] finds it.
#[must_use]
pub fn failure_line(failure: &Failure) -> String {
    let (name, token) = (failure.display(), failure.token());
    format!("- `{name}` <!-- larch-red-main-failure:{token} -->\n")
}

/// The line about one attempt of a run with a failure of the issue.
#[must_use]
pub fn run_line(seen: Seen, repository: &str) -> String {
    let Seen { run, attempt } = seen;
    format!("- Run: https://github.com/{repository}/actions/runs/{run}, attempt {attempt}\n")
}

/// What showed the newest failure of `incident`: a run, or the checks of a commit.
#[must_use]
pub fn seen_line(incident: &Incident, repository: &str) -> String {
    let Seen { run, .. } = incident.seen;
    if incident.workflows.contains_key(CHECKS.name) {
        return format!(
            "- Checks of the default branch, the last of which ended at {run} (Unix time)\n"
        );
    }
    run_line(incident.seen, repository)
}

/// The failures that an issue's `body` names.
#[must_use]
pub fn failures(body: &str) -> Vec<Failure> {
    FAILURE
        .captures_iter(body)
        .filter_map(|found| Failure::from_token(&found[1]))
        .collect()
}

/// The attempts that an issue's `body` names.
#[must_use]
pub fn runs(body: &str) -> Vec<Seen> {
    RUN.captures_iter(body)
        .filter_map(|found| {
            Some(Seen {
                run: found
                    .get(1)
                    .or_else(|| found.get(3))?
                    .as_str()
                    .parse()
                    .ok()?,
                attempt: found
                    .get(2)
                    .map_or(Some(1), |own| own.as_str().parse().ok())?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Kind, body, failures, marker, runs, title};
    use crate::{
        red_main::{
            FailureKey,
            checks::CHECKS,
            claim::{Failure, Incident, Seen},
        },
        redaction::redact,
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
            workflows: std::collections::BTreeMap::new(),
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
            "- `rust-full shard 12: larch-cli::integration a::t0` <!--",
            "- Run: https://github.com/o/r/actions/runs/7, attempt 2\n",
            "- First red commit: bad\n",
            "- Last green commit before it: good\n",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(text.starts_with(&format!("{}\n", marker(&one.id))));
        assert!(title(Kind::Emergency, &incident(3)).ends_with("a::t0 (+2)"));
        let mut checks = one.clone();
        checks.seen = Seen { run: 9, attempt: 1 };
        (checks.workflows).insert(CHECKS.name.to_owned(), checks.seen);
        let text = body(Kind::Emergency, &checks, "o/r");
        assert!(!text.contains("/actions/"), "{text}");
        assert_eq!(runs(&text), [checks.seen]);
        let text = body(Kind::Unrepaired, &one, "o/r");
        assert!(text.contains("nothing waits for it"), "{text}");
        assert!(!title(Kind::Unrepaired, &one).contains("Emergency"));
    }

    #[test]
    fn what_a_body_holds_is_read_back_after_the_redaction() {
        let one = incident(3);
        let text = body(Kind::Emergency, &one, "o/r");
        let text = redact(&text).text().to_owned();
        let read = failures(&text);
        assert_eq!(read.len(), 3);
        assert!(read.iter().zip(&one.failures).all(|(a, b)| a.names(b)));
        assert!(!read[0].names(&one.failures[1]));
        assert_eq!(runs(&text), [one.seen]);
        assert!(text.starts_with(&marker(&one.id)));
    }
}
