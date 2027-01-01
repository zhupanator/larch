//! The loop driver's helpers (section 7, The loop driver): `start`, `end`, and `answer`.
//!
//! The loop directory keeps what links sessions: each session's brief and
//! hand-back, the next continuation, the questions asked, and the answers.

use super::binding::{Pace, epic_host, is_gitlab};
use super::installation::{self, Admitted};
use super::ledger::{self, Located, OpenEnd, SessionStart, StartedBy};
use super::locks::{
    EpicLocks, LoopStart, Processes, SystemProcesses, find_loop_process, lock_dir, older_locks,
    release_loop, take_loop,
};
use super::{
    LoopAnswerArgs, LoopEndArgs, LoopStartArgs, Outcome, Run, Verb,
    account::EpicAccount,
    binding::{normalize_epic, with_forge},
    check_loop_pin, read_file,
    reviewers::{EpicPanel, StartPanel, read_pins},
    version::{Identity, Release, stale_check},
    watching::{driver_transcript, prices_of},
    write_atomic,
};
use larch_adapters::runtime::{LarchRuntime, ShutdownOwner};
use larch_core::implement_epic::{
    authority::session_comments,
    blocks, brief,
    cost::prices::PriceTable,
    forge::ForgeKind,
    installation::INSTALLATION_FILE,
    ledger::loop_key,
    limit::parse_count,
    looping::{
        End, SessionHandback, SessionVerdict, Terminal, answer_entry, decide_end, end_lines,
        parse_session,
    },
    origins::{Input, answering},
    protocol,
    settings::{Settings, loop_pid_setting, probe_limits, protocol_setting, reviewers_setting},
    start_texts,
    table::{WaitingKind, parse_waiting_for},
    version,
};
use larch_core::review_engine::panel::Panel;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub(super) fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap_or_default()
}

fn sessions(dir: &Path) -> u32 {
    read(dir, "sessions")
        .lines()
        .filter_map(|line| line.trim().parse::<u32>().ok())
        .max()
        .unwrap_or(0)
}

/// The session brief template of `protocol` under the plugin `root`.
///
/// # Errors
/// Refuses a larch whose skill has no session brief of that protocol.
pub fn session_template(root: &Path, protocol: u8) -> Result<PathBuf, String> {
    let path = root
        .join("skills/implement-epic/references")
        .join(protocol::briefs(protocol))
        .join("session.md");
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "protocol {protocol} has no session brief in this larch"
        ))
    }
}

/// The session brief template at `path`, every `${CLAUDE_PLUGIN_ROOT}`
/// replaced with the plugin `root`, since the session agent's Bash has no
/// such variable, and each path named once.
///
/// # Errors
/// Fails on a file error, or a root a brief cannot quote.
pub fn read_template(path: &Path, root: &Path) -> Result<String, String> {
    let root = root_text(root)?;
    let text = brief::fill_root(&read_file(path)?, root)?;
    Ok(brief::name_paths(brief::Role::Session, &text, root))
}

/// The plugin `root` a protocol-2 brief can hold.
///
/// # Errors
/// Refuses a root that is not UTF-8, or one [`brief::check_root`] refuses.
fn root_text(root: &Path) -> Result<&str, String> {
    let text = root
        .to_str()
        .ok_or_else(|| format!("the plugin root `{}` is not UTF-8", root.display()))?;
    brief::check_root(text)?;
    Ok(text)
}

/// Start the next session: its number, continuation, answers, and prompt.
///
/// # Errors
/// Fails on a forge or file error.
pub fn start(args: &LoopStartArgs) -> Verb {
    let epic = normalize_epic(&args.epic)?;
    let root =
        env::var("CLAUDE_PLUGIN_ROOT").map_err(|_| "CLAUDE_PLUGIN_ROOT is unset".to_owned())?;
    let lookup = |name: &str| super::bindings::env(name);
    // A current directory larch can't read is no larch checkout.
    let workdir = env::current_dir().unwrap_or_default();
    let account = EpicAccount::of_epic(&epic)?;
    let lines = start_loop(
        &LoopPlace {
            scratch: &args.scratch,
            epic: &epic,
            root: Path::new(&root),
            workdir: &workdir,
            limit: args.limit.as_deref(),
            asap: args.asap,
            started_by: if args.by_person {
                StartedBy::Person
            } else {
                StartedBy::Loop
            },
            debugged: super::debugging::from_debugger(args.parent_context.as_deref())?,
        },
        args.continuation.as_deref(),
        &|| driver_transcript(args.transcript.as_deref()),
        &lookup,
        &Pace::real(),
        &Signals,
        &EpicPanel::new(&account, &|| {
            Ok((read_pins(reviewers_setting(lookup))?, probe_limits(lookup)?))
        }),
    )?;
    if args.asap {
        super::urgent::note(&lines)?;
    }
    Ok(Outcome::ok(lines))
}

