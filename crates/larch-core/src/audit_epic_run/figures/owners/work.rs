//! What the owners and fixers did (#9827): by kind of agent, by operation, at
//! each push and repair decision, what they read again, and what was asked for
//! them against what was observed. Figures of the machine that ran the
//! sessions, from the tables `read` wrote of its transcripts.

use super::{
    super::{
        cost::{evidence, paid, requests},
        helpers::{UNKNOWN, count, float, known, mean, pct, sum_count},
        page::{Cell, Page, TableRow},
        run::{Row, Run, cell},
    },
    columns, most_first,
};
use crate::audit_epic_run::read::AGENTS_FILE;
use std::collections::BTreeMap;

const WORK_FILE: &str = "agent-work.tsv";
const OPERATIONS_FILE: &str = "agent-operations.tsv";
const MOMENTS_FILE: &str = "agent-moments.tsv";
const READS_FILE: &str = "agent-reads.tsv";

const BY_KIND: &str = "Engineering agents by kind";
const BY_OPERATION: &str = "Engineering requests by operation";
const AT_MOMENTS: &str = "Context at pushes and repair decisions";
const READ_AGAIN: &str = "Text read again";
const ASSIGNED: &str = "Asked and observed assignments";
/// The headings of the sections.
pub(super) const TABLES: [&str; 5] = [BY_KIND, BY_OPERATION, AT_MOMENTS, READ_AGAIN, ASSIGNED];

const KINDS_ARE: &str = "Owners and fixers. A *procedural* owner's requests neither edited, committed nor pushed anything; an owner whose transcript wasn't read is of neither kind. *Dollars* are the recorded costs of every agent of the row. *Opening*, the mean context of an agent's first request, and the counts are of the transcripts read alone.";
const OPERATIONS_ARE: &str = "Each request is counted once, by the first that applies to its calls: *wait*, *agent*, *push*, *check*, *edit* (a commit too), *forge*, *larch*, *read*, *other*, and *text* for one with no call. A command is one program a Bash call ran. *Dollars* price the requests at the prices shipped with the larch that read the epic, so they can differ from the recorded costs.";
const MOMENTS_ARE: &str = "The context of the request that pushed, settled a triage, read a red pipeline's findings or started a fixer, in tokens.";
const READS_ARE: &str = "What the calls that print files or `--help` brought in. A line counts as read again within a run of 5 lines the agent had printed before, since its last compaction: a changed line breaks the run, so the text is unchanged. It doesn't tell whether the read was needed. *Mixed* is one call that printed several of the sources.";
const ASSIGNED_ARE: &str = "The type, model and effort the launch asked for, and those the host wrote on the agent's own lines. - was not asked for, or not observed.";
const NOT_READ: &str = "The audit run was read before its reader took in what the owners and fixers did: these figures are unknown.";
const NO_AGENT: &str = "None: no owner or fixer in the sessions covered.";

pub(super) fn write(run: &Run, page: &mut Page<'_>) {
    let agents = run.table(WORK_FILE).map(told);
    for (name, section) in [
        (BY_KIND, by_kind as fn(&Run, &[&Row], &mut Page<'_>)),
        (BY_OPERATION, by_operation),
        (AT_MOMENTS, at_moments),
        (READ_AGAIN, read_again),
        (ASSIGNED, assigned),
    ] {
        page.heading(3, name);
        match &agents {
            None => page.text(NOT_READ),
            Some(agents) if agents.is_empty() => page.text(NO_AGENT),
            Some(agents) if !agents.iter().any(|row| is_read(row)) => page.text(&format!(
                "Unknown: no owner's or fixer's transcript was found on the machine that read the epic ({} agents).",
                agents.len()
            )),
            Some(agents) => section(run, agents, page),
        }
    }
}

/// The rows that tell of an agent with an item.
fn told(rows: &[Row]) -> Vec<&Row> {
    rows.iter()
        .filter(|row| cell(row, "item") != UNKNOWN)
        .collect()
}

fn is_read(row: &Row) -> bool {
    cell(row, "transcript") == "yes"
}

fn role(row: &Row) -> &'static str {
    if cell(row, "role") == "fix" {
        "fixer"
    } else {
        "owner"
    }
}

/// The kind of an agent: a step's first owner is `<step> own`, a successor
/// `<step> own <n>`.
fn kind(row: &Row) -> &'static str {
    if role(row) == "fixer" {
        return "fixer";
    }
    let is_first = cell(row, "description").ends_with(" own");
    match (cell(row, "work"), is_first) {
        ("engineering", true) => "first owner, engineering",
        ("engineering", false) => "successor, engineering",
        ("procedural", true) => "first owner, procedural",
        ("procedural", false) => "successor, procedural",
        (_, true) => "first owner, work unknown",
        (_, false) => "successor, work unknown",
    }
}

