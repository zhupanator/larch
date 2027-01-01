//! Where a drafted plan's blockers come from (#10466).
//!
//! The session agent says of each `blocked_by` item whether an issue states
//! it, the operator ordered it, or it inferred it, with the reason. A blocker
//! that is stated, ordered or linked on the forge stays; an inferred one that
//! only gives an order becomes `merge_after` or goes, with the reason kept.

use super::{
    forge::{Failure, Issue},
    table::{StateTable, Step, project_of, reference_step},
};
use crate::{parse_prose_blockers, plan_shape::PlanShape, sanitize_diagnostic_line};
use std::collections::BTreeSet;

/// What a row says of one wait.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Word {
    Stated,
    Ordered,
    Inferred,
    MergeAfter,
    Dropped,
}

impl Word {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "stated" => Self::Stated,
            "ordered" => Self::Ordered,
            "inferred" => Self::Inferred,
            "merge_after" => Self::MergeAfter,
            "dropped" => Self::Dropped,
            _ => return None,
        })
    }
}

/// One row: `<step>\t<blocker>\t<word>\t<reason or ->`.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Row<'a> {
    step: &'a str,
    item: &'a str,
    word: Word,
    text: &'a str,
    reason: Option<&'a str>,
}

/// One of the forge's own links: `issue` is blocked by `blocker`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Link {
    pub issue: String,
    pub blocker: String,
    /// Whether the blocker is still open.
    pub open: bool,
}

/// `why`, which kept what blocks `child` from being read, with the child's name.
///
/// The whole reading of an epic's links fails with it: a plan made without one child's
/// links can have that child start before what blocks it (#10690).
#[must_use]
pub fn links_unread(child: &str, mut why: Failure) -> Failure {
    why.detail = format!("what blocks {child} can't be read: {}", why.detail);
    why
}

/// What stands for a blocker that the forge counts and doesn't show to this
/// account.
pub const HIDDEN: &str = "an item that this account can't read";

/// An open item that blocks another on the forge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Blocker {
    /// The issue or the epic, or [`HIDDEN`].
    pub reference: String,
    /// Empty where the forge doesn't tell it.
    pub title: String,
}

impl Blocker {
    /// One that the account may not read, which counts as open.
    #[must_use]
    pub fn hidden() -> Self {
        Self {
            reference: HIDDEN.to_owned(),
            title: String::new(),
        }
    }

    /// What is known of it, for the operator alone: another project's title may
    /// not be for the epic's readers.
    #[must_use]
    pub fn named(&self) -> String {
        if self.title.is_empty() {
            self.reference.clone()
        } else {
            format!(
                "{} \"{}\"",
                self.reference,
                sanitize_diagnostic_line(&self.title)
            )
        }
    }
}

/// What the check found.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Checked {
    pub faults: Vec<String>,
    pub warnings: Vec<String>,
    /// The blockers that stay without a reason, for the operator to read.
    pub unexplained: Vec<String>,
    /// The inferred blockers that went, each with why.
    pub changed: Vec<String>,
}

/// Check `rows` and the forge's `links` against the drafted `table`.
#[must_use]
pub fn check(table: &StateTable, rows: &str, links: &[Link]) -> Checked {
    let mut checked = Checked::default();
    let rows = read(table, rows, &mut checked.faults);
    let said =
        |step: &str, item: &str| rows.iter().find(|row| (row.step, row.item) == (step, item));
    for row in &rows {
        row_fits(table, row, &mut checked);
    }
    let mut linked = BTreeSet::new();
    for link in links.iter().filter(|link| link.open) {
        let of = |issue: &str| -> Vec<&Step> {
            let steps = table.steps.iter().filter(|step| !step.state.is_finished());
            steps
                .filter(|step| step.issue.as_deref() == Some(issue))
                .collect()
        };
        let (steps, blockers) = (of(&link.issue), of(&link.blocker));
        if blockers.is_empty() && !steps.is_empty() {
            checked.warnings.push(format!(
                "{} is blocked by {} on the forge, which no unfinished step works on",
                link.issue, link.blocker
            ));
        }
        for step in steps {
            for blocker in &blockers {
                let agreed = format!("{}:agreed", blocker.name);
                let loosened = said(&step.name, &agreed)
                    .is_some_and(|row| matches!(row.word, Word::Stated | Word::Ordered));
                linked.insert((step.name.as_str(), blocker.name.as_str()));
                if step.blocked_by.contains(&blocker.name)
                    || (loosened && step.blocked_by.contains(&agreed))
                    || split_across(table, step, blocker)
                {
                    continue;
                }
                checked.faults.push(format!(
                    "step `{}`: {} is blocked by {} on the forge, so its blocked_by names `{}`",
                    step.name, link.issue, link.blocker, blocker.name
                ));
            }
        }
    }
    for step in table.steps.iter().filter(|step| !step.state.is_finished()) {
        for item in &step.blocked_by {
            let (name, _) = reference_step(item);
            let row = said(&step.name, item);
            if table.get(name).is_none_or(|step| step.state.is_finished())
                || row.is_some_and(|row| row.reason.is_some())
            {
                continue;
            }
            let from = if linked.contains(&(step.name.as_str(), name)) {
                "linked"
            } else {
                row.map_or("no source given", |row| row.text)
            };
            checked
                .unexplained
                .push(format!("{} waits for {item} ({from})", step.name));
        }
    }
    checked
}