/// How a protocol-2 `loop-start` learns it is asked to stop.
pub trait Stops {
    /// Start catching the signals that stop it.
    ///
    /// # Errors
    /// Fails when they cannot be caught.
    fn watch(&self) -> Result<(), String>;
    fn stopped(&self) -> bool;
}

/// `TERM`, `INT` and `HUP`.
struct Signals;

impl Stops for Signals {
    fn watch(&self) -> Result<(), String> {
        watch_stops()
    }

    fn stopped(&self) -> bool {
        STOPPED.load(Ordering::SeqCst)
    }
}

/// Set when a signal asks a protocol-2 `loop-start` to stop.
static STOPPED: AtomicBool = AtomicBool::new(false);

/// Catch `TERM`, `INT` and `HUP` from here on, inside a runtime: the future
/// ends when one arrives. `None` when they cannot be caught.
pub(super) fn stop_signals() -> Option<impl Future<Output = ()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut terminate), Ok(mut interrupt), Ok(mut hangup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
    ) else {
        return None;
    };
    let owner = ShutdownOwner::claim();
    Some(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = hangup.recv() => {}
        }
        owner.answered();
    })
}

/// Catch `TERM`, `INT` and `HUP` from here on, so a `loop-start` holding the
/// loop's lock puts it back before it ends.
fn watch_stops() -> Result<(), String> {
    let (ready, registered) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = LarchRuntime::current_thread() else {
            let _ = ready.send(false);
            return;
        };
        runtime.block_on(async move {
            let Some(stop) = stop_signals() else {
                let _ = ready.send(false);
                return;
            };
            let _ = ready.send(true);
            stop.await;
            STOPPED.store(true, Ordering::SeqCst);
        });
    });
    if registered.recv() == Ok(true) {
        Ok(())
    } else {
        Err("loop-start cannot catch its stop signals".to_owned())
    }
}

/// Where a loop starts: its scratch directory, its epic, the plugin root,
/// and the current directory, whose working tree the stale-plugin rule reads.
pub struct LoopPlace<'a> {
    pub scratch: &'a Path,
    pub epic: &'a str,
    pub root: &'a Path,
    pub workdir: &'a Path,
    /// `--limit <n>` as given: a new limited run starts here (#9161).
    pub limit: Option<&'a str>,
    /// `--asap`, which a refusal's command must keep (#10413).
    pub asap: bool,
    /// Who starts this session (#10622).
    pub started_by: StartedBy,
    /// `/run-and-debug` runs the epic (#9915).
    pub debugged: bool,
}

/// The loop directory of `epic` under `scratch`.
#[must_use]
pub fn loop_dir(scratch: &Path, epic: &str) -> PathBuf {
    scratch
        .join("implement-epic")
        .join(format!("loop-{}", epic.replace(['/', '#', '&', '!'], "-")))
}

/// The version the loop of the run at `run_dir` started with: its loop
/// directory's `skill` file, or `-` (#9153). The loop directory is the one
/// the run's `run.tsv` names (#9157), else version 58's, beside the run in
/// `<scratch>/implement-epic`.
#[must_use]
pub fn loop_skill(run_dir: &Path, epic: &str) -> String {
    let named = ledger::read_pairs(&run_dir.join(ledger::RUN_TSV))
        .get("loop")
        .map(PathBuf::from);
    named
        .or_else(|| {
            run_dir
                .parent()
                .and_then(Path::parent)
                .map(|scratch| loop_dir(scratch, epic))
        })
        .map_or_else(
            || version::UNKNOWN.to_owned(),
            |dir| version::or_unknown(read(&dir, "skill").trim()),
        )
}

