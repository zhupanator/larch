//! The driver of an epic's final review (#9563), between the session's requests
//! and the review's engine: what it is asked, `grand-turn`, by which it answers,
//! and `grand-review`, the job that takes a round as far as it goes.
//!
//! A work that needs a judgment keeps a [`Standing`] beside the driver's
//! requests, in a folder that all sessions of the loop share. The session
//! command asks the driver for what is open there. The driver writes answers
//! alone: every batch, count and hand-back is computed.

use super::{
    GrandReviewArgs, GrandTurnArgs, Outcome, Run, Verb,
    account::EpicAccount,
    admission::Places,
    all_file_names,
    binding::{Pace, with_forge},
    bindings,
    clone::Git,
    epic_snapshot::{self, TREES},
    grand_findings, one_owner, progress, read_file, read_optional_file, relocating,
    repair_children::{self, Next, Reviewed},
    review_cli::{
        call_environment,
        launching::{Launching, stoppable},
    },
    review_first::child_panel::called_as,
    reviewers::setups_bound,
    session_requests::requests_of,
    step_log,
    watching::price_now,
    write_atomic,
};
use crate::{
    review_engine_commands::{
        driving::Ledger,
        grand::{Calls, Discovered, Discovering, Held, Question, Review, Stand},
        keeping::{Keeper, REVIEWS},
        sorting::Begin,
    },
    run_and_debug_commands::review::held_in_turn,
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    implement_epic::{
        cost::prices::PriceTable,
        grand_driver::{Asked, Assignment, Handback, Standing, answered_line, asked_in, due, key},
        grand_review::Findings,
        phases::{Phase, Position},
        records::parse_costs,
        requests::{Back, Channel, Due, Request},
        settings::{Settings, cli_limits, probe_limits},
        timeline, utc_now,
    },
    read_optional_text,
    review_engine::{
        call::CallId,
        conversation::Launched,
        panel::Panel,
        subject::{Digest, LIMIT, Unit},
    },
};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// The file that answers a request: a line for each question that was answered.
pub(super) const ANSWERED: &str = "answered.tsv";
const STAND: &str = "stand-";
const JSON: &str = ".json";
/// The question which findings one child repairs.
const REPAIRS: &str = "repairs";
/// The launches that count as failed, whose end nobody knows.
const LOST: &str = "lost.json";
const HANDBACK: &str = "handback-";
/// How long the job asks again whether the forge made an issue, and how often.
const PENDING_SECONDS: i64 = 15 * 60;
const EVERY_SECONDS: u64 = 60;

fn unread(path: &Path, why: &dyn std::fmt::Display) -> String {
    format!("{}: {why}", path.display())
}

/// Where the driver of `cycle` works. All sessions of the loop share it.
pub(super) fn dir(run: &Run, cycle: u8) -> PathBuf {
    epic_snapshot::cycle_dir(run, cycle).join("driver")
}

/// The folder of each cycle that has had a driver, by its key, in order.
pub(super) fn dirs(run: &Run) -> Vec<(String, PathBuf)> {
    let all = (1..=LIMIT).map(|cycle| (key(cycle), dir(run, cycle)));
    all.filter(|(_, dir)| dir.is_dir()).collect()
}

/// Where the epic is while its review needs a driver, `None` at other times.
///
/// # Errors
/// As [`progress::of_run`].
pub(super) fn position(run: &Run) -> Result<Option<Position>, String> {
    use Phase::{GrandReview, Repairs, Resolution};
    let at = progress::of_run(run)?.map(|progress| progress.position);
    Ok(at.filter(|at| matches!(at.phase, GrandReview | Repairs | Resolution)))
}

/// The work that searches and settles `round`.
pub(super) fn round_work(round: u8) -> String {
    format!("round-{round}")
}

pub(super) fn stand_file(of: &str) -> String {
    format!("{STAND}{of}{JSON}")
}

/// Where the work `of` stands.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn standing(dir: &Path, of: &str) -> Result<Option<Standing>, String> {
    let path = dir.join(stand_file(of));
    let text = read_optional_text(&path)?;
    text.map(|text| Standing::parse(&text).map_err(|why| unread(&path, &why)))
        .transpose()
}

