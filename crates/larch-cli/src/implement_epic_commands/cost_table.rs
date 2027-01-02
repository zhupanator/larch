//! `table` (#9156): the per-step cost table of one session, or with `--all`
//! of every session of the epic. It reads the run, the epic's comments and
//! each PR's size, and writes nothing.

use super::{
    Outcome, Run, TableArgs, Verb,
    binding::with_forge,
    checkpoint::{migrated, step_logs},
    lifting::loop_dir,
    loop_driver::at_checkpoint,
    open_costs,
    round_inputs::trusted,
    watching::{pricing, session_costs},
};
use larch_core::implement_epic::{
    authority::session_comments,
    closing::phase_of,
    cost::{Pricing, render_agents},
    cost_table::{self, Charged, Inputs, Spent, StepInput, none_line, render},
    forge::RunForge,
    handback::recording::known_count,
    parse_utc,
    phases::Phase,
    protocol,
    records::{CostRow, Costs, gather, parse_costs},
    reviewed::reviewer_file,
    sorting::measure::rounds_of,
    table::{StateTable, StepKind, parse_list},
    timeline::{Entry, Form as _, Risk, parse_timeline},
    utc_seconds,
};
use std::collections::BTreeMap;
use std::path::Path;

pub fn table_verb(args: &TableArgs) -> Verb {
    let run = Run::open(&args.run)?;
    Ok(Outcome::ok(table_lines(&run, args.all)?))
}

/// `loop-end`'s lines at done: `table --all` for the hand-back's run, or
/// `Each step's cost: none, <why>` when it can't be made.
#[must_use]
pub fn done_lines(run: &str) -> Vec<String> {
    if run.trim().is_empty() {
        return vec![none_line("the hand-back names no run directory")];
    }
    Run::open(Path::new(run))
        .and_then(|run| table_lines(&run, true))
        .unwrap_or_else(|why| vec![none_line(&why)])
}

/// `loop-end`'s lines at a limited run's end (#9161): the table over the
/// sessions from `first`, the key of the loop's first session of this limit,
/// showing the steps those sessions charged and the run counted; or why
/// there is none.
#[must_use]
pub fn limit_lines(run: &str, first: &str) -> Vec<String> {
    if run.trim().is_empty() {
        return vec![none_line("the hand-back names no run directory")];
    }
    Run::open(Path::new(run))
        .and_then(|run| {
            let counted = super::allowance::counted_in(&run.dir)?;
            scoped_lines(
                &run,
                &Scope::Since {
                    first: first.to_owned(),
                    counted,
                },
            )
        })
        .unwrap_or_else(|why| vec![none_line(&why)])
}

/// What a session lacks that never published its last costs.
const LAST: &str = "what it spent after its last published costs";

/// Which sessions a table is over.
pub(super) enum Scope {
    /// The run's own session.
    Own,
    /// Every session of the epic.
    All,
    /// The sessions from the key `first` on, showing the steps they charged
    /// and the steps `counted`.
    Since { first: String, counted: Vec<String> },
}

/// What [`priced_now`] gives.
type PricedNow = (Vec<CostRow>, Option<String>, Vec<String>);

/// The run's own session priced now from its transcripts, as a checkpoint
/// prices it: its rows, the prices' date and what may be missing. `None` when
/// it can't be.
fn priced_now(run: &Run) -> Option<PricedNow> {
    let settings = Run::settings().ok()?;
    let pricing = pricing(run, &settings).ok()?;
    let found = session_costs(run, None, &pricing).ok()?;
    let (session, key) = run.session();
    let now = jiff::Timestamp::now().as_millisecond();
    let loop_row = at_checkpoint(run, &pricing, now).ok()?;
    let text = render_agents(&key, session, &found.rows, loop_row.row());
    let (costs, _) = parse_costs(&text).ok()?;
    let date = match &pricing {
        Pricing::Table(table) => Some(table.read_date().to_owned()),
        Pricing::Compiled => None,
    };
    Some((costs.rows, date, found.gaps))
}

/// One session's comments, read.
struct Recorded {
    costs: Option<Costs>,
    timeline: Vec<Entry>,
}

/// The trusted session comments of the epic, by session key.
///
/// # Errors
/// Names a costs comment that can't be read.
async fn recorded(forge: &dyn RunForge, epic: &str) -> RunResult<BTreeMap<String, Recorded>> {
    let comments = session_comments(forge, epic).await?;
    let gathered = gather(&comments);
    if let Some(fault) = gathered
        .faults
        .iter()
        .find(|fault| fault.block == "costs" && fault.unreadable)
    {
        return Err(format!(
            "the costs comment of session {} can't be read: {}",
            fault.session, fault.why
        ));
    }
    let mut sessions = BTreeMap::new();
    for (key, blocks) in &gathered.sessions {
        let costs = match blocks.get("costs") {
            Some(joined) => {
                let (mut costs, bad) = parse_costs(&joined.text).map_err(|why| {
                    format!("the costs comment of session {key} can't be read: {why}")
                })?;
                if !bad.is_empty() {
                    let what = format!("{} lines rejected", bad.len());
                    costs.missing.push(("-".to_owned(), what));
                }
                Some(costs)
            }
            None => None,
        };
        let timeline = blocks
            .get("timeline")
            .map_or_default(|joined| parse_timeline(&joined.text).0);
        sessions.insert(key.clone(), Recorded { costs, timeline });
    }
    Ok(sessions)
}

