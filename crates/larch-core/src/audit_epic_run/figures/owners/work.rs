//! What the owners and fixers did (#9827): by kind of agent, by operation, at
//! each push and repair decision, what they read again, and what was asked for
//! them against what was observed. Figures of the machine that ran the
//! sessions, from the tables `read` wrote of its transcripts.

use super::{
    super::{
        cost::{evidence, paid},
        helpers::{UNKNOWN, count, float, known, mean, pct, shown_amount, sum_amount, sum_count},
        page::{Cell, Page, TableRow},
        run::{Row, Run, cell},
    },
    Owners, agents_in, columns, is_from_start, most_first,
};
use crate::{
    audit_epic_run::read::{AGENTS_FILE, transcripts::work::UNREAD},
    implement_epic::cost::Amount,
};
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

const KINDS_ARE: &str = "Owners and fixers. A *procedural* owner's requests neither edited, committed nor pushed anything; an owner whose transcript wasn't read, or has a gap that may be such a request, is of neither kind. *First* and *successor* are told by the first requests of the step's owners in every session, not by the owner's name; *place unknown* is an owner whose own first request, or that of another owner of its step that may have come before it, isn't recorded. *Dollars* are the recorded costs of every agent of the row. *Opening*, the mean context of an agent's first request, and the counts are of the transcripts read alone. A count is - when one of those transcripts leaves out a request, and the mean is of the openings known.";
const OPERATIONS_ARE: &str = "Each request is counted once, by the first that applies to its calls: *wait*, *agent*, *push*, *check*, *edit* (a commit too), *forge*, *larch*, *read*, *other*, and *text* for one with no call. A command is one program a Bash call ran. *Dollars* price the requests at the prices shipped with the larch that read the epic, so they can differ from the recorded costs. *Unread* stands for the requests that a transcript with a gap may leave out, of any operation: that agent's counts are unknown, and each figure of its role's rows is at least (≥) what is known, a share -.";
const MOMENTS_ARE: &str = "The context of the request that pushed, settled a triage, read a red pipeline's findings or started a fixer, in tokens. The mean is of the contexts known. *Unread* is an agent whose transcript may leave such a request out: the other figures of its role's rows are at least (≥) what is known.";
const READS_ARE: &str = "What the calls that print files or `--help` brought in. A line counts as read again within a run of 5 lines the agent had printed before, since its last compaction: a changed line breaks the run, so the text is unchanged. It doesn't tell whether the read was needed. *Mixed* is one call that printed several of the sources. *Unread* is an agent whose transcript has a malformed line, which may be of a read: its counts are unknown, and each figure of its role's rows is at least (≥) what is known, a share -.";
const ASSIGNED_ARE: &str = "The type, model and effort the launch asked for, and those the host wrote on the agent's own lines. - was not asked for, or not observed.";
const NOT_READ: &str = "The audit run was read before its reader took in what the owners and fixers did: these figures are unknown.";
const NO_AGENT: &str = "None: no owner or fixer in the sessions covered.";

