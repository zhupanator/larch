//! Starting a session's run, checkpoints, child sync, the waiting check, and
//! finishing the epic (section 3, Checkpoints, Child issue sync and The waiting list; section 1, The session agent).

use super::{
    CheckpointArgs, FileArgs, Outcome, ReopenArgs, Run, RunArgs, StartRunArgs, Verb, allowance,
    binding::{Pace, epic_host, normalize_epic, with_forge},
    bindings::record_agents,
    carrying, closing, instructions,
    issuing::UNCOUNTED,
    late_costs::{Recorded, carry_ended, record_ended},
    ledger::{RUN_TSV, render_pairs, run_slug},
    lifting::loop_dir,
    locks::{EpicLocks, held, lock_dir, unlock, write_line},
    loop_driver::{LoopRow, at_checkpoint},
    looping::loop_skill,
    open_costs,
    operator_answers::{consume, hold_run_ledger, published, publishing, settling},
    owed_checks, progress,
    readers::{self, Readers, projects_of},
    revision,
    room::Unfiled,
    session_command::ending::ENDING,
    steps::{epic_and_children, park, parked, post_comment_once, question_reads},
    version::Identity,
    watching::{
        EXIT_TRIPWIRE, EXIT_UNPRICED, SessionCosts, driver_transcript, pricing, run_transcript,
        session_costs,
    },
};
use crate::launcher_support::append_in_place;
use larch_core::implement_epic::{
    authority::{check_writers, session_comments},
    bindings::transcript_id,
    blocks::{
        self, DurableState,
        parts::{self, FoldPlan, Listing},
    },
    capped,
    cost::{
        Amount, CARRIED_FILE, CARRIED_PARTIAL_FILE, CarriedRow, CheckpointLine, Pricing,
        SHARED_AGENT, Skills, StepFigures, agent_id, check_note, context_line, driver::DRIVER_TSV,
        may_count, measure, prices_read_line, render_agents, render_carried, render_checkpoints,
        render_drains, render_session, session_spent, show4, thin, transcript_line,
    },
    draft,
    forge::{ChangeState, Closer, Comment, EpicView, FailureKind, ForgeKind, RunForge},
    is_token, ledger,
    limit::{RunLimit, StateLimit, state_line},
    ops::shared_status,
    owed_check, protocol,
    records::gather,
    repair_children::plan_titles,
    reports::{
        HANDBACK_COLUMNS, HANDBACK_LEDGER, REPORT_COLUMNS, REPORT_LEDGER, SkillSteps, parse_ledger,
    },
    settings::{Settings, limits},
    sync::{self, Child, NotChild},
    table::{StateTable, Step, StepKind, WaitingKind, project_of},
    timeline::{Entry, Holder, parse_timeline},
    unreviewed, utc_now, waiting, withheld_paths,
    withheld_words::{self, Hidden},
};
use larch_core::is_public_comment_of;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

fn compact(now: &str) -> String {
    now.replace(['-', ':'], "")
}

pub fn start_run(args: &StartRunArgs) -> Verb {
    let epic = normalize_epic(&args.epic)?;
    let limit = run_limit(args)?;
    if let Some(dir) = &args.loop_dir {
        allowance::check_issued(dir, args.session, limit.as_ref())?;
    }
    let view = with_forge(&epic, async |forge, _| {
        forge
            .read_epic(&epic)
            .await
            .map_err(|error| error.to_string())
    });
    // An epic of another protocol is refused before anything is changed.
    if let Ok(view) = &view {
        agree(args, &view.body)?;
    }
    // Put back what a killed or failed lift left (#9200), before the session
    // does anything, and though the epic can't be read.
    let restored = super::approvals::restore_lines();
    let started = view
        .and_then(|view| start_run_with(args, &epic, limit.as_ref(), &view))
        .and_then(|outcome| {
            let mut lines = outcome.lines.iter();
            if let Some(dir) = lines.find_map(|line| line.strip_prefix("run ")) {
                keep_restoration(&Run::open(std::path::Path::new(dir))?, &restored)?;
            }
            Ok(outcome)
        });
    with_restored(started, restored)
}

/// Refuse a run whose protocol is not the epic's and its loop's.
fn agree(args: &StartRunArgs, body: &str) -> Result<(), String> {
    let runs = super::bindings::runs();
    runs.check("the run asked for", args.protocol)?;
    let recorded = blocks::check_protocol(body, &runs)?;
    let pinned = args.loop_dir.as_deref().map(super::check_pin).transpose()?;
    runs.agreed(&[
        ("the epic's state block", recorded),
        ("its loop", pinned),
        ("the run asked for", Some(args.protocol)),
    ])
    .map(drop)
}

/// Keep in the run what the last restore could not put back, each line as
/// printed, for `loop-end` to report; empty when nothing is outstanding.
fn keep_restoration(run: &Run, restored: &[String]) -> Result<(), String> {
    let left: String = restored
        .iter()
        .filter(|line| {
            line.starts_with("approvals\tleft ") || line.starts_with("approvals\tfailed ")
        })
        .flat_map(|line| [line.as_str(), "\n"])
        .collect();
    run.write(super::ledger::APPROVALS_LEFT, &left)
}

/// A verb's outcome with the start's or checkpoint's restore lines after
/// its own. The restore has already acted, so a verb that fails carries
/// them in its error: a `restored` file is restored once, and its lines
/// would be lost.
fn with_restored(verb: Verb, restored: Vec<String>) -> Verb {
    match verb {
        Ok(mut outcome) => {
            outcome.lines.extend(restored);
            Ok(outcome)
        }
        Err(why) if restored.is_empty() => Err(why),
        Err(why) => Err(format!("{why}\n{}", restored.join("\n"))),
    }
}

fn start_run_with(
    args: &StartRunArgs,
    epic: &str,
    limit: Option<&RunLimit>,
    view: &EpicView,
) -> Verb {
    let epic = epic.to_owned();
    with_forge(&epic, async |forge, _| {
        if !view.open {
            return Err(format!("{epic} is closed"));
        }
        let body = parts::unfold(forge, &epic, &view.body).await?;
        // What this session reads; what it may write over is judged as it is.
        let read = readers::whole(
            Some(&args.scratch.join("implement-epic")),
            args.loop_dir.as_deref(),
            &body,
        );
        let mut loaded = blocks::read_state(&read, &super::bindings::runs())?;
        progress::admit(loaded.as_ref())?;
        let transcript = driver_transcript(args.transcript.as_deref())?;
        let slug = run_slug(&epic);
        // The run's paths are real, so larch's symlinked-ancestor guards
        // pass every path the run prints or fills into a brief.
        let parent = args.scratch.join("implement-epic");
        std::fs::create_dir_all(&parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
        let parent = super::real_dir(&parent)?;
        let (key, dir) = if let Some(id) = &args.session_id {
            if !ledger::is_session_id(id) {
                return Err(format!(
                    "--session-id `{id}` needs protocol 2 and the form YYYYMMDDTHHMMSSZ-<4 hex>"
                ));
            }
            let made = args.loop_dir.as_deref().map_or_else(
                || Ok(Vec::new()),
                |dir| allowance::issued_runs(dir, args.session),
            )?;
            let name = format!("{slug}-{id}");
            (id.clone(), claim_run_dir(&parent, &name, &made)?)
        } else {
            let key = compact(&utc_now());
            let dir = parent.join(format!("{slug}-{key}"));
            std::fs::create_dir_all(&dir).map_err(|error| format!("{}: {error}", dir.display()))?;
            (key, dir)
        };
        std::fs::create_dir_all(dir.join("steps"))
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let run = Run { dir: dir.clone() };
        run.write("epic", &format!("{epic}\n"))?;
        run.write("session", &format!("{} {key}\n", args.session))?;
        write_protocol(&run, args.protocol, &transcript, &body)?;
        revision::bind(&run, &body)?;
        progress::begin(&run, &key, loaded.as_ref())?;
        let earlier = args.loop_dir.as_deref().map(|dir| (dir, args.session));
        if let Some(landed) = loaded.as_mut().and_then(|state| state.landed.as_mut()) {
            super::landed::name_branches(forge, landed).await;
        }
        super::landed::begin(&run, loaded.as_ref(), earlier)?;
        if args.loop_dir.is_some() {
            run.write("epic.md", &body)?;
        }
        let mut lines = vec![
            format!("run {}", dir.display()),
            format!("epic {epic} {}", forge.kind().as_str()),
        ];
        let unread = readable_continuation(&read).is_none()
            && blocks::read_block(&read, "continuation").is_some();
        let missing = readers::missing_line(loaded.as_ref(), unread);
        match loaded {
            Some(state) => {
                save_state(&run, &state)?;
                lines.push(blocks::steps_line(&state.table));
                lines.push("state loaded".to_owned());
            }
            None => lines.push("state none".to_owned()),
        }
        lines.extend(missing);
        relist(&run, args, &read)?;
        let limit_at = lines.len();
        if let Some(limit) = limit {
            allowance::open(&run, limit)?;
        }
        lines.extend(carry_costs(forge, &epic, &run, &key, args.loop_dir.as_deref()).await);
        let continuation = readable_continuation(&read);
        lines.push(keep_continuation(&run, continuation.as_deref())?);
        if let Some(text) = continuation {
            let whose = "the epic's continuation";
            lines.extend(progress::note_contradiction(&run, &text, whose)?);
        }
        // Written once the run is whole but for a limited run's count: a
        // directory with no `run.tsv` is no run.
        if let Some(loop_dir) = &args.loop_dir {
            write_run_tsv(&run, args, &epic, &key, loop_dir, limit)?;
            open_costs::begin(&run)?;
        }
        lines.extend(owed_checks::adopt(&run)?);
        // Counted only now that no older run of the session may start a step.
        if let Some(limit) = limit {
            lines.insert(limit_at, allowance::keep(&run, limit, args, &body)?);
        }
        lines.extend(last_lines(&run, args)?);
        Ok(Outcome::ok(lines))
    })
}

/// What ends `start-run`'s output: the debugger's lines in a loop, and the
/// session's handle.
fn last_lines(run: &Run, args: &StartRunArgs) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    if args.loop_dir.is_some() {
        lines.extend(super::debugging::start_lines(run)?);
    }
    let session = super::handles::Holder::Session(args.session);
    // The run is made by now, so what stops a handle fails no start: the
    // session goes on with the explicit arguments.
    lines.push(match super::handles::make(run, None, session) {
        Ok(handle) => format!("handle {handle}"),
        Err(why) => format!("no-handle {}", one_line_of(&why)),
    });
    Ok(lines)
}

/// List again in `run` each answered question of an earlier
/// session of the loop that ended before it published it, so that a settle
/// finds it.
fn relist(run: &Run, args: &StartRunArgs, body: &str) -> Result<(), String> {
    let Some(dir) = args.loop_dir.as_deref().filter(|dir| dir.is_dir()) else {
        return Ok(());
    };
    let (table, mut rows) = (run.table()?, run.waiting()?);
    let unfinished = |step: &str| table.unfinished(step);
    let more = super::issuing::unpublished(dir, Some(&run.dir), (&rows, body), &unfinished)?;
    if more.is_empty() {
        return Ok(());
    }
    rows.extend(more);
    run.save_waiting(&rows)
}

/// The continuation in `body`; none when all that is there is a mark for words
/// that this machine lacks.
fn readable_continuation(body: &str) -> Option<String> {
    blocks::read_block(body, "continuation").filter(|text| !withheld_words::is_mark(text.trim()))
}