/// Protocol 2's `skill` line of a `loop-start` (#9153), for the epic `body`
/// it read. At the loop's `first` session it writes the running version to
/// the loop directory's `skill` file.
///
/// # Errors
/// Fails when the `skill` file can't be written.
fn skill_line(site: &LoopPlace, dir: &Path, body: &str, first: bool) -> Result<String, String> {
    let running = Identity::read(Some(site.root), &Release::built()).version;
    if first {
        write_atomic(&dir.join("skill"), &format!("{running}\n"))?;
    }
    let recorded = blocks::recorded_version(body);
    Ok(version::loop_line(
        &running,
        recorded.as_deref(),
        &stale_check(site.root, site.workdir),
    ))
}

/// The epic's locks, as the settings read through `lookup` place them.
pub(super) fn epic_locks(
    epic: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<EpicLocks, String> {
    let settings = Settings::from_lookup(lookup)?;
    let kind = if is_gitlab(epic) {
        ForgeKind::GitLab
    } else {
        ForgeKind::GitHub
    };
    let host = epic_host(epic)?;
    let mut locks = EpicLocks::new(&lock_dir(&settings)?, kind, &host, epic);
    locks.older_looping =
        older_locks(&settings).map(|dir| EpicLocks::new(&dir, kind, &host, epic).looping);
    Ok(locks)
}

/// The loop's process: `LOOP_PID`, else the nearest ancestor that is no
/// shell or wrapper.
///
/// # Errors
/// Refuses a malformed setting, or an ancestor chain larch cannot read.
pub fn loop_process(
    lookup: &dyn Fn(&str) -> Option<String>,
    processes: &dyn Processes,
) -> Result<u32, String> {
    loop_pid_setting(lookup)?.map_or_else(|| find_loop_process(std::process::id(), processes), Ok)
}

/// Mark the lasting records of the epic with `key` once it is closed, as `view` has it: its
/// loop's folder may be gone, and they are there. Those of a protocol that this larch
/// doesn't know stay as they are.
fn mark_closed(
    key: &str,
    view: &larch_core::implement_epic::forge::EpicView,
    runs: &protocol::Runs,
) {
    let known = blocks::check_protocol(&view.body, runs).is_ok();
    let now = jiff::Timestamp::now().as_second();
    if !view.open
        && known
        && let Err(why) = super::lasting::closed(key, now)
    {
        eprintln!("{why}: the epic's records stay on this machine");
    }
}

/// `loop-start` (section 7, The loop driver). It reads the epic, then finds the
/// loop this start belongs to (#9157): its directory, ledger and lines.
///
/// # Errors
/// Fails on a forge or file error, a transcript not found, a closed epic, a
/// panel that can't review, a reviewer with no price, or a live loop of the
/// epic; refuses an epic or a loop of protocol 1, which it leaves as it is,
/// a `LARCH_IMPLEMENT_EPIC_PROTOCOL` it doesn't run, and a `--limit` that is no number of
/// steps.
pub fn start_loop(
    site: &LoopPlace,
    given: Option<&Path>,
    transcript: &dyn Fn() -> Result<PathBuf, String>,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    stops: &dyn Stops,
    panel: &dyn StartPanel,
) -> Result<Vec<String>, String> {
    let asked = protocol_setting(lookup)?;
    let limit = site.limit.map(parse_count).transpose()?;
    // The loop's paths are real, as the run's are; nothing is created yet.
    let scratch = super::real_path(site.scratch)?;
    let site = &LoopPlace {
        scratch: &scratch,
        ..*site
    };
    let view = with_forge(site.epic, async |forge, _| {
        let view = forge.read_epic(site.epic).await;
        view.map_err(|error| error.to_string())
    })?;
    let (open, body) = (view.open, &view.body);
    let runs = super::bindings::runs();
    // An epic of another protocol is refused before anything of it is read
    // further; one that is closed needs no larch at all, as is said below.
    let recorded = if open {
        blocks::check_protocol(body, &runs)?
    } else {
        None
    };
    let host = epic_host(site.epic)?;
    let two_dir = ledger::v2_loop_dir(site.scratch, &host, site.epic);
    mark_closed(&loop_key(&host, site.epic), &view, &runs);
    if !open && let Some(lines) = super::closing::ended(site.epic, &view, &two_dir)? {
        // What the epic came to is told, whatever becomes of its loop.
        if let Err(why) = end_broken_off(site.epic, &two_dir, lookup, pace, stops) {
            eprintln!("the loop of {} was not ended: {why}", site.epic);
        }
        return Ok(lines);
    }
    let kept = installation::Start {
        epic: site.epic,
        root: site.root,
        dir: &two_dir,
        given,
        limit,
        asap: site.asap,
        body,
    };
    let located = ledger::locate(site.scratch, &host, site.epic).map_err(|why| {
        let own = read(&two_dir, "epic").trim() == site.epic;
        if own && two_dir.join(INSTALLATION_FILE).exists() {
            installation::damaged(&kept, &why)
        } else {
            why
        }
    })?;
    let Located {
        dir,
        new_loop,
        pinned,
    } = located;
    if !open {
        return Err(format!("{} is closed: there is no run to start", site.epic));
    }
    // Every reader of the state or plan block puts the parts back.
    let body = with_forge(site.epic, async |forge, _| {
        blocks::parts::unfold(forge, site.epic, body).await
    })?;
    // A loop's pin holds though the epic has no state yet: its first session
    // may have stopped before the first checkpoint.
    let protocol = runs
        .agreed(&[
            ("the epic's state block", recorded),
            (&dir.display().to_string(), pinned),
        ])?
        .or(asked)
        .unwrap_or(runs.active);
    if protocol::keeps_phases(protocol) {
        super::progress::admit(blocks::read_state(&body, &runs)?.as_ref())?;
    }
    // A loop under way isn't asked again: a person's next start is.
    if protocol::drives_session(protocol) && (new_loop || site.started_by == StartedBy::Person) {
        super::outside::admit_epic(site.epic, &body)?;
    }
    let kept = installation::Start {
        body: &body,
        ..kept
    };
    // Read first: a move made while the start is admitted shows below.
    let moved = super::moving::seen(site.epic)?;
    let admitted = installation::admit_loop(&kept, &|| comments(site.epic))?;
    let (pin, taken, limit) = match admitted {
        Admitted::Here(pin, taken) => (pin, taken, limit),
        Admitted::Moved(pin, limit) => (pin, None, limit),
        Admitted::There(root) => {
            return Ok(vec![format!(
                "installation\t{}\t{}",
                root.display(),
                root.join("skills/implement-epic/SKILL.md").display()
            )]);
        }
    };
    let two = Two {
        pin: &pin,
        dir: &dir,
        new_loop,
        protocol,
        key: &loop_key(&host, site.epic),
        body: &body,
        limit,
        moved,
    };
    let mut lines = start_two(site, &two, given, transcript, lookup, pace, stops, panel)?;
    if let Some(taken) = taken {
        let at = lines.iter().position(|line| line.starts_with("skill\t"));
        lines.insert(at.map_or(lines.len(), |at| at + 1), taken);
    }
    Ok(lines)
}

/// End the loop in `dir` whose last session closed `epic` and broke off, and let go
/// of its lock, unless another process has it.
///
/// # Errors
/// Names that process, or a file error.
fn end_broken_off(
    epic: &str,
    dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    stops: &dyn Stops,
) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    check_loop_pin(dir)?;
    if read(dir, "epic").trim() != epic || !protocol::keeps_phases(super::check_pin(dir)?) {
        return Err(format!("{} is not of its loop", dir.display()));
    }
    let processes = SystemProcesses::new();
    let own = loop_process(lookup, &processes)?;
    let locks = epic_locks(epic, lookup)?;
    take_loop(
        pace,
        &locks,
        &LoopStart {
            epic,
            dir,
            own,
            processes: &processes,
            stopped: &|| stops.stopped(),
        },
    )?;
    let ended = ledger::end_closed(dir, pace)
        .and_then(|()| super::moving::keep_up(epic, dir, pace, &locks));
    release_loop(pace, &locks, epic, own)?;
    ended
}