type RunResult<T> = Result<T, String>;

/// When a costs comment ends before the last line of its session's
/// timeline, and no late record came since: the time it ends at, the
/// latest of its checkpoint lines and its rows' last requests.
fn floor(costs: &Costs, timeline: &[Entry]) -> Option<String> {
    if costs.recorded_late.is_some() {
        return None;
    }
    let ends = costs
        .checkpoints
        .iter()
        .filter_map(|line| line.get("time").and_then(|time| parse_utc(time)))
        .chain(costs.rows.iter().filter_map(|row| parse_utc(&row.last)))
        .max()?;
    let last = timeline.iter().map(|entry| entry.time).max()?;
    (last > ends).then(|| utc_seconds(ends))
}

/// The level of a step's last `risk` line over every timeline, the newest
/// by time (the later one read on a tie).
fn risk_levels<'a>(timelines: impl Iterator<Item = &'a Entry>) -> BTreeMap<String, (i64, String)> {
    let mut levels: BTreeMap<String, (i64, String)> = BTreeMap::new();
    for entry in timelines.filter(|entry| entry.phase == "risk") {
        let Some(risk) = Risk::parse(&entry.text) else {
            continue;
        };
        if levels
            .get(&entry.label)
            .is_none_or(|(time, _)| *time <= entry.time)
        {
            levels.insert(
                entry.label.clone(),
                (entry.time, risk.level.as_str().to_owned()),
            );
        }
    }
    levels
}

/// The table's lines for `run`: the run's own session, or with `all` every
/// session of the epic.
///
/// # Errors
/// Refuses a run with no state, and a costs comment it can't read; fails on
/// a forge read.
pub fn table_lines(run: &Run, all: bool) -> Result<Vec<String>, String> {
    scoped_lines(run, if all { &Scope::All } else { &Scope::Own })
}

/// Read what each step's round files here tell of its new findings (#9990).
fn measure(run: &Run, state: &StateTable, inputs: &mut Inputs) {
    for step in &state.steps {
        let files = trusted(&run.dir.join("steps").join(&step.name)).unwrap_or_default();
        let measured = rounds_of(&files, migrated(run, &step.name));
        let read = !measured.is_empty() || files.keys().any(|name| reviewer_file(name).is_some());
        if step.rounds > 0 && !read {
            inputs.unmeasured.push(step.name.clone());
        }
        inputs.measured.push((step.name.clone(), measured));
    }
}

/// The table's lines for `run` over the sessions of `scope`.
fn scoped_lines(run: &Run, scope: &Scope) -> Result<Vec<String>, String> {
    with_forge(&run.epic(), async |forge, _| {
        Ok(render(&inputs(forge, run, scope).await?))
    })
}

/// What the epic of `run`, with the steps of `table`, came to by phase, over all
/// its sessions.
///
/// # Errors
/// As [`table_lines`].
pub(super) async fn spent(
    forge: &dyn RunForge,
    run: &Run,
    table: &StateTable,
) -> Result<Spent, String> {
    let inputs = inputs(forge, run, &Scope::All).await?;
    Ok(cost_table::spent(&inputs, |step| {
        table.get(step).map_or(Phase::Children, phase_of)
    }))
}

/// What may be missing from `costs`, a session's last comment, that belongs to no one row.
/// With `is_own` it is the run's own session, which couldn't be priced now.
fn lacking(costs: &Costs, is_own: bool) -> Vec<String> {
    let of_all = costs.missing.iter().filter(|(item, _)| item == "-");
    let named = of_all.map(|(_, what)| what.clone());
    named.chain(is_own.then(|| LAST.to_owned())).collect()
}

/// Say of each session before that of `run` what it lacks whose last costs are not on
/// record (#10696), also of one that published none.
fn add_open(run: &Run, inputs: &mut Inputs, keys: &mut Vec<String>) -> Result<(), String> {
    let Some(dir) = loop_dir(run) else {
        return Ok(());
    };
    for one in open_costs::before(run, &dir)? {
        let known = (inputs.sessions.iter_mut()).find(|it| it.key == one.key);
        if let Some(known) = known {
            if known.missing.is_empty() {
                known.missing.push(LAST.to_owned());
            }
        } else if (inputs.since.as_ref()).is_none_or(|first| one.key >= *first) {
            inputs.sessions.push(Charged {
                key: one.key.clone(),
                missing: vec![LAST.to_owned()],
                ..Charged::default()
            });
            keys.push(one.key);
        }
    }
    keys.sort();
    (inputs.sessions).sort_by(|one, other| one.key.cmp(&other.key));
    Ok(())
}