/// Keep the description's continuation in the run, and the line that says so.
fn keep_continuation(run: &Run, text: Option<&str>) -> Result<String, String> {
    let Some(text) = text else {
        return Ok("continuation none".to_owned());
    };
    run.write(carrying::EPIC_CONTINUATION, text)?;
    let path = run.dir.join(carrying::EPIC_CONTINUATION);
    Ok(format!("continuation {}", path.display()))
}

/// Record the broken sessions of the run's loop `loop_dir` whose work has
/// ended, then carry the costs ([`carry_rows`]). Those of one still at work are
/// a fault, and incomplete (#9791).
pub(super) async fn carry_costs(
    forge: &dyn RunForge,
    epic: &str,
    run: &Run,
    key: &str,
    loop_dir: Option<&std::path::Path>,
) -> Vec<String> {
    let ended = match loop_dir.filter(|dir| dir.is_dir()) {
        Some(dir) => record_ended(forge, run, dir).await,
        None => Recorded::default(),
    };
    let faults = ended.faults.clone();
    let mut lines = carry_rows(forge, epic, run, key, loop_dir, faults).await;
    lines.extend(ended.keep(run));
    lines.extend(ended.lines);
    lines
}

/// Protocol 2 (#9354): keep in the run every row of the epic's trusted
/// costs comments of other sessions that may count toward a step, for the
/// tripwire to total each step's own cost across the run's sessions. A
/// comment that can't be read is named and left out, a row that can't be
/// read is counted, a session with a timeline and no costs comment is
/// named, and a failed read keeps nothing. Its lines: `carried
/// <rows> rows of <sessions> sessions`, then one `carried unread <why>`
/// line for each fault. The run's `carried-partial` mark holds the faults,
/// and is empty only when every row was carried. The questions the comments
/// show raise the run's counter; while a failed read keeps them unknown, the
/// run's `questions-uncounted` mark says why. `loop_dir` is the run's loop,
/// and `lines` are lines of the same form of what is missing already.
async fn carry_rows(
    forge: &dyn RunForge,
    epic: &str,
    run: &Run,
    key: &str,
    loop_dir: Option<&std::path::Path>,
    mut lines: Vec<String>,
) -> Vec<String> {
    // Marked partial before reading, so a carry cut short stays marked.
    if let Err(why) = run.write(CARRIED_PARTIAL_FILE, "carrying\n") {
        return vec![format!("carried unread {}", one_line_of(&why))];
    }
    let comments = match session_comments(forge, epic).await {
        Ok(comments) => comments,
        Err(why) => {
            lines.insert(0, format!("carried unread {}", one_line_of(&why)));
            lines.extend(mark_uncounted(run, Err(why)));
            return mark_partial(run, lines);
        }
    };
    let gathered = larch_core::implement_epic::records::gather(&comments);
    let mut rows = Vec::new();
    // The session of each of `rows`.
    let mut origins = Vec::new();
    let mut sessions = 0;
    for fault in gathered
        .faults
        .iter()
        .filter(|fault| fault.block == "costs" && fault.unreadable && fault.session != key)
    {
        lines.push(format!(
            "carried unread session {}: {}",
            fault.session,
            one_line_of(&fault.why)
        ));
    }
    for (session, blocks) in gathered
        .sessions
        .iter()
        .filter(|(session, _)| *session != key)
    {
        let Some(joined) = blocks.get("costs") else {
            // A session with a timeline and no costs comment (one that
            // stopped before a priced checkpoint) spent what no row shows;
            // an unreadable costs comment is named above.
            let unreadable = gathered.faults.iter().any(|fault| {
                fault.block == "costs" && fault.unreadable && fault.session == *session
            });
            if blocks.contains_key("timeline") && !unreadable {
                lines.push(format!(
                    "carried unread session {session}: no costs comment"
                ));
            }
            continue;
        };
        let costs = match larch_core::implement_epic::records::parse_costs(&joined.text) {
            Ok((costs, bad)) => {
                if !bad.is_empty() {
                    lines.push(format!(
                        "carried unread session {session}: {} lines rejected",
                        bad.len()
                    ));
                }
                costs
            }
            Err(why) => {
                lines.push(format!(
                    "carried unread session {session}: {}",
                    one_line_of(&why)
                ));
                continue;
            }
        };
        sessions += 1;
        // A gap of one row is in its amount; one of no item may be any step's.
        for (_, what) in costs.missing.iter().filter(|(item, _)| item == "-") {
            lines.push(format!("carried unread session {session}: {what}"));
        }
        rows.extend(
            costs
                .rows
                .into_iter()
                .filter(|row| may_count(&row.item, &row.role))
                .map(|row| CarriedRow {
                    agent: row.column("agent").to_owned(),
                    first_id: row.column("first_id").to_owned(),
                    last_id: row.column("last_id").to_owned(),
                    session: session.clone(),
                    key: row.key,
                    item: row.item,
                    role: row.role,
                    first: row.first,
                    last: row.last,
                    // Ten-thousandths of a dollar as picodollars.
                    cost: row.cost.map(|cost| cost * 100_000_000),
                }),
        );
        origins.resize(rows.len(), session.as_str());
    }
    let parted = part_questions(run, &mut rows, &origins, &gathered, loop_dir);
    if let Err(why) = &parted {
        lines.push(format!("carried unread {}", one_line_of(why)));
    }
    lines.extend(mark_uncounted(run, parted));
    let text = render_carried(&rows);
    let count = text.lines().count().saturating_sub(1);
    if let Err(why) = run.write(CARRIED_FILE, &text) {
        lines.push(format!("carried unread {}", one_line_of(&why)));
        return mark_partial(run, lines);
    }
    let mut lines = mark_partial(run, lines);
    lines.insert(0, format!("carried {count} rows of {sessions} sessions"));
    lines
}

/// Keep in the run whether the epic's comments were `counted`, or why not: a
/// mark that can't be written gives a line.
fn mark_uncounted(run: &Run, counted: Result<(), String>) -> Option<String> {
    let text = counted
        .err()
        .map_or_else(String::new, |why| format!("{}\n", one_line_of(&why)));
    let kept = run.write(UNCOUNTED, &text).err()?;
    Some(format!("carried unread {}", one_line_of(&kept)))
}

/// Read the epic's comments again when the start could not: a new question
/// waits for the numbers they show. The carry's lines.
///
/// # Errors
/// Names the run's mark when it can't be read.
async fn count_again(
    forge: &dyn RunForge,
    epic: &str,
    run: &Run,
    key: &str,
) -> Result<Vec<String>, String> {
    if run.read_kept(UNCOUNTED)?.trim().is_empty() {
        return Ok(Vec::new());
    }
    Ok(carry_costs(forge, epic, run, key, loop_dir(run).as_deref()).await)
}

/// Raise the run's question counter past every question the epic's
/// timelines and carried `rows`, those of the sessions `origins`, show, and
/// give the work on an earlier question whose ref was used again an item of
/// its own (#9782).
///
/// # Errors
/// Names a run file that can't be read or written.
fn part_questions(
    run: &Run,
    rows: &mut [CarriedRow],
    origins: &[&str],
    gathered: &larch_core::implement_epic::records::Gathered,
    loop_dir: Option<&std::path::Path>,
) -> Result<(), String> {
    let asks = asks_in(gathered);
    let mut open = Vec::new();
    for row in run.waiting()? {
        let sessions = match loop_dir.filter(|dir| dir.is_dir()) {
            Some(dir) => super::issuing::sessions_of(dir, &row)?,
            None => super::issuing::Sessions::default(),
        };
        open.push((row, sessions));
    }
    for (row, session) in rows.iter_mut().zip(origins) {
        let qref = larch_core::implement_epic::work::qref_of(&row.item);
        if let Some(qref) = qref {
            super::steps::keep_count(run, qref)?;
        }
        let since = open
            .iter()
            .find(|(one, _)| qref == Some(one.reference.as_str()))
            .map(|(one, sessions)| (one.since.as_str(), sessions));
        let origin = (*session, row.first.as_str());
        row.item = super::issuing::carried_item(&row.item, origin, &asks, since);
    }
    asks.iter()
        .map(|ask| ask.number)
        .max()
        .map_or(Ok(()), |number| {
            super::steps::keep_count(run, &format!("q{number}"))
        })
}

/// Keep the carry's fault `lines` as the run's `carried-partial` mark,
/// emptied when there are none; a mark that can't be written adds a line.
fn mark_partial(run: &Run, mut lines: Vec<String>) -> Vec<String> {
    let mut text = String::new();
    for line in &lines {
        text.push_str(line);
        text.push('\n');
    }
    if let Err(why) = run.write(CARRIED_PARTIAL_FILE, &text) {
        lines.push(format!("carried unread {}", one_line_of(&why)));
    }
    lines
}

fn one_line_of(text: &str) -> String {
    larch_core::implement_epic::table::one_line(text)
}

/// `start-run --limit <n>/<since>` (#9161).
pub(super) fn run_limit(args: &StartRunArgs) -> Result<Option<RunLimit>, String> {
    args.limit.as_deref().map(RunLimit::parse).transpose()
}

/// The run's `run.tsv`, key-tab-value, with a limited run's `limit`.
fn write_run_tsv(
    run: &Run,
    args: &StartRunArgs,
    epic: &str,
    key: &str,
    loop_dir: &std::path::Path,
    limit: Option<&RunLimit>,
) -> Result<(), String> {
    let loop_id = std::fs::read_to_string(loop_dir.join("loop")).unwrap_or_default();
    let mut pairs = vec![
        ("epic", epic.to_owned()),
        ("session", args.session.to_string()),
        ("id", key.to_owned()),
        ("loop", loop_dir.display().to_string()),
        ("loop_id", or_dash(loop_id.trim())),
        ("protocol", args.protocol.to_string()),
        ("agent", format!("session {}", args.session)),
        ("started", utc_now()),
    ];
    pairs.extend(limit.map(|limit| ("limit", limit.render())));
    super::installation::keep_in_run(loop_dir, &run.dir)?;
    run.write(RUN_TSV, &render_pairs(&pairs))?;
    allowance::note_run(loop_dir, args.session, &run.dir)
}

fn or_dash(text: &str) -> String {
    if text.is_empty() {
        "-".to_owned()
    } else {
        text.to_owned()
    }
}

/// Claim `<parent>/<name>` with an exclusive create, else the first free of
/// `<name>-2`, `<name>-3`, and so on. The name of a run in `made` is never
/// free, so a run that is gone is not taken for the one that replaces it.
///
/// # Errors
/// Fails on a file error other than the name being taken.
pub fn claim_run_dir(
    parent: &std::path::Path,
    name: &str,
    made: &[std::path::PathBuf],
) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    for n in 1_u32.. {
        let dir = if n == 1 {
            parent.join(name)
        } else {
            parent.join(format!("{name}-{n}"))
        };
        if made.iter().any(|run| run.file_name() == dir.file_name()) {
            continue;
        }
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("{}: {error}", dir.display())),
        }
    }
    Err(format!("no free run directory for {name}"))
}

/// The run's protocol, the epic body's `Parallel:` lines, the start of the
/// session that wrote its state block (rule 7's threshold, `--loop` or not),
/// and the loop driver's transcript.
fn write_protocol(
    run: &Run,
    protocol: u8,
    transcript: &std::path::Path,
    body: &str,
) -> Result<(), String> {
    run.write("protocol", &format!("{protocol}\n"))?;
    run.write(super::unfinished::KEPT_HERE, "1\n")?;
    run.write(draft::PARALLEL_TSV, &draft::render_parallel(body))?;
    if let Some((_, started)) =
        blocks::read_block(body, "state").and_then(|content| blocks::read_writer(&content))
    {
        run.write(carrying::LAST_CHECKPOINT, &format!("{started}\n"))?;
    }
    run.write("transcript", &format!("{}\n", transcript.display()))
}