/// The comments of `epic`.
fn comments(epic: &str) -> Result<Vec<larch_core::implement_epic::forge::Comment>, String> {
    with_forge(epic, async |forge, _| session_comments(forge, epic).await)
}

/// A protocol-2 loop located: its directory, whether this start begins it,
/// the epic's key, and the epic's description as read.
struct Two<'a> {
    /// The installation the loop keeps.
    pin: &'a larch_core::implement_epic::installation::Installation,
    dir: &'a Path,
    new_loop: bool,
    /// The epic's protocol.
    protocol: u8,
    key: &'a str,
    body: &'a str,
    /// `--limit <n>`: a new limited run starts at this session.
    limit: Option<usize>,
    /// Where the epic's newest move stood when this start was admitted.
    moved: Option<super::moving::Seen>,
}

/// Protocol 2's `loop-start` once its loop is found. Its session brief,
/// transcript, prices and panel are checked before anything is written; the
/// loop's lock is taken, under the epic's write lock, before a session is
/// issued, and put back when the start fails or is stopped before its prompt.
#[expect(
    clippy::too_many_arguments,
    reason = "each input is one part of the loop's start"
)]
fn start_two(
    site: &LoopPlace,
    two: &Two,
    given: Option<&Path>,
    transcript: &dyn Fn() -> Result<PathBuf, String>,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    stops: &dyn Stops,
    panel: &dyn StartPanel,
) -> Result<Vec<String>, String> {
    let settings = Settings::from_lookup(lookup)?;
    let (transcript, admitted) = if protocol::names_reviewers(two.protocol) {
        admit_roles(site.root, two.new_loop, transcript, panel)?
    } else {
        (transcript()?, admit_panel(two, &settings, panel)?)
    };
    let template = read_template(&session_template(site.root, two.protocol)?, site.root)?;
    let processes = SystemProcesses::new();
    let own = loop_process(lookup, &processes)?;
    let locks = epic_locks(site.epic, lookup)?;
    stops.watch()?;
    let taken = take_loop(
        pace,
        &locks,
        &LoopStart {
            epic: site.epic,
            dir: two.dir,
            own,
            processes: &processes,
            stopped: &|| stops.stopped(),
        },
    )?;
    let result = (|| {
        // No move is prepared, cancelled or taken while this start has the
        // loop's lock.
        if super::moving::seen(site.epic)? != two.moved {
            return Err(format!(
                "the run of {} was moved, or its move cancelled, while this start began: start it again",
                site.epic
            ));
        }
        super::moving::keep_up(site.epic, two.dir, pace, &locks)?;
        installation::keep(two.dir, site.epic, two.pin)?;
        let comments = comments(site.epic)?;
        ledger::start_session(
            &SessionStart {
                dir: two.dir,
                epic: site.epic,
                key: two.key,
                new_loop: two.new_loop,
                started_by: if two.new_loop {
                    StartedBy::Person
                } else {
                    site.started_by
                },
                protocol: two.protocol,
                scratch: site.scratch,
                body: two.body,
                comments: &comments,
                given,
                transcript: &transcript,
                template: &template,
                panel: admitted,
                skill: &|first| skill_line(site, two.dir, two.body, first),
                keep: &|loop_id, id| {
                    installation::keep_id(site.epic, loop_id, two.pin)?;
                    // The id of a start that fails after this is no session's.
                    if site.debugged {
                        super::debugging::note_session(two.dir, id)?;
                    }
                    // After every refusal of the start.
                    panel.bind(&locks.looping)
                },
                unkeep: &|| panel.unbind(),
                stopped: &|| stops.stopped(),
                limit: two.limit,
            },
            pace,
            &locks,
        )
    })();
    if result.is_err() {
        taken.put_back(pace)?;
    }
    result
}