/// What the table of `run` over the sessions of `scope` is made from.
pub(super) async fn inputs(
    forge: &dyn RunForge,
    run: &Run,
    scope: &Scope,
) -> Result<Inputs, String> {
    let all = matches!(scope, Scope::All);
    let wide = !matches!(scope, Scope::Own);
    if run.read("state.tsv").trim().is_empty() {
        return Err(format!("{} has no state", run.dir.display()));
    }
    let state = run.table()?;
    let (_, own) = run.session();
    let now = priced_now(run);
    let started = parse_list(&run.read("started"));
    let own_logs = parse_timeline(&step_logs(run)).0;
    let epic = run.epic();
    let recorded = recorded(forge, &epic).await?;
    let mut inputs = Inputs {
        all,
        own: own.clone(),
        started: started.clone(),
        by_duty: protocol::names_reviewers(run.protocol()?),
        ..Inputs::default()
    };
    if let Scope::Since { first, counted } = scope {
        inputs.since = Some(first.clone());
        inputs.counted.clone_from(counted);
    }
    let mut dates = Vec::new();
    let mut keys: Vec<String> = match scope {
        Scope::Own => Vec::new(),
        Scope::All => recorded.keys().cloned().collect(),
        Scope::Since { first, .. } => recorded
            .keys()
            .filter(|key| key.as_str() >= first.as_str())
            .cloned()
            .collect(),
    };
    if !keys.contains(&own) {
        keys.push(own.clone());
        keys.sort();
    }
    for key in &keys {
        let comment = recorded.get(key).and_then(|session| session.costs.as_ref());
        if *key == own {
            if let Some((rows, date, missing)) = &now {
                dates.extend(date.clone());
                inputs.sessions.push(Charged {
                    key: key.clone(),
                    rows: rows.clone(),
                    floor: None,
                    whole_loop: false,
                    missing: missing.clone(),
                });
                continue;
            }
            if comment.is_none() {
                inputs.own_unpriced = true;
                continue;
            }
        }
        let Some(costs) = comment else {
            inputs.sessions.push(Charged {
                key: key.clone(),
                missing: vec!["a costs comment".to_owned()],
                ..Charged::default()
            });
            continue;
        };
        dates.extend(costs.prices_read.clone());
        let timeline = recorded
            .get(key)
            .map_or(&[][..], |session| &session.timeline);
        inputs.sessions.push(Charged {
            key: key.clone(),
            rows: costs.rows.clone(),
            floor: wide.then(|| floor(costs, timeline)).flatten(),
            whole_loop: costs.driver_interval.is_none(),
            missing: lacking(costs, inputs.by_duty && *key == own),
        });
    }
    if wide {
        add_open(run, &mut inputs, &mut keys)?;
    }
    inputs.prices_read = dates.into_iter().max();
    if wide {
        inputs.keys = keys;
    }
    let levels = risk_levels(
        recorded
            .values()
            .flat_map(|session| &session.timeline)
            .chain(&own_logs),
    );
    // Only a short hand-back calls a count unknown: any other note is words.
    let unknown = protocol::names_requests(run.protocol()?);
    inputs.steps = steps(forge, &state, &levels, unknown).await;
    measure(run, &state, &mut inputs);
    Ok(inputs)
}

/// Each step of the state as the table shows it, with its PRs' sizes from
/// the forge.
async fn steps(
    forge: &dyn RunForge,
    state: &StateTable,
    levels: &BTreeMap<String, (i64, String)>,
    unknown: bool,
) -> Vec<StepInput> {
    let known = |step, name, count| {
        if unknown {
            known_count(step, name, count)
        } else {
            Some(count)
        }
    };
    let mut steps = Vec::new();
    for step in &state.steps {
        let kind = match step.kind {
            StepKind::Issue => levels
                .get(&step.name)
                .map_or_else(|| "-".to_owned(), |(_, level)| level.clone()),
            other => other.as_str().to_owned(),
        };
        let mut lines = (!step.mr.is_empty()).then_some(0u64);
        for pr in &step.mr {
            let size = forge.change_size(pr).await.ok().flatten();
            lines = lines
                .zip(size)
                .map(|(sum, size)| sum + size.additions + size.deletions);
        }
        steps.push(StepInput {
            name: step.name.clone(),
            state: step.state,
            issue: step.issue.clone(),
            prs: step.mr.clone(),
            kind,
            lines,
            counts: [
                known(step, "rounds", step.rounds),
                known(step, "blocking", step.blocking),
                known(step, "other", step.other),
                known(step, "capped", step.capped),
                step.decided_alone,
            ],
        });
    }
    steps
}