pub(super) fn save_state(run: &Run, state: &DurableState) -> Result<(), String> {
    run.save_accepting(&state.table)?;
    run.save_waiting(&state.waiting)?;
    run.save_found(&state.found)?;
    run.save_moved(&state.moved)?;
    if state.no_skill_steps {
        run.write("no-skill-steps", "\n")?;
    }
    if let Some(line) = &state.migrated {
        run.write(MIGRATED_FILE, &format!("{line}\n"))?;
    }
    Ok(())
}

/// A protocol-2 run's copy of the state block's migration line (#9141).
pub(super) const MIGRATED_FILE: &str = "migrated";

/// Whether the run's migration line names `step` (#9141, rule 10): its
/// version-58 round files count toward its cap of review rounds.
pub(super) fn migrated(run: &Run, step: &str) -> bool {
    let line = run.read(MIGRATED_FILE);
    larch_core::implement_epic::migrate::migrated_steps(Some(line.trim()))
        .iter()
        .any(|name| name == step)
}

pub(super) fn durable(run: &Run) -> Result<DurableState, String> {
    // A count that can't be established leaves the limit line as last saved,
    // a malformed one too: counted work still checkpoints, and no evidence is
    // overwritten.
    let (limit, broken_limit) = run.allowance().map_or_else(
        |_| {
            let state = blocks::read_block(&run.read("epic.md"), "state").unwrap_or_default();
            state_line(&state).map_or_else(|line| (None, Some(line)), |kept| (kept, None))
        },
        |kept| {
            let kept = kept.map(|kept| StateLimit {
                limit: kept.limit,
                started: kept.counted,
            });
            (kept, None)
        },
    );
    Ok(DurableState {
        table: run.table()?,
        waiting: run.waiting()?,
        found: run.found()?,
        moved: run.moved()?,
        no_skill_steps: run.exists("no-skill-steps"),
        limit,
        broken_limit,
        migrated: Some(run.read(MIGRATED_FILE).trim().to_owned()).filter(|line| !line.is_empty()),
        progress: progress::of_run(run)?,
        landed: super::landed::of_run(run)?,
    })
}

/// The run's session key and when the session started, as its key begins.
///
/// # Errors
/// Refuses a key that does not begin with its start time.
pub(super) fn session_start(run: &Run) -> Result<(String, String), String> {
    let (_, key) = run.session();
    let started = blocks::key_started(&key)
        .ok_or_else(|| format!("the session key `{key}` does not begin with its start time"))?;
    Ok((key, started))
}

/// An epic's new description, made of the one it had.
pub(super) struct Composed {
    pub(super) body: String,
    /// The same with every word in its state and continuation.
    whole: String,
    /// The plan's changes.
    pub(super) changes: Vec<String>,
    notes: String,
}

/// The new body: the three blocks rewritten, everything else kept.
async fn compose_body(
    forge: &dyn RunForge,
    run: &Run,
    body: &str,
    epic_closed: bool,
    writer: Option<&str>,
) -> Result<Composed, String> {
    // A block that can't be read stops this before the run's files change.
    blocks::read_state(body, &super::bindings::runs())?;
    super::unfinished::persist(run)?;
    let state = state_to_write(run, body)?;
    composed(
        forge,
        run,
        state,
        body,
        (epic_closed, writer),
        &BTreeMap::new(),
    )
    .await
}

/// The run's state as the next checkpoint writes it into `body`.
///
/// # Errors
/// Names a table of the run, or a state block, that can't be read.
pub(super) fn state_to_write(run: &Run, body: &str) -> Result<DurableState, String> {
    // The one state-block reader: marks that pair, records it can read.
    let written = blocks::read_state(body, &super::bindings::runs())?;
    let mut state = durable(run)?;
    progress::check_write(run, &state, written.as_ref())?;
    // With the count unknown, or contradicted by the description's own limit
    // line, that line stays.
    if let Some(written) =
        written.filter(|state| state.limit.is_some() || state.broken_limit.is_some())
        && run
            .allowance()
            .and_then(|kept| kept.map_or(Ok(()), |kept| run.check_saved(&kept, body)))
            .is_err()
    {
        state.limit = written.limit;
        state.broken_limit = written.broken_limit;
    }
    Ok(state)
}

/// The titles of the issues of those steps of `table` that `what` lacks, and of the
/// issues in `known`. One that can't be read has none.
async fn titles_of(
    forge: &dyn RunForge,
    table: &StateTable,
    known: &BTreeMap<String, Unfiled>,
    what: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let titles = known
        .iter()
        .map(|(it, new)| (it.clone(), new.title.clone()));
    let mut titles: BTreeMap<String, String> = titles.collect();
    let steps = table.steps.iter();
    for step in steps.filter(|step| !what.contains_key(&step.name)) {
        if let Some(issue) = &step.issue
            && !known.contains_key(issue)
            && let Ok(item) = forge.read_issue(issue).await
        {
            titles.insert(issue.clone(), item.title);
        }
    }
    titles
}

/// `body` with the three blocks a checkpoint writes for `state`, the plan's
/// changes, and the notes [`compose_body`] gives. `known` are issues that aren't
/// filed yet.
///
/// # Errors
/// Refuses a write that breaks the description, and records it can't read.
pub(super) async fn composed(
    forge: &dyn RunForge,
    run: &Run,
    state: DurableState,
    body: &str,
    (epic_closed, writer): (bool, Option<&str>),
    known: &BTreeMap<String, Unfiled>,
) -> Result<Composed, String> {
    let protocol = run.protocol()?;
    let first =
        blocks::read_block(body, "plan").is_none() && blocks::read_block(body, "state").is_none();
    let mut readers = Readers::new(forge, &run.epic());
    readers.unfiled = known
        .iter()
        .map(|(it, new)| (it.clone(), new.private))
        .collect();
    let hidden = readers.hidden(&state, Some(run)).await;
    let marks = readers::marks(run, &hidden)?;
    let shown = withheld_words::published(&state, &hidden, &marks);
    let mut what = blocks::known_what(body);
    let (base, previous) = if first {
        (blocks::take_plan_table(body), Vec::new())
    } else {
        let previous =
            blocks::read_block(body, "plan").map_or_default(|text| blocks::parse_plan(&text));
        (body.to_owned(), previous)
    };
    let repairs = plan_titles(&run.epic(), &state.table);
    for step in state
        .table
        .steps
        .iter()
        .filter(|step| hidden.is(&step.name))
    {
        let repair = step.issue.as_ref().and_then(|issue| repairs.get(issue));
        let text = repair.map_or_else(|| hidden.why(&step.name), String::as_str);
        what.insert(step.name.clone(), text.to_owned());
    }
    let mut titles = titles_of(forge, &state.table, known, &what).await;
    titles.extend(repairs);
    let rendered = blocks::render_blocks(
        &shown,
        protocol,
        &Identity::running().version,
        writer,
        &what,
        &titles,
    );
    let rows = rendered.rows;
    let mut changes = blocks::plan_changes(&previous, &rows);
    if first {
        changes.insert(0, "first checkpoint".to_owned());
    }
    let mut whole = readers::whole(run.dir.parent(), loop_dir(run).as_deref(), body);
    let before =
        blocks::read_state(&whole, &super::bindings::runs())?.map_or_default(|state| state.table);
    changes.extend(larch_core::implement_epic::shared_notes::changes(
        &before,
        &state.table,
    ));
    let mut updated = blocks::write_block(&base, "plan", Some(&rendered.plan))?;
    updated = blocks::write_block(&updated, "state", Some(&rendered.state))?;
    let version = &Identity::running().version;
    let own = blocks::render_blocks(&state, protocol, version, writer, &what, &titles);
    whole = blocks::write_block(&whole, "state", Some(&own.state))?;
    let continuation = run.read("continue.md");
    let continuation_line = if epic_closed {
        updated = blocks::write_block(&updated, "continuation", None)?;
        whole = blocks::write_block(&whole, "continuation", None)?;
        "continuation dropped".to_owned()
    } else if continuation.is_empty() {
        "continuation none".to_owned()
    } else if let Err(why) = super::steps::check_continuation_for(run, &continuation, true)
        .and_then(|_| super::progress::check_continuation(run, &continuation))
    {
        format!("continuation refused {why}")
    } else {
        updated = blocks::write_block(&updated, "continuation", Some(&continuation))?;
        whole = blocks::write_block(&whole, "continuation", Some(&continuation))?;
        "continuation written".to_owned()
    };
    // This session's, or another's that stays.
    if hidden.any()
        && let Some(text) = blocks::read_block(&updated, "continuation")
    {
        let text = marks.words(text.trim());
        updated = blocks::write_block(&updated, "continuation", Some(&text))?;
    }
    Ok(Composed {
        body: updated,
        whole,
        changes,
        notes: format!("{continuation_line}\nplan-rows {}", rows.len()),
    })
}

