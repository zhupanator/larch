//! A drafted plan's dependency rows with their reasons, and its figures
//! (#10466).
//!
//! `/epic` drafts `<blocker>\t<blocked>\t<reason>` rows. The reason goes into
//! the blocked leaf's body, where its owner and a later `/implement-epic` read
//! it. The record, its edge list and `/issue`'s rows stay as they were, so
//! that every older epic and record reads as before.

use super::{EpicRefusal, ProposalRecord};
use crate::{
    issue::input::{InputMode, parse_issue_input},
    plan_shape::PlanShape,
    text::{is_python_whitespace, split_text_lines},
};
use std::fmt::Write as _;

/// A drafted dependency row says no reason.
pub const DEPENDENCY_WITHOUT_REASON: EpicRefusal = EpicRefusal("dependency-without-reason");

/// A drafted batch with each blocker and its reason in the blocked leaf, and
/// the edge rows without their reasons.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExplainedDraft {
    pub batch: String,
    pub deps: String,
}

/// Move the reasons of `deps` into the leaves of `batch`. Whatever else is
/// wrong with either stays as it is, for the composer to refuse.
///
/// # Errors
/// [`DEPENDENCY_WITHOUT_REASON`], with each such row's two leaves named.
pub fn explain_dependencies(
    batch: &str,
    deps: &str,
) -> Result<ExplainedDraft, (EpicRefusal, String)> {
    let parsed = parse_issue_input(batch);
    let title = |index: &str| {
        let item = index.parse::<usize>().ok()?.checked_sub(1)?;
        let title = parsed.items.get(item)?.title.trim();
        Some((item, title))
    };
    let named = |index: &str| {
        title(index).map_or_else(
            || format!("leaf {index}"),
            |(_, title)| format!("leaf {index} ({title})"),
        )
    };
    let mut blockers = vec![String::new(); parsed.items.len()];
    let mut rows = String::new();
    let mut silent = Vec::new();
    for line in split_text_lines(deps) {
        let mut cells = line.splitn(3, '\t');
        let (Some(blocker), Some(blocked)) = (cells.next(), cells.next()) else {
            let _ = writeln!(rows, "{line}");
            continue;
        };
        let _ = writeln!(rows, "{blocker}\t{blocked}");
        let reason = cells.next().unwrap_or_default();
        let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        if !reason.chars().any(char::is_alphanumeric) {
            silent.push(format!("{} on {}", named(blocked), named(blocker)));
        } else if let (Some((_, title)), Some((item, _))) = (title(blocker), title(blocked)) {
            let _ = writeln!(blockers[item], "- {title}: {reason}");
        }
    }
    if !silent.is_empty() {
        return Err((
            DEPENDENCY_WITHOUT_REASON,
            format!(
                "no reason is given for the dependency of {}",
                silent.join(", of ")
            ),
        ));
    }
    let sound =
        parsed.mode == InputMode::Generic && !parsed.items.iter().any(|item| item.malformed);
    if !sound || blockers.iter().all(String::is_empty) {
        return Ok(ExplainedDraft {
            batch: batch.to_owned(),
            deps: rows,
        });
    }
    let mut batch = String::new();
    for (item, blockers) in parsed.items.iter().zip(blockers) {
        let body = item.body.trim_matches(is_python_whitespace);
        let _ = writeln!(batch, "### {}\n\n{body}\n", item.title.trim());
        // A leaf with no body is refused, so it gets none here.
        if !blockers.is_empty() && !body.is_empty() {
            let _ = writeln!(batch, "## Blocked by\n\n{blockers}");
        }
    }
    Ok(ExplainedDraft { batch, deps: rows })
}

/// The figures of a composed plan, each leaf by its number and title.
#[must_use]
pub fn plan_figures(record: &ProposalRecord) -> Vec<(&'static str, String)> {
    let position = |identity: &str| {
        record
            .leaves
            .iter()
            .position(|leaf| leaf.identity == identity)
    };
    let mut blockers = vec![Vec::new(); record.leaves.len()];
    for edge in &record.dependency_edges {
        if let (Some(blocker), Some(blocked)) = (position(&edge.blocker), position(&edge.blocked)) {
            blockers[blocked].push(blocker);
        }
    }
    let prefix = format!("[LEAF OF {}] ", record.epic);
    let names: Vec<String> = record
        .leaves
        .iter()
        .zip(1..)
        .map(|(leaf, n)| {
            let title = leaf.title.strip_prefix(&prefix).unwrap_or(&leaf.title);
            format!("{n} {title}")
        })
        .collect();
    PlanShape::of(&blockers).map_or_else(Vec::new, |shape| shape.rows(&names))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EpicSnapshot, prepare_proposal_from_batch};

    const BATCH: &str = "### Store\n\nKeep it.\n\n### Page\n\nShow it.\n\n### Help\n\nTell it.\n";

    #[test]
    fn a_reason_goes_into_the_blocked_leaf_and_out_of_the_rows() {
        let draft = explain_dependencies(
            BATCH,
            "1\t2\tits read  function\n1\t3\tits options\n2\t3\tits URL\n",
        )
        .expect("reasons");
        assert_eq!(draft.deps, "1\t2\n1\t3\n2\t3\n");
        let snapshot = EpicSnapshot {
            number: "12".to_owned(),
            ..EpicSnapshot::default()
        };
        let (record, _) =
            prepare_proposal_from_batch(&snapshot, &draft.batch, &draft.deps).expect("record");
        assert!(record.leaves[0].body.ends_with("Keep it."));
        assert!(
            record.leaves[1]
                .body
                .ends_with("Show it.\n\n## Blocked by\n\n- Store: its read function"),
            "{}",
            record.leaves[1].body
        );
        assert!(
            record.leaves[2]
                .body
                .ends_with("## Blocked by\n\n- Store: its options\n- Page: its URL")
        );
        assert_eq!(
            plan_figures(&record)[0],
            (
                "LONGEST_CHAIN",
                "3 of 3: 1 Store > 2 Page > 3 Help".to_owned()
            )
        );
    }

    #[test]
    fn rows_without_a_reason_are_refused_with_their_leaves() {
        for row in ["1\t2", "1\t2\t", "1\t2\t - "] {
            let (refusal, detail) =
                explain_dependencies(BATCH, &format!("1\t3\tits options\n{row}\n")).expect_err(row);
            assert_eq!(refusal.reason(), "dependency-without-reason");
            assert_eq!(
                detail,
                "no reason is given for the dependency of leaf 2 (Page) on leaf 1 (Store)"
            );
        }
    }

    #[test]
    fn what_the_composer_refuses_is_left_to_it() {
        for deps in ["1\n", "x\t2\twhy\n", "1\t9\twhy\n", "1\t1\twhy\n", ""] {
            let draft = explain_dependencies(BATCH, deps).expect(deps);
            assert_eq!(
                prepare_proposal_from_batch(&EpicSnapshot::default(), &draft.batch, &draft.deps)
                    .is_ok(),
                deps.is_empty(),
                "{deps:?}"
            );
        }
    }
}