/// Probe protocol 2's panel: the `panel` lines of the reviewers that are down,
/// and the brief's `{{panel}}` value.
///
/// # Errors
/// Refuses a panel no review could come from, at a new loop, and one whose
/// calls can't be priced.
fn admit_panel(
    two: &Two,
    settings: &Settings,
    panel: &dyn StartPanel,
) -> Result<(Vec<String>, String), String> {
    let prices = prices_of(two.protocol, settings)?;
    let probes = panel.probe()?;
    let admitted = ledger::admit(&probes, two.new_loop)?;
    ledger::check_priced(&probes, &prices, settings.prices.as_deref())?;
    Ok(admitted)
}

/// Check that a session of protocol 3 has all it needs: each role's brief,
/// assignment and price in the installation at `root`, its reviewers, and the
/// driver's transcript. Nothing of it is paid for.
///
/// # Errors
/// Names all that is missing at once.
fn admit_roles(
    root: &Path,
    new_loop: bool,
    transcript: &dyn Fn() -> Result<PathBuf, String>,
    panel: &dyn StartPanel,
) -> Result<(PathBuf, (Vec<String>, String)), String> {
    let mut missing = Vec::new();
    let faults = start_texts::faults(|path| fs::read_to_string(root.join(path)));
    if !faults.is_empty() {
        missing.push(format!(
            "the installation {} is not whole: {}. Install larch again, or build a local copy from its present files",
            root.display(),
            faults.join("; ")
        ));
    }
    let reviewers = Panel::shipped()?;
    let prices = PriceTable::shipped_panel()?;
    let mut down = Vec::new();
    match panel.probe_setups(&reviewers.setups()) {
        Ok(probes) => {
            match reviewers.admit(&probes, new_loop) {
                Ok(out) => down = out,
                Err(why) => missing.push(why),
            }
            missing.extend(reviewers.check_priced(&probes, &prices).err());
        }
        Err(why) => missing.push(why),
    }
    let transcript = transcript().map_err(|why| missing.push(why));
    match transcript {
        Ok(transcript) if missing.is_empty() => Ok((transcript, ledger::panel_down(&down))),
        _ => Err(missing.join("; ")),
    }
}