pub(super) fn write(owners: &Owners<'_>, page: &mut Page<'_>) {
    let agents = owners.run.table(WORK_FILE).map(told);
    for (name, section) in [
        (BY_KIND, by_kind as fn(&Owners<'_>, &[&Row], &mut Page<'_>)),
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
            Some(agents) => section(owners, agents, page),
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

/// Whether two rows are of one agent.
fn same(a: &Row, b: &Row) -> bool {
    ["session", "agent", "description"]
        .iter()
        .all(|column| cell(a, column) == cell(b, column))
}

/// Whether an owner was its step's first, by the first requests of the step's
/// owners in every session: each session may count them from the start again.
fn place(owners: &Owners<'_>, row: &Row) -> &'static str {
    let own = owners.all.iter().find(|owner| same(owner.row, row));
    let own = own.and_then(|own| owners.start_of(own));
    if own.is_some_and(|own| owners.predecessor(own).is_some()) {
        return "successor";
    }
    let is_told = own.is_some_and(|own| {
        own.first.is_some()
            && owners
                .all
                .iter()
                .filter(|other| other.step == own.step)
                .all(|other| other.first.is_some() && owners.start_of(other).is_some())
    });
    if is_told {
        "first owner"
    } else {
        "owner, place unknown"
    }
}

/// The kind of an agent.
fn kind(owners: &Owners<'_>, row: &Row) -> String {
    if role(row) == "fixer" {
        return "fixer".to_owned();
    }
    let work = match cell(row, "work") {
        known @ ("engineering" | "procedural") => known,
        _ => "work unknown",
    };
    format!("{}, {work}", place(owners, row))
}

/// `rows` by what `of` tells of each, in its order.
fn grouped<'a, K: Ord>(rows: &[&'a Row], of: impl Fn(&'a Row) -> K) -> BTreeMap<K, Vec<&'a Row>> {
    let mut groups: BTreeMap<K, Vec<&Row>> = BTreeMap::new();
    for row in rows {
        groups.entry(of(row)).or_default().push(row);
    }
    groups
}

/// The sum of `column`; `None` with no row, or when one doesn't tell its own.
fn sum(rows: &[&Row], column: &str) -> Option<u64> {
    (!rows.is_empty())
        .then(|| rows.iter().map(|row| count(row, column)).sum())
        .flatten()
}

/// [`sum`], `-` when it isn't known.
fn total(rows: &[&Row], column: &str) -> Cell {
    Cell::text(known(sum(rows, column), |sum| sum.to_string()))
}

/// The mean of the known cells of `column`; `-` with none.
fn average(rows: &[&Row], column: &str) -> Cell {
    let counts: Vec<u64> = rows.iter().filter_map(|row| count(row, column)).collect();
    Cell::text(known(mean(&counts), |mean| format!("{mean:.0}")))
}

/// The mean context of the agents' first requests: a woken agent's later part
/// opens with none of them.
fn opening(rows: &[&Row]) -> Cell {
    let starts: Vec<&Row> = (rows.iter().copied())
        .filter(|row| is_from_start(row))
        .collect();
    average(&starts, "opening")
}

/// `floor`, as `≥ <floor>` unless it `is_whole`; `-` when nothing is known.
fn at_least(floor: Option<u64>, is_whole: bool) -> Cell {
    Cell::text(match floor {
        Some(floor) if is_whole => floor.to_string(),
        Some(floor) if floor > 0 => format!("≥ {floor}"),
        _ => UNKNOWN.to_owned(),
    })
}

/// The rows of one group of a role's, and the role's `unread` rows: what those
/// stand for may belong in the group too, so its figures are lower bounds.
struct Group<'a> {
    rows: Vec<&'a Row>,
    unread: Vec<&'a Row>,
}

impl<'a> Group<'a> {
    /// `rows` by role and `column`.
    fn all(rows: &[&'a Row], column: &str) -> Vec<((&'static str, &'a str), Self)> {
        grouped(rows, |row| (role(row), cell(row, column)))
            .into_iter()
            .map(|(name, of)| {
                let unread = rows
                    .iter()
                    .copied()
                    .filter(|row| role(row) == name.0 && cell(row, column) == UNREAD)
                    .collect();
                (name, Self { rows: of, unread })
            })
            .collect()
    }

    /// Whether each row tells its `column`, and nothing may be left out.
    fn is_whole(&self, column: &str) -> bool {
        self.unread.is_empty() && self.rows.iter().all(|row| count(row, column).is_some())
    }

    /// The known part of the sum of `column`.
    fn floor(&self, column: &str) -> Option<u64> {
        sum_count(self.rows.iter().copied(), column)
    }

    fn total(&self, column: &str) -> Cell {
        at_least(self.floor(column), self.is_whole(column))
    }

    /// The sum of `column`, when all of it is known.
    fn exact(&self, column: &str) -> Option<u64> {
        self.floor(column).filter(|_| self.is_whole(column))
    }

    fn highest(&self, column: &str) -> Cell {
        let highest = self.rows.iter().filter_map(|row| count(row, column)).max();
        at_least(highest, self.is_whole(column))
    }

    /// How many agents the rows are of.
    fn agents(&self) -> Cell {
        let agents = agents_in(self.rows.iter().copied());
        let is_whole = self
            .unread
            .iter()
            .all(|unread| self.rows.iter().any(|row| same(row, unread)));
        at_least(u64::try_from(agents).ok(), is_whole)
    }

    fn paid(&self) -> Cell {
        let sum = sum_amount(self.rows.iter().copied(), "cost");
        Cell::text(shown_amount(if self.unread.is_empty() {
            sum
        } else {
            sum.map(Amount::lacking)
        }))
    }

    /// The evidence of the rows and of what may be left out of them.
    fn evidence(&self, run: &Run) -> Vec<String> {
        evidence(run, &[self.rows.as_slice(), &self.unread].concat())
    }
}

fn share(part: Option<u64>, whole: Option<u64>) -> Cell {
    Cell::text(known(part.zip(whole), |(part, whole)| {
        pct(float(part), float(whole))
    }))
}

fn by_kind(owners: &Owners<'_>, agents: &[&Row], page: &mut Page<'_>) {
    let run = owners.run;
    let costs = run.rows(AGENTS_FILE);
    let operations = run.rows(OPERATIONS_FILE);
    let table: Vec<TableRow> = grouped(agents, |row| kind(owners, row))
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
            let sent = total(&read, "requests");
            let unread = rows.iter().copied().filter(|row| !is_read(row));
            // An agent that was read and never waited waited 0 times, unless
            // its transcript leaves out a request.
            let or_none = |figure: String, none: &str| {
                Cell::text(match (sent.value() == UNKNOWN, waits.is_empty()) {
                    (true, _) => UNKNOWN.to_owned(),
                    (false, true) => none.to_owned(),
                    (false, false) => figure,
                })
            };
            TableRow {
                cells: vec![
                    Cell::text(kind),
                    Cell::text(agents_in(rows.iter().copied()).to_string()),
                    Cell::text((agents_in(rows.iter().copied()) - agents_in(unread)).to_string()),
                    Cell::text(paid(&paid_for)),
                    opening(&read),
                    sent.clone(),
                    total(&read, "calls"),
                    total(&read, "commands"),
                    or_none(total(&waits, "requests").value().to_owned(), "0"),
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

fn by_operation(Owners { run, .. }: &Owners<'_>, _: &[&Row], page: &mut Page<'_>) {
    let rows = told(run.rows(OPERATIONS_FILE));
    let all = grouped(&rows, role);
    let mut groups = Group::all(&rows, "operation");
    most_first(
        &mut groups,
        |(_, group)| group.floor("requests"),
        |(name, _)| *name,
    );
    let table: Vec<TableRow> = groups
        .iter()
        .map(|((role, operation), group)| TableRow {
            cells: vec![
                Cell::text(*role),
                Cell::text(*operation),
                group.agents(),
                group.total("requests"),
                share(group.exact("requests"), sum(&all[role], "requests")),
                group.total("calls"),
                group.total("commands"),
                group.total("read"),
                group.total("written"),
                group.paid(),
            ],
            evidence: group.evidence(run),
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

fn at_moments(Owners { run, .. }: &Owners<'_>, _: &[&Row], page: &mut Page<'_>) {
    let rows = told(run.rows(MOMENTS_FILE));
    if rows.is_empty() {
        page.text("None: no transcript read holds a push or a repair decision.");
        return;
    }
    let table: Vec<TableRow> = Group::all(&rows, "moment")
        .into_iter()
        .map(|((role, moment), group)| {
            let times = u64::try_from(group.rows.len()).ok();
            TableRow {
                cells: vec![
                    Cell::text(role),
                    Cell::text(moment),
                    group.agents(),
                    at_least(times.filter(|_| moment != UNREAD), group.unread.is_empty()),
                    average(&group.rows, "context"),
                    group.highest("context"),
                ],
                evidence: group.evidence(run),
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

fn read_again(Owners { run, .. }: &Owners<'_>, _: &[&Row], page: &mut Page<'_>) {
    let rows = told(run.rows(READS_FILE));
    if rows.is_empty() {
        page.text("None: no transcript read holds a call that printed a file.");
        return;
    }
    let table: Vec<TableRow> = Group::all(&rows, "source")
        .into_iter()
        .map(|((role, source), group)| TableRow {
            cells: vec![
                Cell::text(role),
                Cell::text(source),
                group.agents(),
                group.total("reads"),
                group.total("characters"),
                group.total("whole"),
                group.total("part"),
                group.total("again"),
                share(group.exact("again"), group.exact("characters")),
            ],
            evidence: group.evidence(run),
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

fn assigned(Owners { run, .. }: &Owners<'_>, agents: &[&Row], page: &mut Page<'_>) {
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
            Cell::text(agents_in(rows.iter().copied()).to_string()),
            opening(&rows),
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