/// Keep where the work `of` stands: the session command asks the driver what is
/// open in it. The lines for the session stay from one to the next.
///
/// # Errors
/// Names a record that can't be read or written.
pub(super) fn keep(dir: &Path, of: &str, mut now: Standing) -> Result<(), String> {
    let mut lines = standing(dir, of)?.map_or_else(Vec::new, |before| before.lines);
    for line in std::mem::take(&mut now.lines) {
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    now.lines = lines;
    write_atomic(&dir.join(stand_file(of)), &now.render()?)
}

/// The question `name` whose text is `file`.
///
/// # Errors
/// Names a file that can't be read.
pub(super) fn asked(name: &str, file: &Path) -> Result<Asked, String> {
    Ok(Asked {
        name: name.to_owned(),
        file: file.display().to_string(),
        text: Digest::of(&read_file(file)?),
    })
}

fn questions(all: &[Question]) -> Result<Vec<Asked>, String> {
    all.iter().map(|one| asked(&one.name, &one.file)).collect()
}

fn answered(dir: &Path) -> Result<BTreeSet<String>, String> {
    let text = read_optional_file(&dir.join(ANSWERED))?;
    Ok(text.lines().map(str::to_owned).collect())
}

/// What the driver owes to the works in `dir`, in their order.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn open(dir: &Path) -> Result<Vec<Due>, String> {
    let names = match all_file_names(dir) {
        Ok(names) => names,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(unread(dir, &error)),
    };
    let of = |name: &String| Some(name.strip_prefix(STAND)?.strip_suffix(JSON)?.to_owned());
    let mut works: Vec<String> = names.iter().filter_map(of).collect();
    works.sort();
    let done = answered(dir)?;
    let mut all = Vec::new();
    for of in works {
        let questions = standing(dir, &of)?.map_or_else(Vec::new, |it| it.questions);
        let open = questions.iter();
        let open = open.filter(|it| !done.contains(&answered_line(&of, it)));
        all.extend(open.map(|it| due(&of, it)));
    }
    Ok(all)
}

/// What became of `request`: it is answered once nothing that it asked is open.
///
/// # Errors
/// As [`open`].
pub(super) fn back(dir: &Path, request: &Request) -> Result<Back, String> {
    let open = open(dir)?;
    Ok(if request.due.iter().any(|due| open.contains(due)) {
        Back::Nothing
    } else {
        Back::Read
    })
}

/// A line in the driver's own log.
///
/// # Errors
/// Names the file that could not be written.
pub(super) fn log(dir: &Path, text: &str) -> Result<(), String> {
    let path = dir.join("log.md");
    let (mut file, _held) = step_log::open(&path)?;
    writeln!(file, "{}", timeline::line(&utc_now(), "note", text))
        .map_err(|error| unread(&path, &error))
}