/// Write one session comment as one publication, editing its parts in place.
/// Empty `content` retires what the comment held; a caller with nothing to
/// publish does not call this.
///
/// Part 1 decides which publication readers take, so a replacement writes it
/// last: until then they read the publication before it, or find neither
/// whole. Parts the new publication does not have stay, and readers pass them
/// over. The same content written again changes nothing.
pub(super) async fn write_comments(
    forge: &dyn RunForge,
    epic: &str,
    name: &str,
    key: &str,
    content: &str,
) -> Result<(), String> {
    let existing = session_comments(forge, epic).await?;
    let found = |part: usize| {
        let marker = blocks::comment_marker(name, key, part);
        existing.iter().find(|comment| {
            comment.trusted && comment.body.lines().next().map(str::trim_end) == Some(&marker)
        })
    };
    let any = existing.iter().any(|comment| {
        let first = comment.body.lines().next().unwrap_or("");
        comment.trusted && blocks::parse_marker(name, first).is_some_and(|(found, _)| found == key)
    });
    if content.is_empty() && !any {
        return Ok(());
    }
    // Made public whole: a cut could part a token no part then shows as one.
    let content = &larch_core::redact_issue_text_outbound(content)
        .map_err(|error| format!("its text can't be made public: {error}"))?;
    if let Some(Ok(Some(current))) = found(1).map(|it| blocks::read_publication(name, &it.body)) {
        let parts = blocks::compose_publication(name, key, &current.id, content);
        if parts.iter().enumerate().all(|(index, part)| {
            found(index + 1).is_some_and(|comment| comment.body.trim_end() == part.trim_end())
        }) {
            return Ok(());
        }
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let parts = blocks::compose_publication(name, key, &id, content);
    let mut order: Vec<usize> = (0..parts.len()).collect();
    if found(1).is_some() {
        order.reverse();
    }
    for index in order {
        match found(index + 1) {
            Some(comment) => forge.edit_comment(epic, &comment.id, &parts[index]).await,
            None => forge.post_comment(epic, &parts[index]).await.map(|_| ()),
        }
        .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// What a caller has for a session comment: text to publish, empty to retire
/// it, `None` for no update, or why the text could not be read.
type Update = Result<Option<String>, String>;

/// `text` of a comment about the whole session, as the epic shows it.
pub(super) fn shown(hidden: &Hidden, withheld: fn(&str) -> String, text: String) -> String {
    if hidden.any() { withheld(&text) } else { text }
}

/// A run file as an update of the comment it fills: `None` when the run has
/// no such file, so there is nothing to publish, and empty when the file is
/// blank, which retires what the comment held.
pub(super) fn update_from(run: &Run, name: &str) -> Update {
    let path = run.dir.join(name);
    if std::fs::symlink_metadata(&path)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path).map_err(|error| format!("{name}: {error}"))?;
    Ok(Some(if text.trim().is_empty() {
        String::new()
    } else {
        text
    }))
}

/// The timeline comment: the run's log and each step's, then the
/// `### skill steps` tables of what this session's skill
/// steps handed back and gathered, each path in the run directory relative to
/// it. As an update it is `None` with no log
/// there and no table, and an error when a log can't be read.
///
/// A step's log names the paths of a merge only where whoever reads the epic
/// can read them ([`names_paths`]); elsewhere it counts them. Of a `hidden` one
/// it gives the forms alone.
///
/// # Errors
/// A malformed ledger, or a table that can't be read, which stops the
/// checkpoint.
async fn timeline(readers: &mut Readers<'_>, run: &Run, hidden: &Hidden) -> Result<Update, String> {
    let tables = skill_steps(run)?;
    let mut logs = read_logs(run);
    if let Some(fault) = logs.fault {
        return Ok(Err(fault));
    }
    let table = run.table()?;
    // What holds a hidden step too, or is an item that not everyone can read:
    // by the waiting list, and by the logs, which have what it no longer lists.
    let rows = run.waiting()?.into_iter();
    let mut held: BTreeSet<String> = rows
        .filter(|row| hidden.asks(&row.reference, &row.holds))
        .map(|row| row.reference)
        .collect();
    for (label, log) in &logs.parts {
        let refs = withheld_words::held_refs(log);
        held.extend(readers.closed(&refs).await);
        held.extend(
            refs.into_iter()
                .filter(|of| hidden.is(label) || hidden.asks(of, std::slice::from_ref(label))),
        );
    }
    for (label, log) in &mut logs.parts {
        if hidden.is(label) {
            *log = withheld_words::log(log);
            continue;
        }
        if !names_paths(readers, table.get(label), log).await {
            *log = withheld_paths::withheld(log);
        }
        *log = withheld_words::shown_log(log, hidden, &held);
    }
    let mut text = logs.text();
    if !tables.is_empty() {
        text.push_str(&withheld_words::tables(&tables, hidden).render());
    }
    Ok(Ok(
        (logs.any || !text.is_empty()).then(|| in_run(&run.dir, &text))
    ))
}

/// Whether the published `log` of `step` may name file paths: the `readers` can
/// read each project it or the step names. A log with paths of no known project
/// may not.
async fn names_paths(readers: &mut Readers<'_>, step: Option<&Step>, log: &str) -> bool {
    let Some(mut projects) = withheld_paths::projects(log) else {
        return true;
    };
    projects.extend(projects_of(
        step.into_iter()
            .flat_map(|step| step.mr.iter().chain(&step.issue)),
    ));
    readers.read_all(&projects).await
}

/// `text` with each path of the run directory `dir` relative to it, `dir`
/// itself as `.` and a sibling as `../<name>`: in the directory's own
/// spelling, its resolved one, and either without macOS's `/private`.
fn in_run(dir: &std::path::Path, text: &str) -> String {
    let mut spellings = Vec::new();
    for path in [Some(dir.to_path_buf()), std::fs::canonicalize(dir).ok()] {
        let Some(path) = path.filter(|path| path.is_absolute() && path.parent().is_some()) else {
            continue;
        };
        let path = path.to_string_lossy().trim_end_matches('/').to_owned();
        let bare = path.strip_prefix("/private").map(str::to_owned);
        spellings.push(format!("/private{}", bare.as_deref().unwrap_or(&path)));
        spellings.extend(bare);
        spellings.push(path);
    }
    // The longest first, so none leaves another's beginning behind.
    spellings.sort_by_key(|path| std::cmp::Reverse(path.len()));
    let mut text = text.to_owned();
    for path in spellings {
        text = text.replace(&format!("{path}/"), "");
        text = dir_as_dot(&text, &path);
    }
    text
}

/// `text` with the directory `path` as `.`, and a longer name that only begins
/// with it, as a sibling run's `<name>-2`, as `../<name>-2`. A period is part
/// of a name only when a name character follows it, so one that ends a
/// sentence is none.
fn dir_as_dot(text: &str, path: &str) -> String {
    let in_name = |next: char| next.is_alphanumeric() || matches!(next, '_' | '-');
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut pieces = text.split(path);
    let mut out = pieces.next().unwrap_or("").to_owned();
    for piece in pieces {
        if piece
            .strip_prefix('.')
            .unwrap_or(piece)
            .starts_with(in_name)
        {
            out.push_str("../");
            out.push_str(name);
        } else {
            out.push('.');
        }
        out.push_str(piece);
    }
    out
}

/// Each skill step's ledgers in this session's run directory, each row led
/// by its step.
fn skill_steps(run: &Run) -> Result<SkillSteps, String> {
    let mut tables = SkillSteps::default();
    let mut names = super::file_names(&run.dir.join("steps"));
    names.sort();
    for name in names {
        let dir = run.dir.join("steps").join(&name);
        for (ledger, columns, rows) in [
            (
                HANDBACK_LEDGER,
                &HANDBACK_COLUMNS[..],
                &mut tables.handbacks,
            ),
            (REPORT_LEDGER, &REPORT_COLUMNS[..], &mut tables.reports),
        ] {
            let Ok(text) = std::fs::read_to_string(dir.join(ledger)) else {
                continue;
            };
            let read = parse_ledger(&text, columns)
                .map_err(|why| format!("steps/{name}/{ledger}: {why}"))?;
            rows.extend(read.into_iter().map(|row| {
                let mut cells = vec![name.clone()];
                cells.extend(row);
                cells
            }));
        }
    }
    Ok(tables)
}

/// The run's log and each step's.
#[derive(Default)]
struct Logs {
    /// Each log with text, after its label.
    parts: Vec<(String, String)>,
    /// Whether any log was read, a blank one too.
    any: bool,
    /// The first log, or the steps directory, that is there but can't be read.
    fault: Option<String>,
}

impl Logs {
    /// Keep the first fault, of `file` in the run directory; one that isn't
    /// there is none.
    fn failed(&mut self, file: &str, error: &std::io::Error) {
        use std::io::ErrorKind::{NotADirectory, NotFound};
        if !matches!(error.kind(), NotFound | NotADirectory) && self.fault.is_none() {
            self.fault = Some(format!("{file}: {error}"));
        }
    }

    /// The log `file` of the run directory `dir`, under `label`.
    fn add(&mut self, label: &str, dir: &std::path::Path, file: &str) {
        let log = match std::fs::read_to_string(dir.join(file)) {
            Ok(log) => log,
            Err(error) => return self.failed(file, &error),
        };
        self.any = true;
        if !log.trim().is_empty() {
            self.parts.push((label.to_owned(), log));
        }
    }

    /// The logs, each under its heading.
    fn text(&self) -> String {
        let mut text = String::new();
        for (label, log) in &self.parts {
            let end = if log.ends_with('\n') { "" } else { "\n" };
            let _ = write!(text, "### {label}\n{log}{end}");
        }
        text
    }
}

fn read_logs(run: &Run) -> Logs {
    let mut logs = Logs::default();
    logs.add("run", &run.dir, "log.md");
    match super::all_file_names(&run.dir.join("steps")) {
        Ok(mut names) => {
            names.sort();
            for name in names {
                logs.add(&name, &run.dir, &format!("steps/{name}/log.md"));
            }
        }
        Err(error) => logs.failed("steps", &error),
    }
    logs
}

/// The text of the logs that can be read.
pub(super) fn step_logs(run: &Run) -> String {
    read_logs(run).text()
}

/// What the costs comment's text gives: the text (`None` when the session
/// could not be priced, so the comment stays as it is), the price lines, the
/// exit code, and the loop driver's row (#9158).
type CostsText = (Option<String>, Vec<String>, u8, Option<LoopRow>);

/// The costs comment: the session's rows, then the driver lines, with the note
/// and the patched copy it is `told`. The loop driver is priced over the
/// session's interval, up to `now` (Unix milliseconds).
fn costs(
    run: &Run,
    settings: &Settings,
    transcripts: Option<&std::path::Path>,
    told: (Option<&str>, Option<&str>),
    now: i64,
) -> CostsText {
    let (session, _) = run.session();
    let mut exit = 0;
    let (found, pricing, loop_row) = match price_all(run, settings, transcripts, now) {
        Ok((found, pricing, loop_row)) => {
            // Each work's next call or agent waits for this (#9184).
            super::work::mark_priced(run, &found.own_calls);
            (found, pricing, loop_row)
        }
        Err(why) => {
            let _ = super::watching::keep_priced(run, &Err(why.clone()));
            return (
                None,
                vec![
                    format!("tripwire - unpriced {why}"),
                    "driver - -".to_owned(),
                ],
                EXIT_UNPRICED,
                None,
            );
        }
    };
    let rows = &found.rows;
    let trip = super::watching::judge(run, settings, &found, loop_row.row());
    if trip.tripped {
        exit = EXIT_TRIPWIRE;
        let _ = super::watching::keep_verdict(run, &trip.lines);
    }
    let mut lines = trip.lines;
    let description = format!("session {session}");
    let context = measure(rows, &description, settings.driver_context);
    let context = context.unwrap_or_else(|| "go-on 0 0".to_owned());
    let mut words = context.split(' ');
    let over = words.next() == Some("hand-back")
        && run
            .protocol()
            .is_ok_and(larch_core::implement_epic::protocol::replaces_by_context);
    let tokens = words.next().unwrap_or("0");
    let requests = words.next().unwrap_or("0");
    record_drain(run, tokens, over);
    lines.insert(
        0,
        format!("driver {tokens} {}", if over { "over" } else { "ok" }),
    );
    let spent = session_spent(
        rows,
        |row| row.description == description,
        found.gaps.is_empty(),
    );
    let last = rows
        .iter()
        .filter(|row| row.description == description)
        .map(|row| row.last.clone())
        .max()
        .unwrap_or_default();
    let finished = larch_core::implement_epic::table::parse_list(&run.read("finished")).len();
    let point = checkpoint_point(&last, requests, tokens, spent, finished);
    let (text, refused) =
        protocol_two_text(run, &found, &loop_row, &pricing, point, over, &lines, told);
    lines.extend(refused);
    (Some(text), lines, exit, Some(loop_row))
}

/// Price the session's agents and the loop driver's
/// interval up to `now`.
fn price_all(
    run: &Run,
    settings: &Settings,
    transcripts: Option<&std::path::Path>,
    now: i64,
) -> Result<(SessionCosts, Pricing, LoopRow), String> {
    let pricing = pricing(run, settings)?;
    let found = session_costs(run, transcripts, &pricing)?;
    let loop_row = at_checkpoint(run, &pricing, now)?;
    super::watching::keep_rows(run, &found)?;
    Ok((found, pricing, loop_row))
}

/// The checkpoint's line: at the session agent's last request (now with
/// none), its requests, context and cost so far, and the steps finished.
fn checkpoint_point(
    last: &str,
    requests: &str,
    tokens: &str,
    spent: Amount,
    finished: usize,
) -> CheckpointLine {
    CheckpointLine {
        time: larch_core::implement_epic::parse_utc(last)
            .map_or_else(utc_now, larch_core::implement_epic::utc_seconds),
        requests: requests.parse().unwrap_or(0),
        context: tokens.parse().unwrap_or(0),
        dollars: show4(spent),
        finished,
    }
}

/// Write the run's `draining` record: the first drain's time and context,
/// once.
fn record_drain(run: &Run, tokens: &str, over: bool) {
    if over {
        let _ = run.drain(&format!("{}\t{tokens}\n", utc_now()));
    }
}

/// Protocol 2's costs comment: the agents, session, checkpoints and drains
/// tables, then each tagged line a part of its own (the loop driver's
/// `driver-interval` line first), parts separated by one blank line. The
/// checkpoint's line is added to the run's thinned lines. `patch` is the
/// patched copy the session runs. Also gives the
/// binding's refusal line, if any.
#[allow(clippy::too_many_arguments)] // the comment's sources
fn protocol_two_text(
    run: &Run,
    found: &SessionCosts,
    loop_row: &LoopRow,
    pricing: &Pricing,
    point: CheckpointLine,
    over: bool,
    lines: &[String],
    (note, patch): (Option<&str>, Option<&str>),
) -> (String, Vec<String>) {
    let (session, key) = run.session();
    let rows = &found.rows;
    let identity = Identity::running();
    let mut tagged: Vec<String> = loop_row.line().map(str::to_owned).into_iter().collect();
    tagged.extend([
        context_line(&point.context.to_string(), over),
        identity.line(),
    ]);
    tagged.extend(patch.map(larch_core::implement_epic::version::patch_line));
    let mut refused: Vec<String> =
        protocol_two_costs(run, &key, rows, pricing, &found.dir, &mut tagged)
            .into_iter()
            .collect();
    tagged.extend(lines.iter().skip(1).cloned());
    let kept = run.read_kept("checkpoint-lines");
    let mut points: Vec<CheckpointLine> = kept
        .iter()
        .flat_map(|text| text.lines())
        .filter_map(CheckpointLine::parse)
        .collect();
    points.push(point);
    let points = thin(&points);
    match kept {
        Ok(_) => {
            let stored: String = points.iter().map(|point| point.render() + "\n").collect();
            let _ = run.write("checkpoint-lines", &stored);
        }
        // The earlier points stay in the file, and the comment lacks them.
        Err(why) => refused.push(format!("checkpoint-lines unread {why}")),
    }
    let named = format!("{key}.{session}");
    let mut parts = vec![
        render_agents(&key, session, rows, loop_row.row()),
        render_session(
            &key,
            session,
            rows,
            loop_row.driver(),
            &format!("session {session}"),
            Skills {
                session: &identity.version,
                loop_driver: &loop_skill(&run.dir, &run.epic()),
            },
            &StepFigures::from_trip(lines),
            note.unwrap_or("-"),
            found.gaps.is_empty(),
        ),
        render_checkpoints(&named, &points),
    ];
    parts.extend(render_drains(&named, &run.read(super::DRAINING)));
    parts.extend(tagged.into_iter().map(|line| line + "\n"));
    (parts.join("\n"), refused)
}

/// Protocol 2's part of the costs: the prices' read date and the
/// transcript's id in the comment, and the session's agents added to its
/// binding. A binding that can't be updated is a line of the checkpoint's
/// output, never a failed checkpoint.
fn protocol_two_costs(
    run: &Run,
    key: &str,
    rows: &[larch_core::implement_epic::cost::AgentRow],
    pricing: &Pricing,
    dir: &std::path::Path,
    tagged: &mut Vec<String>,
) -> Option<String> {
    if let Pricing::Table(table) = pricing {
        tagged.push(prices_read_line(table.read_date()));
    }
    // The id is the loop driver's transcript's: the run's checked transcript
    // when there is one, else a `--transcripts` directory's name if a token.
    let checked = run_transcript(run).ok().and_then(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(transcript_id)
            .map(str::to_owned)
    });
    let id = checked.or_else(|| {
        dir.file_name()
            .and_then(|name| name.to_str())
            .filter(|name| is_token(name))
            .map(str::to_owned)
    });
    if let Some(id) = id {
        tagged.push(transcript_line(&id));
    }
    // A panel CLI call's `cli:` row is no agent of the session.
    let agents = rows
        .iter()
        .filter(|row| row.cli_key.is_none())
        .map(|row| agent_id(&row.id))
        .filter(|id| *id != SHARED_AGENT);
    record_agents(key, &run.epic(), agents)
        .err()
        .map(|why| format!("binding refused {why}"))
}

/// The keys of the sessions that the trusted comments of `epic` are of.
async fn keys_of(forge: &dyn RunForge, epic: &str) -> Result<Vec<String>, String> {
    let comments = session_comments(forge, epic).await?;
    let trusted = comments.iter().filter(|comment| comment.trusted);
    let keys = trusted.filter_map(|comment| {
        let first = comment.body.lines().next()?;
        let mut names = blocks::COMMENT_NAMES.iter();
        let (key, _) = names.find_map(|name| blocks::parse_marker(name, first))?;
        Some(key)
    });
    Ok(keys.collect())
}

/// The questions that the sessions' timelines say were asked.
fn asks_in(gathered: &larch_core::implement_epic::records::Gathered) -> Vec<super::issuing::Ask> {
    gathered
        .sessions
        .iter()
        .filter_map(|(session, blocks)| Some((session, blocks.get("timeline")?)))
        .flat_map(|(session, joined)| super::issuing::asks(session, &joined.text))
        .collect()
}

/// The session whose timeline says that it asked the question `row`; else the last one
/// known to have begun by then, and `false`.
pub(super) fn asker_of(
    epic: &str,
    row: &larch_core::implement_epic::table::WaitingRow,
) -> Result<Option<(String, bool)>, String> {
    let (asks, keys) = with_forge(epic, async |forge, _| {
        let comments = session_comments(forge, epic).await?;
        let asks = asks_in(&larch_core::implement_epic::records::gather(&comments));
        Ok((asks, keys_of(forge, epic).await?))
    })?;
    let number = larch_core::implement_epic::waiting::question_number(&row.reference);
    let own = |ask: &super::issuing::Ask| Some(ask.number) == number && ask.time == row.since;
    let asked = asks.into_iter().find(own).map(|ask| (ask.session, true));
    Ok(asked.or_else(|| {
        let began = blocks::session_at(&keys, &row.since)?;
        Some((began.to_owned(), false))
    }))
}

/// Refuse a checkpoint behind a later session (protocol 2, rule 6): the
/// state block's writer line, or a trusted per-session comment, names a
/// session other than this one that started later.
async fn guard(
    forge: &dyn RunForge,
    epic: &str,
    body: &str,
    key: &str,
    started: &str,
) -> Result<Result<(), String>, String> {
    let writer =
        blocks::read_block(body, "state").and_then(|content| blocks::read_writer(&content));
    let keys = keys_of(forge, epic).await?;
    Ok(match blocks::later_session(key, started, writer, &keys) {
        Some((later, time)) => Err(format!(
            "later session {later} started {time}: this session's state is behind it, so the epic is left as it is; end this session"
        )),
        None => Ok(()),
    })
}

/// The refusal after 5 tries of which at least one found the body changed.
pub const CHANGED_FIVE_TIMES: &str = "the epic's description changed between the read and the write, 5 times: the epic is left as it is; run it again";

/// The refusal after 5 tries whose writes each failed on a server error or
/// timeout and whose reads each found the body unchanged: the forge failing,
/// not another writer (#9322). `last` is the last try's failure.
#[must_use]
pub fn write_failed(last: &str) -> String {
    format!(
        "the epic's description could not be written: {} tries failed ({last}); the epic is left as it is; run it again",
        limits::EPIC_WRITE_TRIES
    )
}

/// Write the epic body under protocol 2 (rules 3 to 6): under the epic's
/// write lock, each try reads the epic, runs the later-session guard,
/// composes the body from that read, and writes it with the
/// compare-before-write. A body changed since the read is made again on a
/// new read, at most 5 reads; a write whose answer was lost is read back.
async fn write_locked(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    settings: &larch_core::implement_epic::settings::Settings,
    epic_closed: bool,
) -> Result<(Vec<String>, String, Vec<String>), String> {
    let epic = run.epic();
    let (key, started) = session_start(run)?;
    let locks = EpicLocks::new(
        &lock_dir(settings)?,
        forge.kind(),
        &epic_host(&epic)?,
        &epic,
    );
    let line = write_line("checkpoint", &epic, &key);
    super::moving::hold_epic(pace, &locks.write, &line, &epic, Some(run)).await?;
    let result = write_tries(forge, run, &epic, epic_closed, &key, &started).await;
    let result = match result.and_then(|written| published(run).map(|()| written)) {
        Ok((changes, notes, written)) => {
            let mut lines = vec![written.line(forge.kind())];
            lines.extend(clean_parts(forge, &epic, &written.body).await);
            Ok((changes, notes, lines))
        }
        Err(why) => Err(why),
    };
    unlock(&locks.write, &line);
    result
}

/// The body a protocol-2 checkpoint confirmed, and how far it is folded.
struct Written {
    body: String,
    fold: parts::Fold,
}

impl Written {
    /// `body <size>/<limit> <characters|bytes> fold <none|state|state+plan>`.
    fn line(&self, kind: larch_core::implement_epic::forge::ForgeKind) -> String {
        let (limit, unit) = parts::limit(kind);
        format!(
            "body {}/{limit} {unit} fold {}",
            parts::size(&self.body, kind),
            self.fold.as_str()
        )
    }
}

/// Give each part of `plan` its comment (rule 7, step 2): a listing of the
/// confirmed body `previous` (or one this checkpoint already posted) with
/// the same name, numbers and hash is kept; any other part is posted, then
/// read back by id and its hash checked. A failure leaves the body as it is
/// and what was posted unlisted, for the cleanup.
pub(super) async fn post_parts(
    forge: &dyn RunForge,
    epic: &str,
    plan: &FoldPlan,
    previous: &[Listing],
    posted: &mut Vec<Listing>,
) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    for part in plan.parts() {
        let same = |listing: &&Listing| {
            listing.name == part.name
                && listing.k == part.k
                && listing.n == part.n
                && listing.hash == part.hash
        };
        if let Some(kept) = previous.iter().chain(posted.iter()).find(same) {
            ids.push(kept.id.clone());
            continue;
        }
        let what = format!("part {} {}/{}", part.name, part.k, part.n);
        let id = forge.post_comment(epic, &part.text).await.map_err(|why| {
            format!("{what} could not be posted: {why}: the epic is left as it is")
        })?;
        let id = parts::comment_number(&id).ok_or_else(|| {
            format!("{what} was posted as `{id}`, no comment id: the epic is left as it is")
        })?;
        let back = forge
            .read_comment(epic, &id)
            .await
            .map_err(|why| format!("{what} in comment {id} could not be read back: {why}: the epic is left as it is"))?
            .and_then(|comment| parts::read_part(&comment.body));
        if back.is_none_or(|(name, k, n, payload)| {
            name != part.name
                || k != part.k
                || n != part.n
                || parts::payload_hash(&payload) != part.hash
        }) {
            return Err(format!(
                "{what} in comment {id} did not read back as posted: the epic is left as it is"
            ));
        }
        posted.push(part.listing(&id));
        ids.push(id);
    }
    Ok(ids)
}