/// Warn of each step whose issue seems to state a blocker that neither its
/// `blocked_by` nor `rows` has. Only a reader can tell, so it is no fault.
#[must_use]
pub fn unread(table: &StateTable, rows: &str, issues: &[Issue]) -> Vec<String> {
    let rows = read(table, rows, &mut Vec::new());
    let mut warnings = Vec::new();
    for step in table.steps.iter().filter(|step| !step.state.is_finished()) {
        let named = |issue: &&Issue| step.issue.as_ref() == Some(&issue.reference);
        let Some(own) = issues.iter().find(named) else {
            continue;
        };
        let section = blockers_section(&own.body);
        let inline = parse_prose_blockers(&own.body);
        for other in table.steps.iter().filter(|step| !step.state.is_finished()) {
            let Some(issue) = issues
                .iter()
                .find(|issue| other.issue.as_ref() == Some(&issue.reference))
                .filter(|issue| issue.reference != own.reference)
            else {
                continue;
            };
            let known = step
                .blocked_by
                .iter()
                .any(|item| reference_step(item).0 == other.name)
                || rows
                    .iter()
                    .any(|row| row.step == step.name && reference_step(row.item).0 == other.name)
                || split_across(table, step, other);
            if !known && names(&section, &inline, own, issue) {
                warnings.push(format!(
                    "step `{}`: its issue may state that it waits for `{}`: read it, then keep that blocker or give a row that says why it is none",
                    step.name, other.name
                ));
            }
        }
    }
    warnings
}

/// The text under each `Depends on` or `Blocked by` heading of `body`.
fn blockers_section(body: &str) -> String {
    let mut inside = false;
    let mut section = String::new();
    for line in body.lines() {
        if line.starts_with('#') {
            let heading = line.trim_start_matches('#').trim().to_ascii_lowercase();
            inside = heading.starts_with("depends on") || heading.starts_with("blocked by");
        } else if inside {
            section.push_str(line);
            section.push('\n');
        }
    }
    section
}

/// Whether `section`, or the numbers `inline` that `own`'s text gives, name
/// `issue`: by its title without its tags, or by its number.
fn names(section: &str, inline: &[u64], own: &Issue, issue: &Issue) -> bool {
    let mut title = issue.title.trim();
    while let Some((_, rest)) = title
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
    {
        title = rest.trim_start();
    }
    let Some((_, number)) = issue.reference.rsplit_once('#') else {
        return false;
    };
    let near = project_of(&own.reference) == project_of(&issue.reference);
    let referred = |reference: &str| {
        section.match_indices(reference).any(|(at, _)| {
            let before = section[..at].chars().next_back();
            let after = section[at + reference.len()..].chars().next();
            before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_ascii_digit())
        })
    };
    (!title.is_empty() && section.contains(title))
        || referred(&issue.reference)
        || (near
            && (referred(&format!("#{number}"))
                || inline.iter().any(|named| named.to_string() == number)))
}