/// Refuse a `done` of a protocol-2 loop with no `sessions.tsv` whose run is
/// not session `n`'s, or is not one `finish` completed (#9777), by what a run
/// of that age has: its `epic` and `session` files, its state and its summary.
fn check_old_done(epic: &str, n: u32, handback: &SessionHandback) -> Result<(), String> {
    let run = Path::new(&handback.run);
    let session = read(run, "session");
    if read(run, "epic").trim() != epic
        || session.split_whitespace().next() != Some(n.to_string().as_str())
    {
        return Err(format!("run {} is not session {n}'s", run.display()));
    }
    let summary = handback.summary.clone().unwrap_or_default();
    ledger::check_finished(run, Path::new(&summary))
}

/// Read the hand-back of the latest session of a loop with no `sessions.tsv`
/// and decide the loop's next move. `epic_now` reads the epic, to check a
/// `done`.
///
/// # Errors
/// Refuses a run of protocol 1 or one that lost its pin, before anything
/// changes, and fails on a file error.
fn conclude_trial(dir: &Path, epic_now: ledger::EpicNow<'_>) -> Result<Vec<String>, String> {
    let epic = read(dir, "epic").trim().to_owned();
    let session = sessions(dir);
    let text = read(dir, &format!("session-{session}.md"));
    let mut parsed = if text.trim().is_empty() {
        Err("the hand-back is missing".to_owned())
    } else {
        parse_session(&text, session)
    };
    if let Ok(handback) = &parsed
        && let Ok(run) = Run::open(Path::new(&handback.run))
    {
        run.protocol()?;
    }
    if let Ok(handback) = &parsed
        && handback.verdict == SessionVerdict::Done
    {
        let checked = match check_old_done(&epic, session, handback) {
            Ok(()) => ledger::check_closed(Path::new(&handback.run), &epic_now(&epic)?),
            refused => refused,
        };
        if let Err(why) = checked {
            parsed = Err(why);
        }
    }
    let previous_broken = dir.join("broken").exists();
    let waiting = parsed.as_ref().ok().map_or_default(|handback| {
        let run = Path::new(&handback.run);
        parse_waiting_for(&read(run, "waiting.tsv"), 2).unwrap_or_default()
    });
    let summary = parsed
        .as_ref()
        .ok()
        .and_then(|handback| handback.summary.clone())
        .map(|path| read(Path::new(""), &path));
    let continuation = parsed
        .as_ref()
        .ok()
        .and_then(|handback| handback.continuation.clone());
    let end = decide_end(parsed, previous_broken, &waiting);
    match &end {
        End::Broken(_) => {
            write_atomic(&dir.join("broken"), "\n")?;
            write_atomic(&dir.join("next-continuation"), "epic\n")?;
        }
        End::Start(next) => {
            let _ = fs::remove_file(dir.join("broken"));
            write_atomic(&dir.join("next-continuation"), &format!("{next}\n"))?;
        }
        End::Ask { .. } => {
            let _ = fs::remove_file(dir.join("broken"));
            let mut asked = String::new();
            for row in waiting
                .iter()
                .filter(|row| row.kind == WaitingKind::Question)
            {
                let _ = writeln!(
                    asked,
                    "{}\t{}\t{}",
                    row.reference,
                    row.holds.join(","),
                    row.why
                );
            }
            write_atomic(&dir.join("asked.tsv"), &asked)?;
            write_atomic(
                &dir.join("next-continuation"),
                &format!("{}\n", continuation.unwrap_or_else(|| "epic".to_owned())),
            )?;
        }
        _ => {
            let _ = fs::remove_file(dir.join("broken"));
            write_atomic(&dir.join("next-continuation"), "epic\n")?;
        }
    }
    Ok(end_lines(&end, &epic, summary.as_deref()))
}