/// Delete the part comments the confirmed `body` does not list (rule 8):
/// those that begin with a part first line and pass the per-session
/// comments' trust rule. A deletion that fails is a `part <id> left: <why>`
/// line, and the next checkpoint tries again.
pub(super) async fn clean_parts(forge: &dyn RunForge, epic: &str, body: &str) -> Vec<String> {
    let listed: Vec<String> = match parts::listings(body) {
        Ok(listed) => listed.into_iter().map(|listing| listing.id).collect(),
        Err(why) => return vec![format!("parts left: {why}")],
    };
    let mut comments = match forge.comments(epic).await {
        Ok(comments) => comments,
        Err(why) => return vec![format!("parts left: {why}")],
    };
    let number = |comment: &Comment| {
        parts::comment_number(&comment.id).unwrap_or_else(|| comment.id.clone())
    };
    let unlisted =
        |comment: &Comment| parts::is_part(&comment.body) && !listed.contains(&number(comment));
    if let Err(why) = check_writers(forge, epic, &mut comments, unlisted).await {
        return vec![format!("parts left: {why}")];
    }
    let mut lines = Vec::new();
    for comment in comments
        .iter()
        .filter(|comment| comment.trusted && unlisted(comment))
    {
        if let Err(why) = forge.delete_comment(epic, &comment.id).await {
            lines.push(format!("part {} left: {why}", number(comment)));
        }
    }
    lines
}