/// The rows of `text`, each malformed or doubled one a fault.
fn read<'a>(table: &StateTable, text: &'a str, faults: &mut Vec<String>) -> Vec<Row<'a>> {
    let mut rows: Vec<Row<'a>> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let cells: Vec<&str> = line.split('\t').map(str::trim).collect();
        let row = match cells[..] {
            [step, item, text, reason] => Word::parse(text).map(|word| Row {
                step,
                item,
                word,
                text,
                reason: Some(reason).filter(|reason| reason.chars().any(char::is_alphanumeric)),
            }),
            _ => None,
        };
        let Some(row) = row else {
            faults.push(format!("blockers: \"{line}\" is no row <step>, <blocker>, stated|ordered|inferred|merge_after|dropped, <reason or ->"));
            continue;
        };
        let (name, _) = reference_step(row.item);
        if let Some(name) = [row.step, name]
            .iter()
            .find(|name| table.get(name).is_none())
        {
            faults.push(format!("blockers: `{name}` is no step of the draft"));
        } else if rows
            .iter()
            .any(|had| had.step == row.step && reference_step(had.item).0 == name)
        {
            faults.push(format!(
                "blockers: step `{}` and `{name}` are given twice",
                row.step
            ));
        } else {
            rows.push(row);
        }
    }
    rows
}

/// Hold one row against the table's cells.
fn row_fits(table: &StateTable, row: &Row<'_>, checked: &mut Checked) {
    let Some(step) = table.get(row.step) else {
        return;
    };
    let (name, _) = reference_step(row.item);
    let names = |items: &[String]| items.iter().any(|item| reference_step(item).0 == name);
    // A plain item waits longer than `<step>:agreed`, never less.
    let kept = step
        .blocked_by
        .iter()
        .any(|item| item == row.item || item == name);
    let fault = match row.word {
        Word::Stated | Word::Ordered | Word::Inferred if kept => return,
        Word::Stated | Word::Ordered => format!("its blocked_by must keep `{}`", row.item),
        Word::Inferred => format!(
            "its blocked_by has no `{}`: say `merge_after` or `dropped`, and why",
            row.item
        ),
        Word::MergeAfter if names(&step.blocked_by) || !names(&step.merge_after) => {
            format!("`{name}` belongs in its merge_after, and not in its blocked_by")
        }
        Word::Dropped if names(&step.blocked_by) => {
            format!("its blocked_by still has `{name}`")
        }
        Word::MergeAfter | Word::Dropped => match row.reason {
            Some(reason) => {
                let now = if row.word == Word::MergeAfter {
                    "lands after"
                } else {
                    "needs nothing of"
                };
                checked.changed.push(format!(
                    "{} {now} {name}, and doesn't wait for it to start: {reason}",
                    step.name
                ));
                return;
            }
            None => format!("say why it no longer waits for `{name}`"),
        },
    };
    checked
        .faults
        .push(format!("blockers: step `{}`: {fault}", step.name));
}

/// Whether the wait of `step` for `blocker` can't be, since an issue of several
/// steps is split across it: `blocker` waits for `step`, and other unfinished
/// steps of their two issues have the wait.
fn split_across(table: &StateTable, step: &Step, blocker: &Step) -> bool {
    waits(table, blocker, &step.name)
        && table
            .steps
            .iter()
            .filter(|other| other.issue == step.issue && !other.state.is_finished())
            .flat_map(|other| &other.blocked_by)
            .filter_map(|item| table.get(reference_step(item).0))
            .any(|other| other.issue == blocker.issue && !other.state.is_finished())
}

/// Whether `step` waits for `other`, over any number of steps.
fn waits(table: &StateTable, step: &Step, other: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut open: Vec<&str> = step.blocked_by.iter().map(String::as_str).collect();
    while let Some(item) = open.pop() {
        let (name, _) = reference_step(item);
        if name == other {
            return true;
        }
        if seen.insert(name)
            && let Some(step) = table.get(name)
        {
            open.extend(step.blocked_by.iter().map(String::as_str));
        }
    }
    false
}