pub fn end(args: &LoopEndArgs) -> Verb {
    // Before anything is written, so that asking too early costs nothing.
    let open = if args.cancel {
        None
    } else {
        ledger::still_working(&args.dir)?
    };
    if let (Some(open), false) = (&open, args.ended) {
        return Ok(Outcome::ok(vec![format!(
            "working\t{}: nothing ended",
            open.why
        )]));
    }
    let lookup = |name: &str| super::bindings::env(name);
    let (dir, pace) = (&args.dir, Pace::real());
    end_printed(dir, &lookup, &pace, args.cancel, open.as_ref()).map(Outcome::ok)
}

/// What `loop-end` prints: the lines of [`end_loop_as`], those of the clones
/// that stay on this machine (#9995), then the `terminal`
/// line of an end that closes the invocation (#9795).
///
/// # Errors
/// As [`end_loop_as`].
pub fn end_printed(
    dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    cancel: bool,
    told: Option<&OpenEnd>,
) -> Result<Vec<String>, String> {
    let (mut lines, left, terminal) = end_loop_as(dir, lookup, pace, cancel, told)?;
    lines.extend(left);
    lines.extend(terminal.map(Terminal::line));
    Ok(lines)
}

/// The lines of [`end_loop_as`] without the operator's cancellation.
#[cfg(test)]
pub fn end_loop(
    dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    end_loop_as(dir, lookup, pace, false, None).map(|(lines, ..)| lines)
}

/// The lines of a `loop-end`, those of the clones its cleaning left, and how
/// the invocation ended, if it did.
type Ended = (Vec<String>, Vec<String>, Option<Terminal>);