async fn write_tries(
    forge: &dyn RunForge,
    run: &Run,
    epic: &str,
    epic_closed: bool,
    key: &str,
    started: &str,
) -> Result<(Vec<String>, String, Written), String> {
    let writer = blocks::writer_line(key, started);
    // The settles whose rows left the list before the body is composed.
    let settles = settling(run)?.map_or_default(|(_, text)| text);
    let read = async || {
        forge
            .read_epic(epic)
            .await
            .map(|view| (view.body, view.open))
            .map_err(|error| error.to_string())
    };
    let (mut before, mut open) = read().await?;
    let mut posted = Vec::new();
    // Whether any try found the body changed, and the last write failure.
    let mut moved = false;
    let mut failed = String::new();
    for _ in 0..limits::EPIC_WRITE_TRIES {
        guard(forge, epic, &before, key, started)
            .await?
            .map_err(|why| revision::supersede(run, why))?;
        // Every checkpoint composes from the unfolded body, then folds.
        let unfolded = parts::unfold(forge, epic, &before).await?;
        // What this larch doesn't run at all is said first.
        blocks::read_state(&unfolded, &super::bindings::runs())?;
        revision::check(run, &unfolded)?;
        // Under protocol 2 a closed epic's run has ended, flag or not.
        let Composed {
            body: composed,
            whole,
            changes,
            notes,
        } = compose_body(forge, run, &unfolded, epic_closed || !open, Some(&writer)).await?;
        // Made public first: the parts' hashes and the body's size are those
        // of the text the forge keeps.
        let composed = blocks::public_body(&composed)?;
        let plan = parts::plan_fold(&composed, forge.kind())?;
        // Kept before anything of it is on the epic: a part holds state too.
        readers::publishing(run, &unfolded, &composed, &whole)?;
        let ids = post_parts(forge, epic, &plan, &parts::listings(&before)?, &mut posted).await?;
        let body = plan.render(&ids)?;
        let written = |body: String| Written {
            body,
            fold: plan.fold,
        };
        publishing(run, &settles, [&body, &composed])?;
        revision::writing(run, &composed)?;
        if body == before {
            keep_body(run, &composed)?;
            return Ok((changes, notes, written(body)));
        }
        match forge.write_epic_body(epic, &before, &body).await {
            Ok(()) => {
                keep_body(run, &composed)?;
                return Ok((changes, notes, written(body)));
            }
            Err(failure) if failure.kind == FailureKind::Conflict => {
                moved = true;
                (before, open) = read().await?;
            }
            Err(failure) if matches!(failure.kind, FailureKind::Timeout | FailureKind::Other) => {
                // The answer was lost: the body tells whether the write went
                // through; otherwise the try is made again on what is there.
                let (now, now_open) = read().await?;
                if now == body {
                    keep_body(run, &composed)?;
                    return Ok((changes, notes, written(body)));
                }
                moved |= now != before;
                failed = failure.to_string();
                (before, open) = (now, now_open);
            }
            Err(failure) => return Err(failure.to_string()),
        }
    }
    if moved {
        Err(CHANGED_FIVE_TIMES.to_owned())
    } else {
        Err(write_failed(&failed))
    }
}

/// A protocol-2 run's `epic.md`: the description its last confirmed body
/// write left (#9157), unfolded, so `show` reads the What of rows folded
/// into a part. A run with no `run.tsv` keeps none. The run's
/// `checkpointed` time is written only here, after the write is confirmed
/// (#9168).
fn keep_body(run: &Run, body: &str) -> Result<(), String> {
    if run.exists(RUN_TSV) {
        run.write("epic.md", body)?;
    }
    run.note_saved(body)?;
    readers::confirmed(run, body)?;
    revision::bind(run, body)?;
    run.write(
        "checkpointed",
        &format!("{}\n", larch_core::implement_epic::utc_now()),
    )?;
    Ok(())
}

/// Run one checkpoint (section 3, Checkpoints) on the wall clock, as version 58's tests
/// call it.
///
/// # Errors
/// As [`checkpoint_with`].
#[cfg(test)]
pub async fn checkpoint(
    forge: &dyn RunForge,
    run: &Run,
    transcripts: Option<&std::path::Path>,
    late: bool,
    epic_closed: bool,
) -> Result<Outcome, String> {
    checkpoint_with(
        forge,
        &Pace::real(),
        run,
        transcripts,
        late,
        epic_closed,
        None,
    )
    .await
}

/// Run one checkpoint (section 3, Checkpoints), waiting for the epic's write lock on
/// `pace` under protocol 2.
///
/// # Errors
/// Fails with nothing written when the epic cannot be read or the body
/// cannot be written.
pub async fn checkpoint_with(
    forge: &dyn RunForge,
    pace: &Pace,
    run: &Run,
    transcripts: Option<&std::path::Path>,
    late: bool,
    epic_closed: bool,
    note: Option<&str>,
) -> Result<Outcome, String> {
    if let Some(note) = note {
        check_note(note)?;
    }
    if late {
        return Err(
            "checkpoint --late is protocol 1's: record a session that ended without its last checkpoint with `larch implement-epic record-session`"
                .to_owned(),
        );
    }
    // The sync asks its questions after the body and the comments are written.
    question_reads(run)?;
    let settings = Run::settings()?;
    let epic = run.epic();
    let (_, key) = run.session();
    let mut counted = count_again(forge, &epic, run, &key).await?;
    counted.extend(carry_ended(forge, run).await?);
    // A record that can't name the session's copy is not published.
    let patch = super::moving::copy_of_checkpoint(&epic, run, &key)?;
    let told = (note, patch.as_deref());
    let (costs_text, price_lines, mut exit, loop_row) =
        costs(run, &settings, transcripts, told, pace.now_millis());
    // Read before the body is written, so a malformed ledger writes nothing.
    let mut readers = Readers::new(forge, &epic);
    let hidden = readers.hidden(&readers::named(run)?, Some(run)).await;
    let timeline_text = timeline(&mut readers, run, &hidden).await?;
    // One that can't be read refuses before the body is written.
    run.read_kept(PLAN_NOTE)?;
    let owed = super::landed::record_owed(forge, run).await?;
    let untold = owed_checks::tell(forge, run).await?;
    let done = instructions::unkept(run);
    let (changes, notes, written) = write_locked(forge, pace, run, &settings, epic_closed).await?;
    owed_checks::adopted(run)?;
    let mut lines = vec![format!("checkpoint {} {epic}", utc_now())];
    lines.extend(written);
    let kept = match done {
        Ok(done) => instructions::keep(run, pace, &done).await,
        Err(why) => Err(why),
    };
    lines.extend(
        kept.err()
            .map(|why| format!("entries unkept {}", one_line_of(&why))),
    );
    lines.extend(counted);
    lines.extend(owed);
    lines.extend(untold);
    lines.push(blocks::steps_line(&run.table()?));
    let rows = notes
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("plan-rows "))
        .unwrap_or("0")
        .to_owned();
    lines.push(plan_note(forge, run, &epic, &rows, &changes).await?);
    lines.extend(
        price_lines
            .iter()
            .filter(|line| line.starts_with("driver "))
            .cloned(),
    );
    let continued = notes.lines().next();
    lines.push(continued.unwrap_or("continuation none").to_owned());
    let comments = [
        ("timeline", timeline_text),
        (
            "anomalies",
            update_from(run, "anomalies.md")
                .map(|text| text.map(|text| shown(&hidden, withheld_words::anomalies, text))),
        ),
        (
            "costs",
            Ok(costs_text.map(|text| shown(&hidden, withheld_words::costs, text))),
        ),
    ];
    let posted = post_comments(forge, &epic, &key, comments, loop_row.as_ref()).await;
    lines.extend(posted.lines);
    if posted.has_costs {
        lines.extend(costs_kept(run, &key));
    }
    lines.extend(sync_children(forge, run).await?);
    for step in super::cleaning::with_clones(run, &run.table()?.steps) {
        let cleaned = if super::cleaning::is_settled(step.state) {
            // A clone a process still worked in at the step's `clean` is
            // retried here, and a dropped step's go here first.
            super::cleaning::clean_step(forge, run, &step.name, &[]).await?
        } else if step.kind == StepKind::Issue {
            super::cleaning::free_ended(run, &step.name)?
        } else {
            continue;
        };
        if cleaned.len() > 1 {
            lines.extend(cleaned);
        }
    }
    lines.extend(
        price_lines
            .into_iter()
            .filter(|line| !line.starts_with("driver ")),
    );
    lines.push(waiting::waitlist_line(&run.waiting()?));
    lines.extend(super::recording::unrecorded_lines(run, &run.table()?));
    if exit == 0 && run.exists("tripped") {
        exit = EXIT_TRIPWIRE;
    }
    Ok(Outcome::with_code(lines, exit))
}

/// What became of the checkpoint's comments.
#[derive(Default)]
struct Posted {
    /// A line for each refusal.
    lines: Vec<String>,
    /// Whether the session's costs were written.
    has_costs: bool,
}

/// Write the checkpoint's comments, leaving each one with no update as it is
/// and retiring one whose update is empty. The loop driver's
/// cut is recorded once the costs comment is written.
async fn post_comments(
    forge: &dyn RunForge,
    epic: &str,
    key: &str,
    comments: [(&str, Update); 3],
    loop_row: Option<&LoopRow>,
) -> Posted {
    let mut posted = Posted::default();
    for (name, update) in comments {
        let written = match update {
            Ok(None) => continue,
            Ok(Some(content)) => write_comments(forge, epic, name, key, &content).await,
            Err(why) => Err(why),
        };
        match written {
            Err(why) => posted.lines.push(format!("comment {name} refused {why}")),
            Ok(()) if name == "costs" => {
                posted.has_costs = true;
                if let Some(Err(why)) = loop_row.map(LoopRow::record) {
                    posted.lines.push(format!("{DRIVER_TSV} refused {why}"));
                }
            }
            Ok(()) => {}
        }
    }
    posted
}

/// Keep that the session's last costs are on record now that it ends, and else that they
/// are still to come: a line when that fails.
fn costs_kept(run: &Run, key: &str) -> Option<String> {
    let ended = loop_dir(run).filter(|_| run.exists(ENDING));
    let kept = ended.map_or_else(|| open_costs::begin(run), |dir| open_costs::end(&dir, key));
    (kept.err()).map(|why| format!("comment costs unnoted {}", one_line_of(&why)))
}

/// The changes of the plan that no comment tells yet.
const PLAN_NOTE: &str = "plan-note.md";

/// Add `line` to the queue at `path`, which can't be read. Only a regular file
/// is opened: a named pipe would wait for a reader.
pub(super) fn queue_behind(path: &std::path::Path, line: &str) -> std::io::Result<()> {
    if !std::fs::symlink_metadata(path)?.is_file() {
        return Err(std::io::Error::other("no regular file"));
    }
    append_in_place(path, line.as_bytes())
}

/// How a comment about the plan begins.
const PLAN_CHANGED: &str = "The /implement-epic plan changed:\n\n";