/// The figures of the table's unfinished steps, by `blocked_by` alone: a
/// `merge_after` holds no start.
#[must_use]
pub fn figures(table: &StateTable) -> Vec<(&'static str, String)> {
    let steps: Vec<&Step> = table
        .steps
        .iter()
        .filter(|step| !step.state.is_finished())
        .collect();
    if steps.is_empty() {
        return Vec::new();
    }
    let position = |item: &String| {
        let (name, _) = reference_step(item);
        steps.iter().position(|step| step.name == name)
    };
    let blockers: Vec<Vec<usize>> = steps
        .iter()
        .map(|step| step.blocked_by.iter().filter_map(position).collect())
        .collect();
    let names: Vec<String> = steps.iter().map(|step| step.name.clone()).collect();
    PlanShape::of(&blockers).map_or_else(Vec::new, |shape| shape.rows(&names))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::implement_epic::table::{StepKind, StepState, list};

    /// Steps `(name, blocked_by, merge_after)`, step `n` on issue `o/r#n`.
    fn table(rows: &[(&str, &str, &str)]) -> StateTable {
        let steps = rows.iter().map(|(name, blocked, after)| {
            let number = name.trim_end_matches(char::is_alphabetic);
            let mut step = Step::new(name, StepKind::Issue, Some(&format!("o/r#{number}")));
            step.blocked_by = list(blocked);
            step.merge_after = list(after);
            step
        });
        StateTable::new(steps.collect())
    }

    fn link(issue: u32, blocker: u32) -> Link {
        Link {
            issue: format!("o/r#{issue}"),
            blocker: format!("o/r#{blocker}"),
            open: true,
        }
    }

    #[test]
    fn a_stated_or_linked_blocker_stays_and_is_listed_without_a_reason() {
        let kept = table(&[("1", "-", "-"), ("2", "1", "-"), ("3", "1,2", "-")]);
        let rows = "2\t1\tstated\t-\n3\t2\tordered\tthe operator's word\n";
        let checked = check(&kept, rows, &[link(3, 1)]);
        assert_eq!(checked.faults, Vec::<String>::new());
        assert_eq!(
            checked.unexplained,
            ["2 waits for 1 (stated)", "3 waits for 1 (linked)"]
        );

        let gone = table(&[("1", "-", "-"), ("2", "-", "1"), ("3", "2:agreed", "-")]);
        let checked = check(&gone, rows, &[link(3, 1)]);
        assert_eq!(
            checked.faults,
            [
                "blockers: step `2`: its blocked_by must keep `1`",
                "blockers: step `3`: its blocked_by must keep `2`",
                "step `3`: o/r#3 is blocked by o/r#1 on the forge, so its blocked_by names `1`",
            ]
        );
        // No row turns a link into an order.
        let checked = check(&gone, "2\t1\tmerge_after\tonly the order\n", &[link(2, 1)]);
        assert_eq!(checked.faults.len(), 1, "{checked:?}");
    }

    #[test]
    fn an_inferred_order_becomes_merge_after_with_its_reason() {
        let drafted = table(&[("1", "-", "-"), ("2", "1", "-"), ("3", "2", "-")]);
        let rows = "2\t1\tinferred\tits parser\n3\t2\tinferred\t-\n";
        let checked = check(&drafted, rows, &[]);
        assert_eq!(checked.unexplained, ["3 waits for 2 (inferred)"]);

        let wider = table(&[("1", "-", "-"), ("2", "-", "1"), ("3", "-", "-")]);
        let checked = check(&wider, rows, &[]);
        assert_eq!(checked.faults.len(), 2, "{checked:?}");
        let rows = "2\t1\tmerge_after\tboth change the menu\n3\t2\tdropped\tno shared code\n";
        let checked = check(&wider, rows, &[]);
        assert_eq!(checked.faults, Vec::<String>::new());
        assert_eq!(
            checked.changed,
            [
                "2 lands after 1, and doesn't wait for it to start: both change the menu",
                "3 needs nothing of 2, and doesn't wait for it to start: no shared code",
            ]
        );
        for (table, rows) in [
            (&wider, "2\t1\tmerge_after\t-\n"),
            (&wider, "3\t2\tmerge_after\twhy\n"),
            (&drafted, "2\t1\tmerge_after\twhy\n"),
            (&drafted, "2\t1\tdropped\twhy\n"),
            (&drafted, "2\t1\tguess\twhy\n"),
            (&drafted, "2\t1\tstated\n"),
            (&drafted, "2\t9\tstated\t-\n"),
            (&drafted, "2\t1\tstated\t-\n2\t1:agreed\tdropped\twhy\n"),
        ] {
            assert_eq!(check(table, rows, &[]).faults.len(), 1, "{rows}");
        }
    }

    #[test]
    fn a_draft_without_rows_keeps_its_blockers() {
        let drafted = table(&[("1", "-", "-"), ("2", "1", "-")]);
        let checked = check(&drafted, "", &[]);
        assert_eq!(checked.faults, Vec::<String>::new());
        assert_eq!(checked.unexplained, ["2 waits for 1 (no source given)"]);
    }

    #[test]
    fn a_link_reads_agreed_finished_split_and_outside_blockers() {
        // The issue or the operator may say that agreement is enough.
        let agreed = table(&[("1", "-", "-"), ("2", "1:agreed", "-")]);
        assert_eq!(check(&agreed, "", &[link(2, 1)]).faults.len(), 1);
        let rows = "2\t1:agreed\tstated\tits form\n";
        assert_eq!(check(&agreed, rows, &[link(2, 1)]), Checked::default());

        // A link between two issues, one of them split around the other.
        let split = table(&[("2a", "-", "-"), ("1", "2a", "-"), ("2b", "1", "-")]);
        assert_eq!(check(&split, "", &[link(2, 1)]).faults.len(), 0);
        let mut loose = table(&[("2a", "-", "-"), ("1", "2a", "-"), ("2b", "1:agreed", "-")]);
        let rows = "2b\t1:agreed\tstated\tits form\n";
        assert_eq!(check(&loose, rows, &[link(2, 1)]).faults.len(), 0);
        assert_eq!(check(&loose, "", &[link(2, 1)]).faults.len(), 1);
        // A dropped step keeps no link.
        loose.steps[2].state = StepState::Dropped;
        assert_eq!(check(&loose, "", &[link(2, 1)]).faults.len(), 1);

        // The same without a split only turns the link round.
        let turned = table(&[("1", "2", "-"), ("2", "-", "-")]);
        assert_eq!(check(&turned, "", &[link(2, 1)]).faults.len(), 1);

        let mut done = table(&[("1", "-", "-"), ("2", "-", "-")]);
        done.steps[0].state = StepState::Done;
        let checked = check(&done, "", &[link(2, 1), link(2, 7)]);
        assert_eq!(checked.faults, Vec::<String>::new());
        assert_eq!(checked.warnings.len(), 2, "{checked:?}");
        let closed = Link {
            open: false,
            ..link(2, 1)
        };
        assert_eq!(check(&done, "", &[closed]), Checked::default());
    }

    #[test]
    fn an_issue_that_seems_to_state_a_blocker_is_named_until_a_row_answers() {
        let issue = |number: u32, title: &str, body: &str| Issue {
            reference: format!("o/r#{number}"),
            title: title.to_owned(),
            body: body.to_owned(),
            open: true,
            status: None,
            labels: Vec::new(),
            url: String::new(),
            author: None,
            resolution: None,
            members_only: false,
        };
        let drafted = table(&[("1", "-", "-"), ("2", "-", "-"), ("12", "1", "-")]);
        for (body, named) in [
            ("## Blocked by\n\n- Keep the orders: its store\n", 1),
            ("## Depends on\n\n- #1, for its type.\n\n## Tests\n", 1),
            ("It is blocked by #1.", 1),
            ("## Depends on\n\n- Nothing.\n\n## Not here\n\n- #1\n", 0),
            ("## Depends on\n\n- #12 and #100\n", 1),
            ("## Depends on\n\n- a/b#1\n", 0),
        ] {
            let issues = [
                issue(1, "[LEAF OF 9] Keep the orders", ""),
                issue(2, "[BUG] [LEAF OF 9] Show the orders", body),
                issue(12, "Help", "## Depends on\n\n- #1\n"),
            ];
            let warnings = unread(&drafted, "", &issues);
            assert_eq!(warnings.len(), named, "{body}: {warnings:?}");
            let rows = "2\t1\tdropped\tthe issue means the old store\n2\t12\tdropped\tx\n";
            assert_eq!(unread(&drafted, rows, &issues), Vec::<String>::new());
        }
    }

    #[test]
    fn the_figures_count_unfinished_steps_and_no_merge_after() {
        let mut plan = table(&[
            ("1", "-", "-"),
            ("2", "1", "-"),
            ("3", "2:agreed", "-"),
            ("4", "-", "3"),
        ]);
        plan.steps[0].state = StepState::Done;
        let rows = figures(&plan);
        assert_eq!(rows[0].1, "2 of 3: 2 > 3");
        assert_eq!(rows[1].1, "2");
        assert_eq!(rows[2].1, "2 1");
        for step in &mut plan.steps {
            step.state = StepState::Done;
        }
        assert_eq!(figures(&plan), Vec::new());
    }
}