/// Let `act` have the review of `round` in `cycle`.
///
/// # Errors
/// A cycle without a whole snapshot, and what `act` refuses.
fn with_review<T>(
    run: &Run,
    (cycle, round): (u8, u8),
    act: impl FnOnce(&Review<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let (snapshot, id) = epic_snapshot::of_cycle(run, cycle)?.ok_or_else(|| no_snapshot(cycle))?;
    let folder = epic_snapshot::folder(run);
    let (root, epic) = (folder.join(REVIEWS), run.epic());
    act(&Review {
        folder: &folder,
        snapshot: &snapshot,
        id: &id,
        round,
        keeper: &Keeper {
            root: &root,
            subject: &epic,
            unit: &Unit::Epic { cycle },
        },
        panel: &Panel::shipped()?,
        moves: &relocating::moves(run)?,
    })
}

fn no_snapshot(cycle: u8) -> String {
    format!("cycle {cycle} has no complete snapshot: run `epic-snapshot --cycle {cycle}` first")
}

// ---- the driver's turn -------------------------------------------------

/// `grand-turn`: the driver's side of its requests.
///
/// # Errors
/// Refuses an epic without a review under way and, in words for the driver, an
/// answer that can't be taken.
pub fn turn(args: &GrandTurnArgs) -> Verb {
    turn_at(args, &Pace::real(), &Run::settings()?)
}

pub(super) fn turn_at(args: &GrandTurnArgs, pace: &Pace, settings: &Settings) -> Verb {
    let run = Run::open(&args.run)?;
    let at = position(&run)?.ok_or("the epic has no review under way")?;
    let dir = dir(&run, at.cycle);
    if let (Some(name), Some(file)) = (&args.answer, &args.file) {
        take(&run, at.cycle, name, &read_file(file)?)?;
    }
    let began = pace.now();
    loop {
        let requests = requests_of(&dir)?;
        let given = requests.last();
        let given = given.filter(|last| last.is_open() && last.given.is_some());
        let open = open(&dir)?;
        if let Some(request) = given.filter(|_| !open.is_empty()) {
            one_owner::acts(&dir)?;
            let mut lines = vec![format!("request {}", request.name())];
            lines.extend(
                open.iter()
                    .filter_map(asked_in)
                    .map(|(of, asked)| format!("ask {of}/{} {}", asked.name, asked.file)),
            );
            return Ok(Outcome::ok(lines));
        }
        let over = || one_owner::session_over(&run, &requests);
        let of = (&run, dir.as_path(), key(at.cycle));
        if let Some(said) = one_owner::idle(of, &requests, over, (began, pace, settings))? {
            return Ok(said);
        }
    }
}

/// Take the driver's answer to the question `name`, `<work>/<question>`.
///
/// # Errors
/// Its fault, in words for the driver. It is still asked then.
fn take(run: &Run, cycle: u8, name: &str, answer: &str) -> Result<(), String> {
    let dir = dir(run, cycle);
    let open = open(&dir)?;
    let mut open = open.iter().filter_map(asked_in);
    let (of, asked) = open
        .find(|(of, asked)| format!("{of}/{}", asked.name) == name)
        .ok_or_else(|| format!("`{name}` is not asked, or is answered already"))?;
    match of.strip_prefix("round-").and_then(|it| it.parse().ok()) {
        Some(round) if asked.name == REPAIRS => {
            let lines = with_review(run, (cycle, round), |review| grouped(run, review, answer))?;
            keep(
                &dir,
                of,
                Standing::asking(vec![asked.clone()]).telling(lines),
            )?;
        }
        Some(round) => with_review(run, (cycle, round), |review| {
            review.answer(&asked.name, answer)
        })?,
        // Another work reads its answer there.
        None => write_atomic(&dir.join(answer_file(of, &asked.name)), answer)?,
    }
    let mut done = answered(&dir)?;
    done.insert(answered_line(of, &asked));
    let text = done.into_iter().collect::<Vec<_>>().join("\n");
    write_atomic(&dir.join(ANSWERED), &(text + "\n"))?;
    log(&dir, &format!("answered {name}"))
}

/// The file with the answer to the question `name` of the work `of`, for a work
/// that is no round.
pub(super) fn answer_file(of: &str, name: &str) -> String {
    format!("answer-{of}-{name}.md")
}

/// File the children that the driver grouped, and say what the session is to know.
fn grouped(run: &Run, review: &Review<'_>, answer: &str) -> Result<Vec<String>, String> {
    on_findings(run, review, async |forge, reviewed, _| {
        let (_, lines) = repair_children::answered(forge, run, reviewed, answer).await?;
        Ok(lines)
    })
}

/// Let `act` have the forge and the findings of the settled round.
fn on_findings<T>(
    run: &Run,
    review: &Review<'_>,
    act: impl AsyncFnOnce(
        &dyn larch_core::implement_epic::forge::RunForge,
        &Reviewed<'_>,
        &[Findings],
    ) -> Result<T, String>,
) -> Result<T, String> {
    let all = review.findings()?;
    let result = review.result()?.ok_or("the round isn't done")?;
    let projects: BTreeSet<String> = (review.snapshot.revisions.iter())
        .map(|it| it.project.clone())
        .collect();
    let projects: Vec<String> = projects.into_iter().collect();
    let own: Vec<Findings> = (all.iter())
        .filter(|it| it.place == result.place)
        .cloned()
        .collect();
    with_forge(&run.epic(), async |forge, _| {
        let reviewed = Reviewed {
            place: &result.place,
            all: &all,
            projects: &projects,
        };
        act(forge, &reviewed, &own).await
    })
}

// ---- the job -----------------------------------------------------------

/// Takes a review on with real calls or a test's: what lets a batch begin, the
/// launches that count as failed, and who hears of each question.
pub(super) type Goes<'a> = &'a dyn Fn(
    &Review<'_>,
    &Begin<'_>,
    &[Launched],
    &dyn Fn(&[Question]) -> Result<(), String>,
) -> Result<Stand, String>;

/// `grand-review`: the present round, as far as it goes.
///
/// # Errors
/// Refuses an epic whose review isn't searching, and a launch that no round
/// named. What holds the round is kept for the session.
pub fn review(args: &GrandReviewArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let goes = |review: &Review<'_>,
                begin: &Begin<'_>,
                lost: &[Launched],
                tell: &dyn Fn(&[Question]) -> Result<(), String>| {
        called(&run, review, (begin, lost), tell)
    };
    review_at(args, &goes, &Pace::real(), &Run::settings()?)
}

pub(super) fn review_at(
    args: &GrandReviewArgs,
    goes: Goes<'_>,
    pace: &Pace,
    settings: &Settings,
) -> Verb {
    let run = Run::open(&args.run)?;
    let at = position(&run)?.filter(|at| at.phase == Phase::GrandReview);
    let at = at.ok_or("the epic is in no round of its review")?;
    let (dir, of) = (dir(&run, at.cycle), round_work(at.round));
    fs::create_dir_all(&dir).map_err(|error| unread(&dir, &error))?;
    // One round at a time, whichever session asks.
    let _held = held_in_turn(&dir)?;
    if !args.lost.is_empty() {
        return count_lost(&run, &dir, &of, &args.lost);
    }
    let before = answered(&dir)?;
    let now = with_review(&run, (at.cycle, at.round), |review| {
        let turn = Mutex::new(());
        let begin = |calls: &[CallId]| {
            let _one = turn.lock().unwrap_or_else(PoisonError::into_inner);
            price_now(&run, settings, pace)?;
            if let Some(why) = stops(&run) {
                return Ok(Some(why));
            }
            let names: Vec<String> = calls.iter().map(ToString::to_string).collect();
            log(&dir, &format!("begin {}", names.join(", ")))?;
            Ok(None)
        };
        let tell = |all: &[Question]| keep(&dir, &of, Standing::asking(questions(all)?));
        let stand = goes(review, &begin, &lost(&dir)?, &tell)?;
        stood(&run, review, stand, pace)
    });
    let mut now = now.unwrap_or_else(|why| Standing::held(&why, Vec::new()));
    let again = |it: &Asked| before.contains(&answered_line(&of, it));
    if let Some(asked) = now.questions.iter().find(|it| again(it)) {
        let why = format!("`{}` was answered, and is asked again", asked.name);
        now = Standing::held(&why, Vec::new());
    }
    let lines = shown(&now);
    let code = u8::from(now.held.is_some());
    keep(&dir, &of, now)?;
    Ok(Outcome::with_code(lines, code))
}

fn shown(now: &Standing) -> Vec<String> {
    let mut lines: Vec<String> = (now.questions.iter())
        .map(|it| format!("asked {}", it.name))
        .collect();
    lines.extend(now.held.iter().map(|why| format!("held {why}")));
    lines.extend(now.uncertain.iter().map(|it| format!("uncertain {it}")));
    lines.extend(now.lines.iter().cloned());
    if now.done {
        lines.push("done".to_owned());
    }
    lines
}

/// Why no call may begin any more.
fn stops(run: &Run) -> Option<String> {
    if run.exists("tripped") {
        Some("the tripwire has stopped the session".to_owned())
    } else {
        (run.exists("draining")).then(|| "the session winds down".to_owned())
    }
}

/// What the round's `stand` leaves to others.
fn stood(run: &Run, review: &Review<'_>, stand: Stand, pace: &Pace) -> Result<Standing, String> {
    match stand {
        Stand::Asked(all) => Ok(Standing::asking(questions(&all)?)),
        Stand::Held(held) => {
            let why = why(&held);
            let uncertain = match held {
                Held::Uncertain(open) => open,
                _ => Vec::new(),
            };
            Ok(Standing::held(&why, uncertain))
        }
        Stand::Done(_) => settled(run, review, pace),
    }
}

fn why(held: &Held) -> String {
    match held {
        Held::Incomplete(gaps) => {
            let mut text = format!("{} obligation(s) were examined by nobody", gaps.len());
            for gap in gaps.iter().take(5) {
                let of = &gap.assignment;
                let _ = write!(text, "; {of} of {}: {}", gap.reviewer, gap.why);
            }
            text
        }
        Held::NoReviewer(missed) => {
            let mut text = "no independent reviewer answered".to_owned();
            for one in missed {
                let _ = write!(text, "; {}: {}", one.call.reviewer, one.why);
            }
            text
        }
        Held::NoNegotiator(party, why) => format!("{party} and its stand-in took no part: {why}"),
        Held::SignedOut(party) => format!("{party} isn't signed in: the operator signs in"),
        Held::Stopped => "the job was stopped".to_owned(),
        Held::NotLaunched(why) | Held::Refused(why) => why.clone(),
        Held::Uncertain(open) => {
            format!("nobody knows whether {} launch(es) ran", open.len())
        }
    }
}

/// Post the findings of the settled round, and see that each gets a child.
fn settled(run: &Run, review: &Review<'_>, pace: &Pace) -> Result<Standing, String> {
    on_findings(run, review, async |forge, reviewed, own| {
        for one in own {
            grand_findings::publish(forge, run, review.keeper, one).await?;
        }
        let (began, mut told) = (pace.now(), Vec::new());
        loop {
            let (next, lines) = repair_children::next(forge, run, reviewed).await?;
            told.extend(lines);
            let now = match next {
                Next::Group(file) => Standing::asking(vec![asked(REPAIRS, &file)?]),
                Next::Filed => Standing::over(),
                Next::Wait if pace.now() - began >= PENDING_SECONDS => {
                    let why = "nobody knows yet whether the forge made an issue";
                    Standing::held(why, Vec::new())
                }
                Next::Wait => {
                    pace.sleep(EVERY_SECONDS).await;
                    continue;
                }
            };
            return Ok(now.telling(told));
        }
    })
}

fn lost(dir: &Path) -> Result<Vec<Launched>, String> {
    let path = dir.join(LOST);
    let text = read_optional_text(&path)?;
    text.map_or_else(
        || Ok(Vec::new()),
        |text| serde_json::from_str(&text).map_err(|error| unread(&path, &error)),
    )
}

/// Count the launches `names` of the work `of` as failed attempts. Their places
/// are free from now on, unless a process of theirs still runs.
fn count_lost(run: &Run, dir: &Path, of: &str, names: &[String]) -> Verb {
    let open = standing(dir, of)?.map_or_else(Vec::new, |it| it.uncertain);
    let (panel, mut all) = (Panel::shipped()?, lost(dir)?);
    for name in names {
        let one = open.iter().find(|it| it.to_string() == *name);
        let one = one.ok_or_else(|| format!("`{name}` is no launch whose end is unknown"))?;
        let cli = panel.reviewer(&one.call.reviewer)?.setup.cli;
        if let Some(places) = Places::of(&run.epic(), cli)? {
            places.forget(&one.call.to_string())?;
        }
        if !all.contains(one) {
            all.push(one.clone());
        }
    }
    let text = serde_json::to_string_pretty(&all).map_err(|error| error.to_string())?;
    write_atomic(&dir.join(LOST), &(text + "\n"))?;
    let counted = names.iter().map(|name| format!("lost {name}"));
    Ok(Outcome::ok(counted.collect()))
}

/// Take `review` on with calls of the panel's reviewers.
fn called(
    run: &Run,
    review: &Review<'_>,
    (begin, lost): (&Begin<'_>, &[Launched]),
    tell: &dyn Fn(&[Question]) -> Result<(), String>,
) -> Result<Stand, String> {
    let of = (review.snapshot.cycle(), review.panel);
    with_calls(run, of, (begin, lost), |calls| {
        review.go_on(calls, &searched, tell)
    })
}

/// Let `act` call the reviewers of `panel` for the epic's review in `cycle`.
///
/// # Errors
/// What can't be read of the account or the settings, and what `act` refuses.
fn with_calls<T>(
    run: &Run,
    (cycle, panel): (u8, &Panel),
    (begin, lost): (&Begin<'_>, &[Launched]),
    act: impl FnOnce(&Calls<'_>) -> Result<T, String>,
) -> Result<T, String> {
    let account = EpicAccount::of(run)?;
    let mut setups = Vec::new();
    for one in panel.reviewers() {
        if !setups.contains(&one.setup) {
            setups.push(one.setup.clone());
        }
    }
    let probing = probe_limits(bindings::env)?;
    let (probes, admission) = setups_bound(Some(&account), &setups, &probing)?;
    let (limits, given) = (cli_limits(bindings::env)?, call_environment());
    let trees = epic_snapshot::cycle_dir(run, cycle).join(TREES);
    if !trees.join(".git").exists() {
        // Its calls keep their files there, and one CLI works in no other folder.
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        runtime.block_on(Git::new(&trees).init())?;
    }
    let clone = |_: &CallId| Ok(trees.clone());
    let (_, session) = run.session();
    let name = run.dir.file_name().unwrap_or_default().to_string_lossy();
    let prices = PriceTable::shipped_panel()?;
    let own = key(cycle);
    stoppable(|stop| {
        let launching = Launching::new((run, &own), &clone, (&limits, &given), stop);
        let calls = Calls {
            runs_on: &|one| called_as(one, &probes, &admission.signed_out),
            holds: &|id| account.holds(id),
            ledger: Ledger {
                session: &session,
                run: &name,
                prices: &prices,
                now: &utc_now,
                admit: &|call, launch| launching.admit(call, launch),
                leave: &|call| launching.leave(call),
            },
            lost,
            begin,
            launch: &|call, launch, stage| launching.launch(call, launch, stage),
        };
        act(&calls)
    })?
}

/// The whole-epic panel: nobody's until #9564.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the panel of #9564 can fail, and this stands in its place"
)]
fn searched(_: &Discovering<'_>) -> Result<Discovered, String> {
    let why = "this larch has no whole-epic panel yet";
    Ok(Discovered::Held(Held::NotLaunched(why.to_owned())))
}

// ---- the hand-back -----------------------------------------------------

/// The hand-back of the present round, made of its checked records. `None` until
/// the round is done.
///
/// # Errors
/// Records that don't belong together, and a kept hand-back that says otherwise.
pub(super) fn handed_back(run: &Run, at: Position) -> Result<Option<Handback>, String> {
    let dir = dir(run, at.cycle);
    if !standing(&dir, &round_work(at.round))?.is_some_and(|it| it.done) {
        return Ok(None);
    }
    let result = with_review(run, (at.cycle, at.round), |review| {
        let result = review.result()?;
        result.ok_or_else(|| "the round is said to be done, and has no result".to_owned())
    })?;
    let path = dir.join(format!("{HANDBACK}{}{JSON}", at.round));
    if let Some(text) = read_optional_text(&path)? {
        let kept = Handback::parse(&text).map_err(|why| unread(&path, &why))?;
        if kept.result != result {
            return Err(unread(&path, &"it is not what the round's records give"));
        }
        return Ok(Some(kept));
    }
    let made = Handback::new(result, assignments(&dir)?);
    write_atomic(&path, &made.render()?)?;
    Ok(Some(made))
}

/// The driver's agents, each with what it was asked for and what it ran on.
fn assignments(dir: &Path) -> Result<Vec<Assignment>, String> {
    let mut all = Vec::new();
    for request in requests_of(dir)? {
        let (Channel::Start, Some(agent), Some(launch)) =
            (request.channel, request.agent_id(), &request.launch)
        else {
            continue;
        };
        // A run that is gone, or was never priced, shows nothing.
        let rows = read_optional_file(&Path::new(&request.run).join("priced-rows.tsv"));
        let costs = parse_costs(&rows.unwrap_or_default());
        let rows = costs.map_or_else(|_| Vec::new(), |(costs, _)| costs.rows);
        let own = rows
            .iter()
            .filter(|row| row.description == launch.description);
        let models: BTreeSet<String> = own
            .flat_map(|row| row.column("model").split(',').map(str::to_owned))
            .filter(|model| !matches!(model.as_str(), "" | "-"))
            .collect();
        let kind = launch.agent_type.as_deref().unwrap_or("-");
        let effort = launch.effort.as_deref().unwrap_or("-");
        all.push(Assignment {
            agent: agent.to_owned(),
            requested: format!("{kind} {} {effort}", launch.model),
            observed: models.into_iter().collect(),
        });
    }
    Ok(all)
}