/// The end of `queued` that no comment on `epic` tells: a comment whose answer
/// was lost may be there, and what was queued behind it since is not in it.
async fn untold(forge: &dyn RunForge, epic: &str, queued: &str) -> Result<String, String> {
    let account = (forge.current_user().await).map_err(|error| error.to_string())?;
    let comments = (forge.comments(epic).await).map_err(|error| error.to_string())?;
    let is_told = |lines: &str| {
        let body = format!("{PLAN_CHANGED}{lines}");
        (comments.iter())
            .any(|own| own.author == account.login && is_public_comment_of(&own.body, &body))
    };
    let mut ends = queued.match_indices('\n').map(|(at, _)| at + 1);
    let told = ends.rfind(|end| is_told(&queued[..*end]));
    Ok(queued[told.unwrap_or(0)..].to_owned())
}

/// Post what changed in the plan, after what is queued in [`PLAN_NOTE`].
async fn plan_note(
    forge: &dyn RunForge,
    run: &Run,
    epic: &str,
    rows: &str,
    changes: &[String],
) -> Result<String, String> {
    let mut line = String::new();
    if !changes.is_empty() {
        let _ = writeln!(line, "- {}: {}", utc_now(), changes.join("; "));
    }
    let path = run.dir.join(PLAN_NOTE);
    let queued = match run.read_kept(PLAN_NOTE) {
        Ok(queued) => queued,
        // The epic has these changes already, so no later checkpoint sees them.
        Err(why) => {
            queue_behind(&path, &line).map_err(|error| format!("{why}; {error}"))?;
            return Ok(format!("plan {rows} unnoted {why}"));
        }
    };
    let queued = if queued.is_empty() {
        queued
    } else {
        match untold(forge, epic, &queued).await {
            Ok(untold) => untold,
            Err(why) => {
                run.write(PLAN_NOTE, &(queued + &line))?;
                return Ok(format!("plan {rows} unnoted {why}"));
            }
        }
    };
    let note = queued + &line;
    if note.is_empty() {
        let _ = std::fs::remove_file(&path);
        return Ok(format!("plan {rows} unchanged"));
    }
    let body = format!("{PLAN_CHANGED}{note}");
    match forge.post_comment(epic, &body).await {
        Ok(_) => {
            let _ = std::fs::remove_file(&path);
            Ok(format!("plan {rows} noted"))
        }
        Err(why) => {
            run.write(PLAN_NOTE, &note)?;
            Ok(format!("plan {rows} unnoted {why}"))
        }
    }
}

pub fn checkpoint_verb(args: &CheckpointArgs) -> Verb {
    let run = Run::open(&args.run)?;
    run.protocol()?;
    // Every checkpoint puts back what a killed or failed lift left (#9200).
    let restored = super::approvals::restore_lines();
    let kept = keep_restoration(&run, &restored);
    if let Err(why) = kept {
        return with_restored(Err(why), restored);
    }
    let outcome = with_forge(&run.epic(), async |forge, pace| {
        checkpoint_with(
            forge,
            pace,
            &run,
            args.transcripts.as_deref(),
            args.late,
            args.epic_closed,
            args.note.as_deref(),
        )
        .await
    });
    with_restored(outcome, restored)
}

/// Sync the epic's child issues (section 3, Child issue sync).
///
/// # Errors
/// Fails on a forge error reading the children.
pub async fn sync_children(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    let epic = run.epic();
    let table = run.table()?;
    // A question is asked after the forge writes repairs.
    question_reads(run)?;
    let children: Vec<Child> = forge
        .epic_children(&epic)
        .await
        .map_err(|error| error.to_string())?
        .iter()
        .map(Child::from)
        .collect();
    let plan = sync::plan(&table, &children, &run.found()?, &run.moved()?);
    let mut lines = Vec::new();
    for (step, issue, status) in &plan.repairs {
        match forge.set_status(issue, *status).await {
            Ok(()) => lines.push(format!("repaired {step} {issue} {}", status.as_str())),
            Err(why) => lines.push(format!("differs {step} {issue} not repaired: {why}")),
        }
    }
    for (step, issue, state) in &plan.closed_early {
        let closer = forge
            .closed_by(issue)
            .await
            .map_err(|error| error.to_string())?;
        if let Some(row) = table.get(step) {
            let change = match &closer {
                Some(Closer::Change(pr)) => Some(pr.as_str()),
                _ => None,
            };
            let own = match change {
                Some(pr) => own_change(forge, row, pr).await,
                None => false,
            };
            if sync::left_closed(*state, closer.as_ref(), own, under_way(run, step)?) {
                lines.push(sync::left_closed_line(
                    step,
                    issue,
                    change.unwrap_or("-"),
                    *state,
                ));
                continue;
            }
        }
        lines.push(format!("differs {step} {issue} closed, step is {state}"));
        match closer {
            Some(Closer::Change(pr)) => {
                let text = format!(
                    "Reopened: {pr} closed this issue through a closing keyword, but step `{step}` of the epic is {state}."
                );
                post_comment_once(forge, issue, &text).await?;
                let wanted = larch_core::implement_epic::ops::shared_status(&table, issue);
                forge
                    .set_status(issue, wanted)
                    .await
                    .map_err(|error| error.to_string())?;
                lines.push(format!("repaired {step} {issue} {}", wanted.as_str()));
            }
            _ => question(run, step, &sync::closed_early_question(issue, step, *state))?,
        }
    }
    adopt_all(forge, run, &table, &plan.adopt, &mut lines).await?;
    lines.extend(
        plan.unadopted
            .iter()
            .map(|issue| format!("unadopted {issue} child limit")),
    );
    lines.extend(
        plan.nostep
            .iter()
            .map(|(issue, status)| format!("nostep {issue} {status}")),
    );
    lines.push(plan.children.line());
    Ok(lines)
}

/// Make each of `adopt` a child of the epic, adding the sync's lines. An
/// issue the epic's marker comment records as no child is not tried again
/// (#9356); the comments are read only when there is an add to try, and a
/// failed read tries every add. A child-limit or another-parent refusal is
/// marked once and asks nothing, and one the forge fails to mark is tried
/// again at the next sync; any other refusal asks.
///
/// # Errors
/// Fails when the found rows or a question can't be written.
async fn adopt_all(
    forge: &dyn RunForge,
    run: &Run,
    table: &StateTable,
    adopt: &[String],
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let epic = run.epic();
    let marked = if adopt.is_empty() {
        BTreeMap::new()
    } else {
        unadopted_marks(forge, &epic).await.unwrap_or_default()
    };
    for issue in adopt {
        if let Some(why) = marked.get(issue) {
            lines.push(format!("unadopted {issue} {}", why.as_str()));
            continue;
        }
        match forge.add_child(&epic, issue).await {
            Ok(()) => lines.push(format!("adopted {issue}")),
            Err(why) => {
                let step = table
                    .sharing(issue)
                    .first()
                    .map_or_else(|| "-".to_owned(), |step| step.name.clone());
                if let Some(not_child) = NotChild::of(why.kind) {
                    let unmarked = unadopt(forge, run, &epic, issue, not_child).await?;
                    lines.push(not_adopted_line(&step, issue, not_child, unmarked));
                    continue;
                }
                lines.push(format!("differs {step} {issue} not adopted: {why}"));
                question(run, &step, &format!("{issue}{NOT_ADOPTED}{why}"))?;
            }
        }
    }
    Ok(())
}

const NOT_ADOPTED: &str = " could not be adopted: ";

/// Whether the question `why` is about an issue that couldn't be made a child.
pub(super) fn asks_of_adoption(why: &str) -> bool {
    let issue = why.split_once(NOT_ADOPTED).map(|(issue, _)| issue);
    issue.is_some_and(larch_core::implement_epic::table::is_issue_ref)
}

/// The line of `issue`, which the forge will not make a child (`why`), and
/// why the epic was not marked, if it was not.
pub(super) fn not_adopted_line(
    step: &str,
    issue: &str,
    why: NotChild,
    unmarked: Option<String>,
) -> String {
    let line = format!("differs {step} {issue} not adopted: {}", why.as_str());
    match unmarked {
        Some(error) => format!("{line}; not marked: {error}"),
        None => line,
    }
}

/// Whether `closer`, the change that closed an issue, is one of `step`'s PRs
/// and merged: the closer is the PR's reference, its page, or its global id.
/// A PR the forge can't read is not the closer.
async fn own_change(forge: &dyn RunForge, step: &Step, closer: &str) -> bool {
    for pr in &step.mr {
        if let Ok(change) = forge.read_change(pr).await
            && change.state == ChangeState::Merged
            && (change.reference == closer
                || change.url == closer
                || change.global_id.as_deref() == Some(closer))
        {
            return true;
        }
    }
    false
}

/// Whether `step`'s owner or a landing of it is under way: the step is on
/// the run's `running` list, or a live process holds the step's
/// `landing.lock` or a project's landing lock naming the step of this epic.
pub(super) fn under_way(run: &Run, step: &str) -> Result<bool, String> {
    if run.lists()?.running.iter().any(|name| name == step) {
        return Ok(true);
    }
    let epic = run.epic();
    let ours = |path: &std::path::Path| {
        let line = std::fs::read_to_string(path).unwrap_or_default();
        Holder::of_lock_line(&line).is_some_and(|holder| holder.step == step && holder.epic == epic)
            && held(&line)
    };
    if ours(&run.dir.join("steps").join(step).join("landing.lock")) {
        return Ok(true);
    }
    let dir = lock_dir(&Run::settings()?)?;
    Ok(std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_name().to_string_lossy().ends_with(".lock") && ours(&entry.path())
        })
    }))
}

/// Whether a comment of the run's account on `target` carries `marker` as
/// one of its lines.
///
/// # Errors
/// Fails on a forge error reading the account or the comments.
pub(super) async fn marked_by_run(
    forge: &dyn RunForge,
    target: &str,
    marker: &str,
) -> Result<bool, larch_core::implement_epic::forge::Failure> {
    let account = forge.current_user().await?;
    Ok(forge.comments(target).await?.iter().any(|comment| {
        comment.author == account.login && comment.body.lines().any(|line| line == marker)
    }))
}

/// The issues the run's account marked on `epic` as no child, each with
/// why ([`sync::unadopted_mark`]).
///
/// # Errors
/// Fails on a forge error reading the account or the comments.
pub(super) async fn unadopted_marks(
    forge: &dyn RunForge,
    epic: &str,
) -> Result<BTreeMap<String, NotChild>, larch_core::implement_epic::forge::Failure> {
    let account = forge.current_user().await?;
    Ok(forge
        .comments(epic)
        .await?
        .iter()
        .filter(|comment| comment.author == account.login)
        .filter_map(|comment| sync::unadopted_mark(&comment.body))
        .collect())
}

/// Record that the forge will not make `issue` a child (`why`), and say so
/// once on the epic, so no later sync tries the add again (#9356). A found
/// row refused for the child limit also gets `adopt` `no: child limit`.
/// The comment goes first. A forge error reading the epic's comments or
/// posting the mark is returned, not raised: nothing is recorded, and the
/// next sync tries the add, and the mark, again.
///
/// # Errors
/// Fails when the found rows can't be read or saved.
pub(super) async fn unadopt(
    forge: &dyn RunForge,
    run: &Run,
    epic: &str,
    issue: &str,
    why: NotChild,
) -> Result<Option<String>, String> {
    let mut found = run.found()?;
    let is_found = found.iter().any(|row| row.issue == issue);
    let posted = match marked_by_run(forge, epic, &sync::unadopted_marker(issue)).await {
        Ok(posted) => posted,
        Err(error) => return Ok(Some(error.to_string())),
    };
    if !posted
        && let Err(error) = forge
            .post_comment(epic, &sync::unadopted_comment(issue, why, is_found))
            .await
    {
        return Ok(Some(error.to_string()));
    }
    if why != NotChild::ChildLimit || !is_found {
        return Ok(None);
    }
    for row in found.iter_mut().filter(|row| row.issue == issue) {
        row.child_limit = true;
    }
    run.save_found(&found).map(|()| None)
}