/// `rows` by what `of` tells of each, in its order.
fn grouped<'a, K: Ord>(rows: &[&'a Row], of: impl Fn(&'a Row) -> K) -> BTreeMap<K, Vec<&'a Row>> {
    let mut groups: BTreeMap<K, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        groups.entry(of(row)).or_default().push(row);
    }
    groups
}

/// The sum of `column`; `-` when no row tells it.
fn total(rows: &[&Row], column: &str) -> Cell {
    Cell::text(known(sum_count(rows.iter().copied(), column), |sum| {
        sum.to_string()
    }))
}

/// The mean of the known cells of `column`; `-` with none.
fn average(rows: &[&Row], column: &str) -> Cell {
    let counts: Vec<u64> = rows.iter().filter_map(|row| count(row, column)).collect();
    Cell::text(known(mean(&counts), |mean| format!("{mean:.0}")))
}

/// How many agents `rows` are of.
fn agents_of(rows: &[&Row]) -> Cell {
    let agents = grouped(rows, |row| {
        ["session", "agent", "description"].map(|column| cell(row, column))
    });
    Cell::text(agents.len().to_string())
}

fn share(part: Option<u64>, whole: Option<u64>) -> Cell {
    Cell::text(known(part.zip(whole), |(part, whole)| {
        pct(float(part), float(whole))
    }))
}

fn by_kind(run: &Run, agents: &[&Row], page: &mut Page<'_>) {
    let same = |a: &Row, b: &Row| {
        ["session", "agent", "description"]
            .iter()
            .all(|column| cell(a, column) == cell(b, column))
    };
    let costs = run.rows(AGENTS_FILE);
    let operations = run.rows(OPERATIONS_FILE);
    let table: Vec<TableRow> = grouped(agents, kind)
        .into_iter()
        .map(|(kind, rows)| {
            let of = |others: &'_ [Row]| -> Vec<usize> {
                (0..others.len())
                    .filter(|at| rows.iter().any(|row| same(row, &others[*at])))
                    .collect()
            };
            let paid_for: Vec<&Row> = of(costs).into_iter().map(|at| &costs[at]).collect();
            let waits: Vec<&Row> = of(operations)
                .into_iter()
                .map(|at| &operations[at])
                .filter(|row| cell(row, "operation") == "wait")
                .collect();
            let read: Vec<&Row> = rows.iter().copied().filter(|row| is_read(row)).collect();
            // An agent that was read and never waited waited 0 times.
            let or_none = |figure: String, none: &str| {
                Cell::text(match (read.is_empty(), waits.is_empty()) {
                    (true, _) => UNKNOWN.to_owned(),
                    (false, true) => none.to_owned(),
                    (false, false) => figure,
                })
            };
            TableRow {
                cells: vec![
                    Cell::text(kind),
                    Cell::text(rows.len().to_string()),
                    Cell::text(read.len().to_string()),
                    Cell::text(paid(&paid_for)),
                    average(&read, "opening"),
                    requests(&read),
                    total(&read, "calls"),
                    total(&read, "commands"),
                    or_none(requests(&waits).value().to_owned(), "0"),
                    or_none(paid(&waits), "0.00"),
                ],
                evidence: evidence(run, &rows),
            }
        })
        .collect();
    page.text(KINDS_ARE);
    page.table(
        &columns(
            &["Kind"],
            &[
                "Agents",
                "Transcripts read",
                "Dollars",
                "Opening",
                "Requests",
                "Tool calls",
                "Commands",
                "Waits",
                "Dollars of waits",
            ],
        ),
        &table,
    );
}