/// `loop-end` (section 7, The loop driver). Every end but `start` lets go
/// of the loop's lock when it holds this loop's process, and names how the
/// invocation ended (#9795). The second lines are of the clones the end's
/// cleaning left. `cancel` is the operator's cancellation, `told` what
/// `--ended` outweighed.
///
/// # Errors
/// Refuses a loop that is not protocol 2's, and fails on a file error, or when
/// the lock can't be let go.
fn end_loop_as(
    dir: &Path,
    lookup: &dyn Fn(&str) -> Option<String>,
    pace: &Pace,
    cancel: bool,
    told: Option<&OpenEnd>,
) -> Result<Ended, String> {
    check_loop_pin(dir)?;
    let epic = read(dir, "epic").trim().to_owned();
    let locks = epic_locks(&epic, lookup)?;
    let own = loop_process(lookup, &SystemProcesses::new())?;
    // A trial loop of protocol 2 started before #9157 keeps no `sessions.tsv`.
    let (lines, terminal) = if dir.join(ledger::LEDGER).exists() {
        let root = lookup("CLAUDE_PLUGIN_ROOT");
        ledger::conclude(dir, &ledger::read_epic, pace, root.as_deref(), cancel, told)?
    } else {
        let lines = conclude_trial(dir, &ledger::read_epic)?;
        let terminal = Terminal::of(&lines, lines[0].starts_with("ask"));
        (lines, terminal)
    };
    let lines = super::urgent::resumed(dir, lines);
    // What `scripts/larch.sh`, which reads no ledger for it, tells an
    // operator to resume a refused run with.
    let file = dir.join("resume");
    let text = super::allowance::kept_command(&epic, &lines);
    // The verdict is in the ledger: the lines are printed and the lock is let
    // go of all the same, and no earlier stop's command stays.
    if let Err(why) = write_atomic(&file, &text) {
        let _ = fs::remove_file(&file);
        eprintln!("{why}: keep the resume line of this loop-end");
    }
    // Under the loop's lock, so no next session works in what goes. Nothing in
    // it changes the verdict.
    let left = super::cleaning::clean_at_end(dir, &epic);
    let now = jiff::Timestamp::now().as_second();
    if terminal == Some(Terminal::Done)
        && let Err(why) = super::lasting::done(dir, now)
    {
        eprintln!("{why}: the epic's records stay on this machine");
    }
    for why in super::lasting::sweep(now) {
        eprintln!("the records of an epic that is done stay: {why}");
    }
    let goes_on = lines
        .first()
        .and_then(|line| line.split_whitespace().next())
        == Some("start");
    if !goes_on {
        // The next start and the next move note it too.
        if let Err(why) = super::moving::keep_up(&epic, dir, pace, &locks) {
            eprintln!("the record of the run's move does not say that it ended: {why}");
        }
        release_loop(pace, &locks, &epic, own)?;
    }
    Ok((lines, left, terminal))
}

/// Record one answer verbatim: in a loop with a ledger (#9159), with the
/// question it answers (see `operator_answers.rs`); in one started before it,
/// as that loop kept them.
///
/// # Errors
/// Refuses a loop that is not protocol 2's, a ref that was not asked, an
/// answer that none of `inputs`, the host's operator inputs, gives, `grant`
/// without a ledger, and an `answers.md` that is there but can't be read.
pub fn record_answer_from(
    dir: &Path,
    reference: &str,
    answer: &str,
    grant: Option<&str>,
    inputs: &[Input],
    pace: &Pace,
) -> Result<Vec<String>, String> {
    check_loop_pin(dir)?;
    if dir.join(ledger::LEDGER).exists() {
        return super::operator_answers::record(dir, reference, answer, grant, inputs, pace);
    }
    if grant.is_some() {
        return Err("--grant answers a lift question, which only protocol 2 asks".to_owned());
    }
    let asked = read(dir, "asked.tsv");
    if !asked
        .lines()
        .any(|line| line.split('\t').next() == Some(reference))
    {
        return Err(format!("`{reference}` was not asked"));
    }
    answering(inputs, reference, answer, None, |_| true)?;
    let path = dir.join("answers.md");
    let mut answers = super::granting::read_ledger(&path)?;
    answers.push_str(&answer_entry(reference, answer));
    write_atomic(&path, &answers)?;
    Ok(vec![format!("answered {reference}")])
}

/// [`record_answer_from`] with the operator's `answer` given in this host.
#[cfg(test)]
pub fn record_answer(
    dir: &Path,
    reference: &str,
    answer: &str,
    grant: Option<&str>,
    pace: &Pace,
) -> Result<Vec<String>, String> {
    let inputs = super::origins::answered_here(dir, reference, answer);
    record_answer_from(dir, reference, answer, grant, &inputs, pace)
}

pub fn answer(args: &LoopAnswerArgs) -> Verb {
    let (Some(reference), Some(answer)) = (&args.reference, &args.answer) else {
        let of = args.open.as_deref().unwrap_or_default();
        return super::telling::open_lines(&args.dir, of, &Pace::real()).map(Outcome::ok);
    };
    Ok(Outcome::ok(record_answer_from(
        &args.dir,
        reference,
        answer,
        args.grant.as_deref(),
        &super::origins::host_inputs()?,
        &Pace::real(),
    )?))
}