/// Reopen the issue of `step`, which a person or a push closed while the
/// step was unfinished, on the operator's word.
///
/// # Errors
/// Refuses a step with no issue or one whose closed issue is what it wants,
/// and fails on a forge error.
pub async fn reopen_issue(forge: &dyn RunForge, run: &Run, step: &str) -> Verb {
    let table = run.table()?;
    let row = table
        .get(step)
        .ok_or_else(|| format!("`{step}` is not a step"))?;
    let issue = row
        .issue
        .clone()
        .ok_or_else(|| format!("`{step}` has no issue"))?;
    if row.state.is_landed() || row.state.is_finished() {
        return Err(format!(
            "`{step}` is {}: its issue closed is what it wants",
            row.state
        ));
    }
    if forge
        .read_issue(&issue)
        .await
        .map_err(|error| error.to_string())?
        .open
    {
        // An earlier call may have opened it and stopped before the question.
        settle_reopened(run, &table, &issue, step).await?;
        return Ok(Outcome::ok(vec![format!("open {issue}")]));
    }
    let login = match forge
        .closed_by(&issue)
        .await
        .map_err(|error| error.to_string())?
    {
        Some(Closer::Other(Some(login))) => login,
        _ => "-".to_owned(),
    };
    let text = format!(
        "Reopened on the operator's word: step {step} of the epic is {}; it was closed by {login}.",
        row.state
    );
    // Read before the comment, so a list that can't be read writes nothing.
    question_reads(run)?;
    parked(run)?;
    post_comment_once(forge, &issue, &text).await?;
    let wanted = shared_status(&table, &issue);
    forge
        .set_status(&issue, wanted)
        .await
        .map_err(|error| error.to_string())?;
    settle_reopened(run, &table, &issue, step).await?;
    Ok(Outcome::ok(vec![
        format!("reopened {issue} {login}"),
        format!("status {issue} {}", wanted.as_str()),
    ]))
}

/// Settle the question why the open `issue` of `step` was closed, if one waits.
async fn settle_reopened(
    run: &Run,
    table: &StateTable,
    issue: &str,
    step: &str,
) -> Result<(), String> {
    let _ledger = hold_run_ledger(run).await?;
    let _lock = super::recording::StateLock::take(run, step)?;
    let mut rows = run.waiting()?;
    let mut parked = parked(run)?;
    let asked = rows
        .iter()
        .find(|row| {
            row.kind == WaitingKind::Question
                && sync::is_closed_early_question(&row.why, issue, step)
        })
        .cloned();
    if let Some(row) = asked {
        // Its answer, if any, goes to no later session.
        consume(run, &row)?;
        let reference = row.reference;
        let has = |step: &str| table.get(step).is_some();
        let (row, logs) =
            waiting::settle_recorded(&mut rows, &reference, Some("reopened"), &utc_now(), &has)?;
        run.save_waiting(&rows)?;
        for log in &logs {
            run.log(&log.step, &log.line)?;
        }
        park(run, &mut parked, &row.holds)?;
    }
    Ok(())
}

pub fn reopen(args: &ReopenArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let step = args.person.as_deref().ok_or_else(|| {
        "reopen needs --person <step>: under protocol 2 the checkpoint's sync leaves a step's own close by its PR closed and reopens any other PR's close, and a person's close needs the operator's word".to_owned()
    })?;
    with_forge(&run.epic(), async |forge, _| {
        reopen_issue(forge, &run, step).await
    })
}

fn question(run: &Run, step: &str, why: &str) -> Result<(), String> {
    let holds = if step == "-" {
        Vec::new()
    } else {
        vec![step.to_owned()]
    };
    // The step that was given up over it is held until the issue is open again.
    if sync::is_any_closed_early_question(why)
        && super::deciding_alone::given_up(run)?
            .iter()
            .any(|(of, _)| of == step)
    {
        return Ok(());
    }
    super::waitlist::ask_once(run, &holds, why).map(drop)
}

pub fn sync_verb(args: &RunArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _| {
        Ok(Outcome::ok(sync_children(forge, &run).await?))
    })
}

/// Ask the forge which waiting rows are settled (section 3, The waiting list).
///
/// # Errors
/// Fails on a forge error.
pub async fn check_waiting(forge: &dyn RunForge, run: &Run) -> Result<Vec<String>, String> {
    super::waitlist::check(forge, run).await
}

pub fn waiting_check(args: &RunArgs) -> Verb {
    let run = Run::open(&args.run)?;
    with_forge(&run.epic(), async |forge, _| {
        Ok(Outcome::ok(check_waiting(forge, &run).await?))
    })
}

/// Finish the epic (section 1, The session agent, `done`): close it only when every step is
/// done or dropped, every child is closed, and the waiting list is empty;
/// then write the summary with its header.
///
/// # Errors
/// Fails on a forge or file error.
pub async fn finish_epic(
    forge: &dyn RunForge,
    run: &Run,
    summary: &str,
) -> Result<Outcome, String> {
    let epic = run.epic();
    let table = run.table()?;
    let (view, children) = epic_and_children(forge, &epic).await?;
    let mut lines = Vec::new();
    let summary = unreviewed::reported(&table, &blocks::summary_text(summary)?);
    let summary = owed_check::reported(&table, &summary);
    let summary = super::session_requests::reported(run, summary)?;
    let open = open_work(run, &table, &children)?;
    if !open.is_empty() {
        return Ok(Outcome::with_code(open, 1));
    }
    let summary = with_held_time(forge, run, &summary).await?;
    if view.open {
        forge
            .close_epic(&epic)
            .await
            .map_err(|error| error.to_string())?;
        lines.push(format!("closed {epic}"));
    } else {
        lines.push(format!("already-closed {epic}"));
    }
    summarize_two(forge, run, &view, &children, &summary, lines).await
}

/// `summary` with how long the epic's `Parallel:` lines held ready steps back,
/// over the timelines of its sessions and this one's logs (#10466).
async fn with_held_time(forge: &dyn RunForge, run: &Run, summary: &str) -> Result<String, String> {
    let (sessions, whole) = timelines(forge, run).await?;
    Ok(capped::reported(&sessions, whole, summary))
}

/// The entries of this session's logs and of the other sessions' timelines, and
/// whether each timeline could be read.
pub(super) async fn timelines(
    forge: &dyn RunForge,
    run: &Run,
) -> Result<(Vec<Vec<Entry>>, bool), String> {
    let comments = session_comments(forge, &run.epic()).await?;
    let gathered = gather(&comments);
    let (own, _) = session_start(run)?;
    let mut sessions = vec![parse_timeline(&step_logs(run)).0];
    for (key, blocks) in &gathered.sessions {
        if let Some(timeline) = blocks.get("timeline").filter(|_| *key != own) {
            sessions.push(parse_timeline(&timeline.text).0);
        }
    }
    let whole = !gathered
        .faults
        .iter()
        .any(|fault| fault.block == "timeline" && fault.unreadable);
    Ok((sessions, whole))
}

/// Protocol 2's open work, one line each: unfinished steps, owed checks of the
/// default branch's CI, open children, and waiting rows.
pub(super) fn open_work(
    run: &Run,
    table: &StateTable,
    children: &[larch_core::implement_epic::forge::Issue],
) -> Result<Vec<String>, String> {
    let mut open: Vec<String> = table
        .steps
        .iter()
        .filter(|step| !step.state.is_finished())
        .map(|step| format!("open step {} {}", step.name, step.state))
        .collect();
    open.extend(owed_checks::open_lines(run, table)?);
    open.extend(children.iter().filter(|child| child.open).map(|child| {
        format!(
            "open child {} {}",
            child.reference,
            Child::from(child).open_word()
        )
    }));
    open.extend(run.waiting()?.iter().map(|row| {
        let holds = if row.holds.is_empty() {
            "-".to_owned()
        } else {
            row.holds.join(",")
        };
        format!("open waiting {} {} {holds}", row.kind, row.reference)
    }));
    Ok(open)
}

/// The web URL of the forge's host the epic lives on: GitLab's up to its
/// `/groups/`, else the URL's scheme and host.
pub(super) fn web_host(kind: ForgeKind, url: &str) -> String {
    if kind == ForgeKind::GitLab
        && let Some((host, _)) = url.split_once("/groups/")
    {
        return host.to_owned();
    }
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = rest.split('/').next().unwrap_or(rest);
    let scheme = url.split_once("://").map_or("https", |(scheme, _)| scheme);
    format!("{scheme}://{host}")
}

/// Protocol 2's done summary (#9156).
async fn summarize_two(
    forge: &dyn RunForge,
    run: &Run,
    view: &EpicView,
    children: &[larch_core::implement_epic::forge::Issue],
    summary: &str,
    mut lines: Vec<String>,
) -> Verb {
    let affected = affected(forge, run, view, children).await?;
    let text = affected.summary(view, children.len(), summary);
    run.write("summary.md", &text)?;
    lines.push(format!("summary {}", run.dir.join("summary.md").display()));
    Ok(Outcome::ok(lines))
}

/// What the done summary's header names beside the epic, as URLs.
pub(super) struct Affected {
    repos: Vec<String>,
    not_children: Vec<String>,
}

impl Affected {
    /// The done summary of the epic `view` with so many `children`.
    pub(super) fn summary(&self, view: &EpicView, children: usize, text: &str) -> String {
        let (repos, others) = (&self.repos, &self.not_children);
        blocks::summary_two(&view.url, &view.title, children, repos, others, text)
    }
}

/// Every repository with a child issue
/// or with a PR of a `merged` or `done` step, and the found and plan issues
/// the forge refused to make children for its child limit that are still
/// no child (#9356).
pub(super) async fn affected(
    forge: &dyn RunForge,
    run: &Run,
    view: &EpicView,
    children: &[larch_core::implement_epic::forge::Issue],
) -> Result<Affected, String> {
    let host = web_host(forge.kind(), &view.url);
    let table = run.table()?;
    let prs = table
        .steps
        .iter()
        .filter(|step| step.state.is_landed())
        .flat_map(|step| &step.mr);
    let mut repos: Vec<String> = children
        .iter()
        .map(|child| &child.reference)
        .chain(prs)
        .filter_map(|reference| project_of(reference))
        .map(|project| format!("{host}/{project}"))
        .collect();
    repos.sort();
    repos.dedup();
    let marks = unadopted_marks(forge, &run.epic())
        .await
        .map_err(|error| error.to_string())?;
    let mut limited: Vec<String> = run
        .found()?
        .into_iter()
        .filter(|row| row.child_limit)
        .map(|row| row.issue)
        .collect();
    for (issue, why) in marks {
        if why == NotChild::ChildLimit && !limited.contains(&issue) {
            limited.push(issue);
        }
    }
    limited.retain(|issue| !children.iter().any(|child| &child.reference == issue));
    let mut not_children = Vec::new();
    for reference in &limited {
        let issue = forge
            .read_issue(reference)
            .await
            .map_err(|error| error.to_string())?;
        not_children.push(issue.url);
    }
    Ok(Affected {
        repos,
        not_children,
    })
}

pub fn finish(args: &FileArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let phases = protocol::keeps_phases(run.protocol()?);
    // A missing, empty or header-only file is refused before any forge call
    // (#9156).
    let summary = super::read_optional_file(&args.file)?;
    blocks::summary_text(&summary)?;
    with_forge(&run.epic(), async |forge, _| {
        if phases {
            let said = blocks::summary_text(&summary)?;
            return closing::finish(forge, &run, &said, |gone| closing::reviewed(&run, gone)).await;
        }
        finish_epic(forge, &run, &summary).await
    })
}