fn by_operation(run: &Run, _: &[&Row], page: &mut Page<'_>) {
    let rows = told(run.rows(OPERATIONS_FILE));
    let all = grouped(&rows, role);
    let mut groups: Vec<_> = grouped(&rows, |row| (role(row), cell(row, "operation")))
        .into_iter()
        .map(|(name, rows)| (name, sum_count(rows.iter().copied(), "requests"), rows))
        .collect();
    most_first(
        &mut groups,
        |(_, requests, _)| *requests,
        |(name, ..)| *name,
    );
    let table: Vec<TableRow> = groups
        .iter()
        .map(|((role, operation), sent, rows)| TableRow {
            cells: vec![
                Cell::text(*role),
                Cell::text(*operation),
                agents_of(rows),
                requests(rows),
                share(*sent, sum_count(all[role].iter().copied(), "requests")),
                total(rows, "calls"),
                total(rows, "commands"),
                total(rows, "read"),
                total(rows, "written"),
                Cell::text(paid(rows)),
            ],
            evidence: evidence(run, rows),
        })
        .collect();
    page.text(OPERATIONS_ARE);
    page.table(
        &columns(
            &["Role", "Operation"],
            &[
                "Agents",
                "Requests",
                "Of the role's",
                "Tool calls",
                "Commands",
                "Cache read",
                "Cache written",
                "Dollars",
            ],
        ),
        &table,
    );
}

fn at_moments(run: &Run, _: &[&Row], page: &mut Page<'_>) {
    let rows = told(run.rows(MOMENTS_FILE));
    if rows.is_empty() {
        page.text("None: no transcript read holds a push or a repair decision.");
        return;
    }
    let table: Vec<TableRow> = grouped(&rows, |row| (role(row), cell(row, "moment")))
        .into_iter()
        .map(|((role, moment), rows)| {
            let highest = rows.iter().filter_map(|row| count(row, "context")).max();
            TableRow {
                cells: vec![
                    Cell::text(role),
                    Cell::text(moment),
                    agents_of(&rows),
                    Cell::text(rows.len().to_string()),
                    average(&rows, "context"),
                    Cell::text(known(highest, |tokens| tokens.to_string())),
                ],
                evidence: evidence(run, &rows),
            }
        })
        .collect();
    page.text(MOMENTS_ARE);
    page.table(
        &columns(
            &["Role", "What"],
            &["Agents", "Times", "Mean context", "Highest"],
        ),
        &table,
    );
}

fn read_again(run: &Run, _: &[&Row], page: &mut Page<'_>) {
    let rows = told(run.rows(READS_FILE));
    if rows.is_empty() {
        page.text("None: no transcript read holds a call that printed a file.");
        return;
    }
    let table: Vec<TableRow> = grouped(&rows, |row| (role(row), cell(row, "source")))
        .into_iter()
        .map(|((role, source), rows)| {
            let sum = |column| sum_count(rows.iter().copied(), column);
            TableRow {
                cells: vec![
                    Cell::text(role),
                    Cell::text(source),
                    agents_of(&rows),
                    total(&rows, "reads"),
                    total(&rows, "characters"),
                    total(&rows, "whole"),
                    total(&rows, "part"),
                    total(&rows, "again"),
                    share(sum("again"), sum("characters")),
                ],
                evidence: evidence(run, &rows),
            }
        })
        .collect();
    page.text(READS_ARE);
    page.table(
        &columns(
            &["Role", "Source"],
            &[
                "Agents",
                "Reads",
                "Characters",
                "Read again whole",
                "Read again in part",
                "Characters read again",
                "Of all",
            ],
        ),
        &table,
    );
}

fn assigned(run: &Run, agents: &[&Row], page: &mut Page<'_>) {
    const NAMES: [&str; 6] = [
        "asked_type",
        "type",
        "asked_model",
        "model",
        "asked_effort",
        "effort",
    ];
    let table: Vec<TableRow> = grouped(agents, |row| {
        (role(row), NAMES.map(|column| cell(row, column)))
    })
    .into_iter()
    .map(|((role, names), rows)| {
        let mut cells = vec![Cell::text(role)];
        cells.extend(names.map(Cell::text));
        cells.extend([
            Cell::text(rows.len().to_string()),
            average(&rows, "opening"),
        ]);
        TableRow {
            cells,
            evidence: evidence(run, &rows),
        }
    })
    .collect();
    page.text(ASSIGNED_ARE);
    page.table(
        &columns(
            &[
                "Role",
                "Type asked",
                "Type",
                "Model asked",
                "Model",
                "Effort asked",
                "Effort",
            ],
            &["Agents", "Opening"],
        ),
        &table,
    );
}
