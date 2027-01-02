//! `grand-resolve` (#9568): carries the resolution of an epic out, from the first
//! inventory of what is left after the last cycle to the disposition of each harm.
//!
//! The ledger alone says what is due. Everything here can be done again after a
//! stop: a question goes on from its calls, a child or an issue is looked for
//! before it is made, and a choice is on record before anything follows from it.
//! Remedies are ordinary repair children, so nothing here lands a change.

use super::{
    GrandReviewArgs, Run, Verb,
    binding::{Pace, job_pace, with_forge},
    epic_check::{self, Frozen, course},
    epic_driver::{
        self, EVERY_SECONDS, PENDING_SECONDS, REPAIRS, answer_file, answered_again, asked, begins,
        count_lost, in_turn, keep, lost, standing, stands, stops, through_outages, unread, waiting,
        with_calls,
    },
    epic_snapshot, fell_short,
    finding::{filed_by, marked_issue},
    landed::{self, in_git},
    lifting, one_owner, own_text, progress, relocating,
    repair_children::{Reviewed, file_groups, still_late},
    steps::{settle_two, step_op},
    write_atomic,
};
use crate::review_engine_commands::{
    discovering::add_architecture,
    driving::{Work, drive, keep as keep_file, save, text, written},
    grand::{Calls, GENERIC, Held, PEER, Stand, make, material, take_judgment},
    keeping::{Keeper, REVIEWS},
    local_findings::past,
    records::{LEDGER, OWING, RESOLUTION, Records},
    settling::{Begin, at_once},
    verifying::{Check, Merged, Several},
};
use crate::run_and_debug_commands::review::held_in_turn;
use larch_core::{
    implement_epic::{
        already_done,
        epic_snapshot::{Criterion, Pinned, Snapshot, TreePath, map::Map, renamed, tree_name},
        fell_short::{disputed, said},
        forge::{ChangeState, Failure, FailureKind, Issue, RunForge},
        found::{FoundKind, labels_for},
        going_on::{self, Action, Harm as Left, LateChecked},
        grand_driver::{Asked, Standing},
        grand_review::{self, Finding, named, operation},
        landed::Sure,
        ops::Op,
        phases::{Phase, Position},
        relocation::rename_project,
        repair_children::{Searched, repaired_by},
        resolution::{
            Account, Due, Event, Harm, Means, Operation, Outcome as Ended, Resolution, Series,
            State, Write, built_on,
            carrying::{Owing, found_late, private_project, repaired},
            touches,
        },
        settings::Settings,
        table::{Step, StepState, WaitingRow, one_line, reference_step},
    },
    read_optional_text,
    review_engine::{
        asking::files,
        call::{CallId, Duty},
        conversation::{ATTEMPTS, Launched},
        examined::DESCRIPTIONS,
        ledger::Status,
        localizing::{Audience, as_name, project_in},
        panel::Panel,
        remedies::{Choice, Inventory, Landed, Open, Question, Weighed, chosen, plans},
        searching::staged,
        subject::{Digest, Party, Place, Revision, Unit},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

/// The name of the work among those of the driver.
pub(super) const WORK: &str = RESOLUTION;
/// The folder beside the driver's requests with the texts of the review's material that
/// it has nowhere else: see [`keep_evidence`].
const EVIDENCE: &str = "evidence";
/// The folder of the code that a check reads, in its own.
/// What says of a private text where it is.
const KEPT: &str = "the file ";
const WHERE: &str = " on the machine that ran the epic";
const FROZEN: &str = "frozen";
const INPUTS: &str = "inputs.json";
/// How many of the checks of late work the ledger has.
const LATE: &str = "late";
const DRIVER: &str = "driver";
const UNCERTAIN: &str = "nobody knows yet whether the forge made an issue";

/// A PR that landed, with the paths that it changed where somebody can tell them.
type Changed = (Landed, Option<Vec<String>>);
/// Gives the folder in which a call works.
type Trees<'a> = dyn Fn(&CallId) -> Result<PathBuf, String> + Sync + 'a;
type Act<'a> = dyn Fn(&Calls<'_>) -> Result<Vec<Said>, String> + 'a;
type WithCalls<'a> = dyn Fn(&Trees<'_>, (&Begin<'_>, &[Launched]), &Act<'_>) -> Result<Vec<Said>, String>
    + Sync
    + 'a;

type Freeze<'a> = dyn Fn(&Run, &Path, &[Revision]) -> Result<Frozen, String> + Sync + 'a;

/// What the job takes from others, or a test in their place.
pub(super) struct Does<'a> {
    /// What the review's records call serious and open after the last cycle.
    pub harms: &'a (dyn Fn(&Run) -> Result<Vec<Left>, String> + Sync),
    /// Freeze the target branches in a check's folder, since the given revisions.
    /// Asked again it gives the same.
    pub freeze: &'a Freeze<'a>,
    pub calls: &'a WithCalls<'a>,
}

/// The ledger of the run's epic, by the names that its projects have now. An empty
/// one before the resolution began.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn ledger(run: &Run) -> Result<Resolution, String> {
    let path = folder(run).join(LEDGER);
    let none = || Ok(Resolution::new(&run.epic()));
    written::<Resolution>(&path)?.map_or_else(none, |it| renamed(&it, &relocating::moves(run)?))
}

/// The private texts that `account` names and that are gone, or tell of something
/// else.
///
/// # Errors
/// One that can't be read.
pub(super) fn private_lost(run: &Run, account: &Account) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let moves = relocating::moves(run)?;
    // The file has the name that its project had when it was written.
    let is_of = |text: &str, project: &str| {
        let then = private_project(text).map(str::to_owned);
        let now = then.map(|then| {
            let renames = moves.iter();
            renames.fold(then, |name, (from, to)| rename_project(&name, from, to))
        });
        now.is_some_and(|it| it == project)
    };
    for harm in &account.left {
        let names = harm.told.iter();
        let names = names.filter_map(|it| it.strip_prefix(KEPT)?.strip_suffix(WHERE));
        for name in names {
            let text = read_optional_text(&folder(run).join(name))?;
            if text.is_none_or(|text| !is_of(&text, &harm.project)) {
                lines.push(format!("private record {name} of {}", harm.name));
            }
        }
    }
    Ok(lines)
}

pub(super) fn folder(run: &Run) -> PathBuf {
    epic_snapshot::folder(run).join(WORK)
}

/// Whether `writes` came as far as those `before`. The words of a failure count for
/// nothing: they may name the time, or the request.
fn same_writes(writes: &[Write], before: &[Write]) -> bool {
    let alike = |(one, other): (&Write, &Write)| {
        (&one.project, one.means, one.there.as_ref().ok())
            == (&other.project, other.means, other.there.as_ref().ok())
    };
    writes.len() == before.len() && writes.iter().zip(before).all(alike)
}

/// The steps that make operation `number`, with those that hold what one of them left of
/// its issue.
fn steps_of(run: &Run, number: u16) -> Result<Vec<Step>, String> {
    let place = operation(&run.epic(), number);
    let own = |step: &Step| {
        repaired_by(step)
            .iter()
            .any(|it| *it == repaired(&it.project, &place.subject, number))
    };
    let table = run.table()?;
    let mut all: Vec<Step> = Vec::new();
    for step in table.steps.iter().filter(|it| own(it)) {
        for part in going_on::parts(&table, step) {
            if all.iter().all(|it| it.name != part.name) {
                all.push(part.clone());
            }
        }
    }
    Ok(all)
}

/// Whether one of `steps` waits for a person: for an approval, an answer or a deed.
fn wait_for_a_person(run: &Run, steps: &[Step]) -> Result<bool, String> {
    let waiting = run.waiting()?;
    let held = |step: &Step| waiting.iter().any(|row| row.holds.contains(&step.name));
    Ok(steps.iter().any(held))
}

/// Whether one of `steps` waits for one that was dropped, so that it never starts.
fn is_stuck(steps: &[Step]) -> bool {
    let gone = |name: &str| {
        let mut all = steps.iter();
        all.any(|it| it.name == name && it.state == StepState::Dropped)
    };
    let left = steps.iter().filter(|it| !it.state.is_finished());
    left.flat_map(|it| &it.blocked_by)
        .any(|on| gone(reference_step(on).0))
}

/// Whether `grand-resolve` has anything to do now, for who starts it. It has nothing
/// while all that is left waits for children that land.
///
/// # Errors
/// Records that can't be read.
pub(super) fn has_work(run: &Run) -> Result<bool, String> {
    let state = ledger(run)?.state()?;
    if state.series.is_none() || late(run)?.len() > taken_late(run)? {
        return Ok(true);
    }
    for due in state.due() {
        let Due::Carry { operation, .. } = due else {
            return Ok(true);
        };
        let steps = steps_of(run, operation.number)?;
        let is_new = match operation.choice {
            // What people are told has no next choice, so it waits for them too.
            Choice::Document => operation.outcome.is_none(),
            _ => wait_for_a_person(run, &steps)?,
        };
        if is_new || is_stuck(&steps) || steps.iter().all(|it| it.state.is_finished()) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn late(run: &Run) -> Result<Vec<LateChecked>, String> {
    let (folder, moves, epic) = (
        epic_snapshot::folder(run),
        relocating::moves(run)?,
        run.epic(),
    );
    let records = Records {
        folder: &folder,
        root: &folder.join(REVIEWS),
        moves: &moves,
        epic: &epic,
    };
    Ok(records.late()?.into_iter().map(|(it, _)| it).collect())
}

fn taken_late(run: &Run) -> Result<usize, String> {
    let path = folder(run).join(LATE);
    let Some(text) = read_optional_text(&path)? else {
        return Ok(0);
    };
    let count = text.trim().parse();
    count.map_err(|error| format!("{}: {error}", path.display()))
}

// ---- the job -----------------------------------------------------------

/// `grand-resolve`: the resolution, as far as it goes now.
///
/// # Errors
/// Refuses an epic that isn't in its resolution, and a launch that it didn't name.
/// What holds it is kept for the session.
pub fn resolve(args: &GrandReviewArgs) -> Verb {
    let run = Run::open(&args.run)?;
    let cycle = cycle(&run)?;
    let panel = Panel::shipped()?;
    let does = Does {
        harms: &left,
        freeze: &|run, dir, before| {
            with_forge(&run.epic(), async |forge, _| {
                epic_check::freeze(forge, run, dir, before).await
            })
        },
        calls: &|trees, went, act| with_calls(&run, (cycle, &panel), trees, went, act),
    };
    resolve_at(&run, &args.lost, &does, (&job_pace(), &Run::settings()?))
}

/// What the review's records call serious and open now that its last cycle is over.
fn left(run: &Run) -> Result<Vec<Left>, String> {
    let due = course(run)?.due.into_iter();
    let mut all = due.filter_map(|it| match it {
        Action::Resolve(harms) => Some(harms),
        _ => None,
    });
    all.next()
        .ok_or_else(|| "the review's last cycle is not over".to_owned())
}

/// Whether the resolution can have a question for the driver.
///
/// # Errors
/// Names a record that can't be read.
pub(super) fn is_open(run: &Run, cycle: u8) -> Result<bool, String> {
    let stand = standing(run, &epic_driver::dir(run, cycle), WORK)?;
    Ok(stand.is_some_and(|it| !it.done))
}

fn cycle(run: &Run) -> Result<u8, String> {
    // Work can land in the closing too, and its check can find something.
    let is_due = |at: &Position| matches!(at.phase, Phase::Resolution | Phase::Closing);
    let at = progress::of_run(run)?.map(|it| it.position).filter(is_due);
    Ok(at
        .ok_or("the epic is neither in its resolution nor in its closing")?
        .cycle)
}

pub(super) fn resolve_at(
    run: &Run,
    count: &[String],
    does: &Does<'_>,
    (pace, settings): (&Pace, &Settings),
) -> Verb {
    let cycle = cycle(run)?;
    let (dir, _held) = in_turn(run, cycle)?;
    let own = folder(run);
    fs::create_dir_all(&own).map_err(|error| unread(&own, &error))?;
    if !count.is_empty() {
        return count_lost(run, &dir, WORK, count);
    }
    if !is_open(run, cycle)? {
        // From here on the driver can be asked, in the closing too.
        keep(run, &dir, WORK, Standing::asking(Vec::new()))?;
    }
    let now = through_outages(run, (cycle, &dir), WORK, pace, |before| {
        let (folder, moves) = (epic_snapshot::folder(run), relocating::moves(run)?);
        let (snapshot, map) = read(run, cycle, &moves)?;
        let job = Job {
            run,
            cycle,
            epic: run.epic(),
            root: folder.join(REVIEWS),
            folder,
            snapshot,
            map,
            moves,
            panel: Panel::shipped()?,
            does,
            pace,
            told: Mutex::new(BTreeMap::new()),
        };
        let now = job.go(&begins(run, settings, pace, cycle), &lost(&dir)?)?;
        Ok(answered_again(WORK, before, now))
    });
    stands(run, (cycle, &dir), WORK, now)
}

/// What the last search froze, by the names of the projects after `moves`.
fn read(run: &Run, cycle: u8, moves: &[(String, String)]) -> Result<(Snapshot, Map), String> {
    let cycle = epic_snapshot::searched(run, cycle);
    let (snapshot, map) = epic_snapshot::mapped(run, cycle, moves)?;
    Ok((renamed(&snapshot, moves)?, renamed(&map, moves)?))
}

/// One work that goes on beside the others, and what came of it.
enum Task<'a> {
    Weigh(Asking<'a>),
    Check(u16, Owing, Frozen),
}

pub(super) enum Said {
    /// The events that follow, in their order.
    Events(Vec<Event>),
    Asked(Vec<Asked>),
    Held(Held),
}

/// What a question shows of the epic. It is kept, so that the question stays the
/// same while others land.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Inputs {
    before: String,
    landed: Vec<Landed>,
}

/// One question to the three.
struct Asking<'a> {
    name: String,
    series: &'a Series,
    open: Vec<Open>,
    also: Vec<Open>,
    options: Vec<Choice>,
    leaving: bool,
    inputs: Inputs,
    /// The code as it was when it was asked, with what earlier choices left in it.
    frozen: Frozen,
}

/// The answer of one negotiator.
struct Judged {
    call: CallId,
    weighed: Weighed,
}

impl AsRef<CallId> for Judged {
    fn as_ref(&self) -> &CallId {
        &self.call
    }
}

/// What the forge's part of a turn came to.
#[derive(Default)]
struct Carried {
    /// The waiting rows of what ended.
    over: BTreeSet<String>,
    events: Vec<Event>,
    /// The operations whose changes are there and wait for their check.
    ready: Vec<(u16, Vec<String>)>,
    lines: Vec<String>,
    held: Option<String>,
}

struct Job<'a> {
    run: &'a Run,
    cycle: u8,
    epic: String,
    /// That of the epic's review.
    folder: PathBuf,
    root: PathBuf,
    snapshot: Snapshot,
    map: Map,
    moves: Vec<(String, String)>,
    panel: Panel,
    does: &'a Does<'a>,
    pace: &'a Pace,
    /// The driver's open questions, by the work that asks.
    told: Mutex<BTreeMap<String, Vec<Asked>>>,
}

impl Job<'_> {
    fn go(&self, begin: &Begin<'_>, lost: &[Launched]) -> Result<Standing, String> {
        let mut ledger = ledger(self.run)?;
        let (since, mut lines) = (self.pace.now(), Vec::new());
        if ledger.state()?.series.is_none() {
            match self.inventory()? {
                Ok(harms) => {
                    let late = late(self.run)?.len();
                    ledger = self.add(ledger, vec![Event::Froze { harms }])?;
                    self.took(late)?;
                }
                Err(asked) => return Ok(Standing::asking(vec![asked])),
            }
        }
        loop {
            ledger = self.discoveries(ledger)?;
            let state = ledger.state()?;
            if state.is_over() {
                return Ok(Standing::over().telling(lines));
            }
            let carried = self.carried(&state)?;
            for line in carried.lines {
                // How long a creation is waited for matters to nobody later.
                if !line.starts_with("wait\t") && !lines.contains(&line) {
                    lines.push(line);
                }
            }
            if !carried.events.is_empty() {
                ledger = self.add(ledger, carried.events)?;
                continue;
            }
            let mut tasks = Vec::new();
            for due in state.due() {
                if let Due::Ask {
                    series,
                    open,
                    also,
                    options,
                    leaving,
                } = due
                {
                    tasks.push(Task::Weigh(self.asking(
                        series,
                        (open, also),
                        (options, leaving),
                    )?));
                }
            }
            // One after another: a check has to know what the last one found. One that
            // began goes on first.
            let is_begun = |(number, _): &(u16, Vec<String>)| {
                let place = operation(&self.epic, *number);
                self.dir(&place).join(OWING).exists()
            };
            let mut ready = carried.ready;
            ready.sort_by_key(|it| !is_begun(it));
            if !ready.is_empty() {
                let (number, prs) = ready.remove(0);
                let (owing, frozen) = self.owing(&state, (number, prs), &ready)?;
                tasks.push(Task::Check(number, owing, frozen));
            }
            let said = if tasks.is_empty() {
                Vec::new()
            } else {
                self.at_once(&tasks, &state, (begin, lost))?
            };
            let (mut events, mut asked, mut held) = (Vec::new(), Vec::new(), None);
            for one in said {
                match one {
                    Said::Events(all) => events.push(all),
                    Said::Asked(all) => asked.extend(all),
                    Said::Held(why) => held = Some(why.or_before(held)),
                }
            }
            if !events.is_empty() {
                for one in events {
                    ledger = self.add(ledger, one)?;
                }
                continue;
            }
            let uncertain = carried.held.as_deref() == Some(UNCERTAIN);
            if uncertain
                && (asked.is_empty() && held.is_none())
                && self.pace.now() - since < PENDING_SECONDS
            {
                with_forge(&self.epic, async |_, _| {
                    self.pace.sleep(EVERY_SECONDS).await;
                    Ok(())
                })?;
                continue;
            }
            let mut now = match (held, carried.held) {
                (Some(held), _) => waiting(self.run, &Stand::Held(held))?,
                (None, Some(why)) if asked.is_empty() => Standing::held(&why, Vec::new()),
                _ => Standing::asking(Vec::new()),
            };
            now.questions = asked;
            return Ok(now.telling(lines));
        }
    }

    /// Put `events` on record, before anything follows from them.
    fn add(&self, ledger: Resolution, events: Vec<Event>) -> Result<Resolution, String> {
        let ledger = ledger.with(events)?;
        save(&folder(self.run), LEDGER, &ledger)?;
        Ok(ledger)
    }

    fn took(&self, count: usize) -> Result<(), String> {
        write_atomic(&folder(self.run).join(LATE), &format!("{count}\n"))
    }

    fn records(&self) -> Records<'_> {
        Records {
            folder: &self.folder,
            root: &self.root,
            moves: &self.moves,
            epic: &self.epic,
        }
    }

    // ---- questions to the driver ---------------------------------------

    /// What the driver said to the question `name`, checked by `take`, or the
    /// question. An answer with a fault is asked for again under another name, with
    /// the fault.
    fn driver<T>(
        &self,
        name: &str,
        text: &str,
        take: impl Fn(&str) -> Result<T, String>,
    ) -> Result<Result<T, Asked>, String> {
        let dir = epic_driver::dir(self.run, self.cycle);
        let mut fault = None;
        for version in 1.. {
            let name = format!("{name}-{version}");
            if let Some(answer) = read_optional_text(&dir.join(answer_file(WORK, &name)))? {
                match take(&answer) {
                    Ok(taken) => return Ok(Ok(taken)),
                    Err(why) => fault = Some(why),
                }
                continue;
            }
            let file = dir.join(format!("request-{WORK}-{name}.md"));
            let again = fault.map_or_else(String::new, |why| {
                format!("\n# Your last answer\n\nIt was refused. Answer anew: {why}\n")
            });
            write_atomic(&file, &format!("{text}{again}"))?;
            return asked(self.run, &name, &file).map(Err);
        }
        Err("the driver gave no answer".to_owned())
    }

    /// Tell the driver of `questions` of the work `of` while others still go on.
    fn tell(&self, of: &str, questions: Vec<Asked>) -> Result<(), String> {
        let all = {
            let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
            told.insert(of.to_owned(), questions);
            told.values().flatten().cloned().collect()
        };
        let dir = epic_driver::dir(self.run, self.cycle);
        keep(self.run, &dir, WORK, Standing::asking(all))
    }

    // ---- the inventory --------------------------------------------------

    /// The first inventory, once the driver has said what belongs together.
    fn inventory(&self) -> Result<Result<Vec<Harm>, Asked>, String> {
        let left = (self.does.harms)(self.run)?;
        let open = self.open(&left)?;
        if open.is_empty() {
            return Ok(Ok(Vec::new()));
        }
        // The last cycle's repairs are in the code by now.
        let place = place(&self.epic, "harms");
        let frozen = self.freeze(&place, &self.reviewed())?;
        let trees = &frozen.trees;
        let is_there = |path: &TreePath| fs::symlink_metadata(trees.join(path.as_str())).is_ok();
        let inventory = Inventory {
            open: &open,
            is_there: &is_there,
        };
        let request = inventory.request()?;
        let text = with_code(&request.text, trees);
        let related = self.driver("harms", &text, |answer| {
            let taken = inventory.take(&request, answer);
            taken.map_err(|fault| fault.to_string())
        })?;
        let landed = self.landed(&frozen)?;
        Ok(related.map(|all| {
            let harms = all.into_iter().map(|one| Harm {
                open: (open.iter())
                    .filter(|it| one.defects.contains(it.key().0))
                    .cloned()
                    .collect(),
                touches: self.touched(one.paths.iter().map(TreePath::as_str), &landed),
            });
            harms.collect()
        }))
    }

    /// The epic's projects by now: those of its last search, and each that it has gone into
    /// since, also while this job runs.
    fn projects(&self) -> Result<Vec<String>, String> {
        let landed = landed::of_run(self.run)?.unwrap_or_default();
        let searched = self.snapshot.revisions.iter().map(|it| it.project.clone());
        let all = searched.chain(landed.targets.into_iter().map(|it| it.project));
        let all: BTreeSet<String> = all.collect();
        Ok(all.into_iter().collect())
    }

    fn audience<'p>(&'p self, projects: &'p [String]) -> Audience<'p> {
        Audience {
            projects,
            closed: &self.snapshot.closed,
        }
    }

    /// What of `left` each project was told.
    fn open(&self, left: &[Left]) -> Result<Vec<Open>, String> {
        let read = self.records().read()?;
        let projects = self.projects()?;
        let mut all = Vec::new();
        for harm in left {
            if harm.findings.is_empty() {
                // Whose check has it: that of late work, or of a cycle's repairs.
                let has = |all: &[Left]| all.iter().any(|it| it.defect == harm.defect);
                let late = read.late_checked.iter().rfind(|it| has(&it.harms));
                let repairs = read.verified.iter().rfind(|it| has(&it.left));
                let repairs = repairs.into_iter().flat_map(|it| &it.repairs);
                let mut prs: Vec<String> = repairs.flat_map(|it| it.prs.clone()).collect();
                prs.extend(late.into_iter().flat_map(|it| it.prs.clone()));
                all.extend(found_late(harm, &prs, self.audience(&projects)));
                continue;
            }
            for reference in &harm.findings {
                let finding = named(&read.findings, reference);
                let finding = finding.ok_or_else(|| format!("{reference} is not on record"))?;
                all.push(Open {
                    unworded: false,
                    project: reference.project.clone(),
                    finding: Finding {
                        severity: harm.severity,
                        private: harm.private,
                        ..finding.clone()
                    },
                });
            }
        }
        Ok(all)
    }

    /// The harm's documentation that landed all of `prs`, whether its record has them yet
    /// or not: what a check found in them is no later discovery.
    fn note_of(&self, state: &State, prs: &[String]) -> Result<Option<u16>, String> {
        let all = state.series.iter().flatten().flat_map(|it| &it.operations);
        for one in all.filter(|it| it.choice == Choice::Document) {
            let own = self.prs_of(&steps_of(self.run, one.number)?)?;
            if !prs.is_empty() && prs.iter().all(|it| own.contains(it)) {
                return Ok(Some(one.number));
            }
        }
        Ok(None)
    }

    /// Take in what the checks of late work found since.
    fn discoveries(&self, mut ledger: Resolution) -> Result<Resolution, String> {
        let all = late(self.run)?;
        let projects = self.projects()?;
        for (at, one) in all.iter().enumerate().skip(taken_late(self.run)?) {
            for harm in &one.harms {
                let prs = if harm.prs.is_empty() {
                    &one.prs
                } else {
                    &harm.prs
                };
                let open = found_late(harm, &one.prs, self.audience(&projects));
                let state = ledger.state()?;
                let open = state.news(open);
                if open.is_empty() {
                    continue;
                }
                // What was there before, or that nobody could tell, was brought by nothing.
                let is_brought = !harm.older && !harm.unshown;
                let of = if is_brought {
                    self.note_of(&state, prs)?
                } else {
                    None
                };
                let found = Event::Found {
                    of,
                    harm: Harm {
                        open,
                        // Nobody has said where it lies.
                        touches: BTreeSet::new(),
                    },
                    change: match &prs[..] {
                        [only] if is_brought => Some(only.clone()),
                        _ => None,
                    },
                };
                ledger = self.add(ledger, vec![found])?;
            }
            self.took(at + 1)?;
        }
        Ok(ledger)
    }

    /// Every PR of the epic that landed, with those that were built on it and the
    /// paths that it changed, below the names of their trees. `None` where neither a
    /// record nor `frozen` tells them.
    fn landed(&self, frozen: &Frozen) -> Result<Vec<Changed>, String> {
        let landed = landed::of_run(self.run)?.unwrap_or_default();
        let mut names = Vec::new();
        let mut paths = Vec::new();
        for one in &landed.landings {
            names.push((one.pr.clone(), one.project().to_owned(), one.step.clone()));
            let read = self
                .snapshot
                .gathered
                .changes
                .iter()
                .find(|it| it.pr == one.pr);
            if let Some(read) = read {
                let own = read.paths.iter().map(|it| it.path.as_str().to_owned());
                paths.push(Some(own.collect()));
                continue;
            }
            // One that came in with another PR is known by that one's change.
            let outer = one.within.as_ref().and_then(|it| landed.get(it));
            let of = outer.unwrap_or(one);
            let tree = tree_name(of.project(), &of.branch);
            paths.push(match &of.paths.names {
                Some(names) => Some(names.iter().map(|it| format!("{tree}/{it}")).collect()),
                None if of.paths.count == 0 && !matches!(of.sure, Sure::Unknown(_)) => {
                    Some(Vec::new())
                }
                None => {
                    let pr = std::slice::from_ref(&one.pr);
                    let read = in_git(|| epic_check::touched(&landed, frozen, &one.step, pr));
                    let read = read.ok();
                    read.map(|all| all.iter().map(|it| it.as_str().to_owned()).collect())
                }
            });
        }
        let table = self.run.table()?;
        let blocked_by = table.steps.iter();
        let blocked_by = blocked_by.map(|it| (it.name.clone(), it.blocked_by.clone()));
        let all = built_on(&names, &blocked_by.collect());
        Ok(all.into_iter().zip(paths).collect())
    }

    fn touched<'p>(
        &self,
        paths: impl IntoIterator<Item = &'p str>,
        landed: &[Changed],
    ) -> BTreeSet<String> {
        let interfaces = self.map.interfaces.all();
        touches(paths, interfaces, landed)
    }

    // ---- what is done about a harm --------------------------------------

    fn asking<'s>(
        &self,
        series: &'s Series,
        (open, also): (Vec<Open>, Vec<Open>),
        (options, leaving): (Vec<Choice>, bool),
    ) -> Result<Asking<'s>, String> {
        let keys = |all: &[Open]| -> Vec<(String, String, bool)> {
            let each = all.iter().map(|it| {
                let (name, project) = it.key();
                (name.to_string(), project.to_owned(), it.finding.private)
            });
            each.collect()
        };
        // Another text only when something else is to be judged.
        let of = (keys(&open), keys(&also), &options, leaving);
        let of = serde_json::to_string(&of).map_err(|error| error.to_string())?;
        let name = format!(
            "{}-{}-{}",
            series.name,
            series.operations.len() + 1,
            &Digest::of(&of).as_str()[..8]
        );
        let place = place(&self.epic, &name);
        let dir = self.dir(&place);
        let path = dir.join(INPUTS);
        let (inputs, frozen) = if let Some(text) = read_optional_text(&path)? {
            let inputs: Inputs = serde_json::from_str(&text)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            (inputs, self.freeze(&place, &[])?)
        } else {
            let frozen = self.freeze_anew(&place, &self.reviewed())?;
            let mut before = series.history();
            before.push_str(&self.told_before()?);
            for one in &series.operations {
                if matches!(one.outcome, Some(Ended::Unlanded(_))) {
                    for both in self.disputed(&steps_of(self.run, one.number)?)? {
                        let _ = writeln!(before, "\n{both}");
                    }
                }
            }
            let inputs = Inputs {
                before,
                landed: (self.landed(&frozen)?.into_iter())
                    .map(|(it, _)| it)
                    .collect(),
            };
            let text = serde_json::to_string_pretty(&inputs).map_err(|error| error.to_string())?;
            write_atomic(&path, &text)?;
            (inputs, frozen)
        };
        Ok(Asking {
            name,
            series,
            open,
            also,
            options,
            leaving,
            inputs,
            frozen,
        })
    }

    /// The folder of the check or question at `place`.
    fn dir(&self, place: &Place) -> PathBuf {
        self.records().dir(place)
    }

    /// The epic's exit criteria: id and text. The text is that of the map, which has what a
    /// later comment decided. A criterion that no longer applies is none.
    fn criteria(&self) -> Vec<(String, String)> {
        let own = self.snapshot.criteria.iter();
        let own = own.filter(|it| it.source == self.epic);
        let text = |it: &Criterion| {
            let rows = self.map.requirements.iter();
            let ids: Vec<&String> = (rows.filter(|row| row.criteria.contains(&it.id)))
                .map(|row| &row.id)
                .collect();
            let all = self.map.ledger.obligations.iter();
            let all = all.filter(|one| one.status != Status::NotApplicable);
            let demanded: Vec<&str> = (all.filter(|one| ids.contains(&&one.id)))
                .map(|one| one.requirement.as_str())
                .collect();
            (!demanded.is_empty()).then(|| (it.id.clone(), demanded.join("; ")))
        };
        own.filter_map(text).collect()
    }

    /// Those of its projects that the three read for a question.
    fn projects_in(&self, frozen: &Frozen) -> Result<Vec<String>, String> {
        let read = self.today(frozen)?;
        let read: BTreeSet<String> = read.iter().filter_map(|it| project_in(&it.of)).collect();
        Ok(read.into_iter().collect())
    }

    /// Have all `tasks` go on at the same time.
    fn at_once(
        &self,
        tasks: &[Task<'_>],
        state: &State,
        (begin, lost): (&Begin<'_>, &[Launched]),
    ) -> Result<Vec<Said>, String> {
        let act = |calls: &Calls<'_>| {
            let all = at_once(tasks, |task| match task {
                Task::Weigh(asking) => self.weigh(asking, calls),
                Task::Check(number, owing, frozen) => {
                    self.check(*number, (owing, frozen), state, calls)
                }
            });
            all.into_iter().collect()
        };
        let trees = |call: &CallId| {
            let own = tasks.iter().find_map(|task| match task {
                Task::Check(_, owing, frozen) => {
                    (owing.place == call.place).then_some(&frozen.trees)
                }
                Task::Weigh(asking) => {
                    (place(&self.epic, &asking.name) == call.place).then_some(&asking.frozen.trees)
                }
            });
            own.cloned()
                .ok_or_else(|| format!("{call} belongs to no work"))
        };
        (self.does.calls)(&trees, (begin, lost), &act)
    }

    /// Have the three judge what is left for a harm.
    fn weigh(&self, asking: &Asking<'_>, calls: &Calls<'_>) -> Result<Said, String> {
        let (criteria, projects) = (self.criteria(), self.projects_in(&asking.frozen)?);
        let question = Question {
            harm: &asking.series.name,
            open: &asking.open,
            also: &asking.also,
            change: asking.series.change.as_deref(),
            options: &asking.options,
            leaving: asking.leaving,
            before: &asking.inputs.before,
            audience: self.audience(&projects),
            landed: &asking.inputs.landed,
            criteria: &criteria,
        };
        let mut material = material(&self.snapshot, &self.map, &BTreeMap::new())?;
        let frozen = &asking.frozen;
        add_architecture(
            &mut material,
            (&self.snapshot, &frozen.trees),
            &frozen.changes,
        )?;
        let place = place(&self.epic, &asking.name);
        let dir = self.dir(&place);
        keep_evidence(&dir, &material)?;
        let request = question.request(&Party::new(DRIVER)?)?;
        let text = with_evidence(&request.text, &frozen.trees, &dir.join(EVIDENCE));
        let own = self.driver(&asking.name, &text, |answer| {
            let taken = question.take(&request, answer);
            taken.map_err(|fault| fault.to_string())
        })?;
        if let Err(asked) = &own {
            self.tell(&asking.name, vec![asked.clone()])?;
        }
        let keeper = Keeper {
            root: &self.root,
            subject: &self.epic,
            unit: &place.unit,
        };
        let several = Several {
            place: &place,
            duty: Duty::Position,
            keeper: &keeper,
            panel: &self.panel,
            calls,
        };
        let roles = [Party::new(GENERIC)?, Party::new(PEER)?];
        let others = several.answers(&roles, &|dir, call, runs_on, lost| {
            let role = call.stands_for.as_ref().unwrap_or(&call.reviewer);
            let request = question.request(role)?;
            let bound = Digest::of(&request.text);
            let work = Work {
                dir,
                call,
                runs_on,
                bound: bound.as_str(),
                files: &|launch, refused| files(&request, &material, launch, refused),
                read: &|reply| {
                    Ok(Judged {
                        call: reply.of.call.clone(),
                        weighed: question.take(&request, &reply.answer)?,
                    })
                },
                lost,
                holds: &|session| (calls.holds)(session),
                ledger: calls.ledger,
                most: ATTEMPTS,
                restored: &|_| Ok(None),
            };
            drive(&work, &mut |call, launch, stage| {
                (calls.launch)(call, launch, stage)
            })
        })?;
        let others = match others {
            Ok(others) => others,
            Err(held) => return Ok(Said::Held(held)),
        };
        let own = match own {
            Ok(own) => own,
            Err(asked) => return Ok(Said::Asked(vec![asked])),
        };
        let mut weighed = vec![own];
        weighed.extend(others.into_iter().map(|it| it.weighed));
        let choice = chosen(&weighed, &asking.options);
        Ok(Said::Events(vec![Event::Judged {
            series: asking.series.name.clone(),
            touches: self.touched_by(&weighed, choice, &asking.frozen)?,
            weighed,
            read: self.today(&asking.frozen)?,
        }]))
    }

    /// Where the plans for `choice` lie.
    fn touched_by(
        &self,
        weighed: &[Weighed],
        choice: Option<Choice>,
        frozen: &Frozen,
    ) -> Result<BTreeSet<String>, String> {
        let mut paths = Vec::new();
        let read = self.today(frozen)?;
        for plan in choice.map_or(&[][..], |it| plans(weighed, it)) {
            let own = |it: &&Revision| project_in(&it.of).as_ref() == Some(&plan.project);
            let mut own = read.iter().filter(own).peekable();
            if own.peek().is_none() {
                // Nobody can tell where it lies, so it may meet every other.
                return Ok(BTreeSet::new());
            }
            for tree in own {
                let lines = plan.changes.iter();
                paths.extend(lines.map(|it| format!("{}/{}", tree.of, it.path())));
            }
        }
        let landed = self.landed(frozen)?;
        Ok(self.touched(paths.iter().map(String::as_str), &landed))
    }

    // ---- the check of a remedy ------------------------------------------

    /// What the last check said and what the owners of those of `steps` say that hold it
    /// wrong. It can be private, so only whoever judges next is told.
    fn disputed(&self, steps: &[Step]) -> Result<Vec<String>, String> {
        let mut all = Vec::new();
        for step in steps {
            let check = fell_short::last_said(self.run, step)?;
            if !check.is_empty()
                && let Some(evidence) = fell_short::disputed(self.run, step)?
            {
                let of = repaired_by(step).into_iter().map(|it| it.to_string());
                let of = format!("{}, for {},", step.name, of.collect::<Vec<_>>().join(", "));
                all.push(said(&check) + &disputed(&of, &evidence));
            }
        }
        Ok(all)
    }

    /// What the check of operation `number` reads. It is fixed once.
    fn owing(
        &self,
        state: &State,
        (number, prs): (u16, Vec<String>),
        ready: &[(u16, Vec<String>)],
    ) -> Result<(Owing, Frozen), String> {
        let place = operation(&self.epic, number);
        let dir = self.dir(&place);
        // By the names that the projects had then, as the branches are.
        if let Some(owing) = written::<Owing>(&dir.join(OWING))? {
            return Ok((owing, self.freeze(&place, &[])?));
        }
        let all = state.series.iter().flatten().flat_map(|it| &it.operations);
        let own = all.into_iter().find(|it| it.number == number);
        let own = own.ok_or_else(|| format!("nobody chose operation {number}"))?;
        // All that landed since it was chosen, so its own change too, whatever was
        // checked meanwhile.
        let frozen = self.freeze_anew(&place, &own.read)?;
        let all = state.series.iter().flatten().flat_map(|it| &it.operations);
        let others = all.filter(|it| it.number != number && it.choice != Choice::Document);
        let mut beside = BTreeSet::new();
        for one in others {
            // What is under review has landed nothing yet.
            let mut steps = steps_of(self.run, one.number)?;
            steps.retain(|it| it.state.is_finished());
            beside.extend(self.prs_of(&steps)?);
            beside.extend(one.prs.iter().cloned());
        }
        beside.extend(ready.iter().flat_map(|(_, prs)| prs.iter().cloned()));
        let steps = steps_of(self.run, number)?;
        let works = steps.iter().flat_map(|step| {
            let own = step.mr.iter().filter(|it| prs.contains(it));
            own.map(|pr| (step.name.as_str(), pr.as_str()))
        });
        let landed = landed::of_run(self.run)?.unwrap_or_default();
        let works: Vec<(&str, &str)> = works.collect();
        let kept = epic_check::is_any_kept(self.run, steps.iter().map(|it| it.name.as_str()))?;
        let (left, leaves) = epic_check::left(self.run, &self.run.table()?, &landed, &works)?;
        let commits = |pr: String| {
            let own = landed.landings.iter().find(|it| it.pr == pr);
            match own.and_then(|it| it.range()) {
                Some((before, last)) => format!("{pr} (`{before}..{last}`)"),
                None => pr,
            }
        };
        let beside = beside.into_iter().map(commits).collect();
        let mut described = epic_check::described(self.run, &prs)?;
        epic_check::with_messages(&mut described, Some(&self.snapshot), (&landed, &frozen))?;
        let owing = Owing {
            described,
            place,
            revisions: frozen.revisions.clone(),
            prs,
            targets: own.targets.clone(),
            criteria: self.criteria(),
            left,
            leaves,
            beside,
            kept,
            disputed: self.disputed(&steps)?,
        };
        save(&dir, OWING, &owing)?;
        Ok((owing, frozen))
    }

    /// The target branches as the check or question at `place` reads them, with what
    /// changed since `before`.
    fn freeze(&self, place: &Place, before: &[Revision]) -> Result<Frozen, String> {
        (self.does.freeze)(self.run, &self.dir(place).join(FROZEN), before)
    }

    /// As [`Self::freeze`], for what nobody has read yet: more can have landed since.
    fn freeze_anew(&self, place: &Place, before: &[Revision]) -> Result<Frozen, String> {
        let trees = self.dir(place).join(FROZEN);
        if trees.exists() {
            fs::remove_dir_all(&trees).map_err(|error| unread(&trees, &error))?;
        }
        self.freeze(place, before)
    }

    /// The commits of the target branches that the last cycle read.
    fn reviewed(&self) -> Vec<Revision> {
        let read = self.snapshot.revisions.iter();
        read.map(Pinned::revision).collect()
    }

    /// What `frozen` holds, by the names that the projects have now.
    fn today(&self, frozen: &Frozen) -> Result<Vec<Revision>, String> {
        let since = self.moves.get(frozen.moves..);
        renamed(
            &frozen.revisions,
            since.ok_or("the run lost a change of name")?,
        )
    }

    fn check(
        &self,
        number: u16,
        (owing, frozen): (&Owing, &Frozen),
        state: &State,
        calls: &Calls<'_>,
    ) -> Result<Said, String> {
        // All by the names that the projects had when it was frozen.
        let moves = self.moves.split_at_checked(frozen.moves);
        let (moves, since) = moves.ok_or("the run lost a change of name")?;
        let (snapshot, map) = read(self.run, self.cycle, moves)?;
        let records = Records {
            moves,
            epic: &owing.place.subject,
            ..self.records()
        };
        let merged = Merged {
            records: &records,
            panel: &self.panel,
            snapshot: &snapshot,
            map: &map,
            changes: &frozen.changes,
            trees: &frozen.trees,
            described: &owing.described,
        };
        let (repairs, note) = (owing.repairs()?, owing.note());
        let of = Check {
            place: &owing.place,
            roles: &[GENERIC, PEER],
            repairs: &repairs,
            note: &note,
            kept: owing.is_kept(),
            leaves: &owing.leaves,
        };
        let name = |one: &str| format!("x{number}-{one}");
        loop {
            let (outcome, findings) = match merged.worded(&of, calls)? {
                Ok(outcome) => outcome,
                Err(Stand::Asked(all)) => {
                    let mut open = Vec::new();
                    for one in &all {
                        let text = with_evidence(
                            &super::read_file(&one.file)?,
                            &frozen.trees,
                            &beside(&one.file),
                        );
                        let taken = self.driver(&name(&one.name), &text, |answer| {
                            take_judgment(&records, &owing.place, &one.name, answer)
                        })?;
                        open.extend(taken.err());
                    }
                    if open.len() < all.len() {
                        continue;
                    }
                    return Ok(Said::Asked(open));
                }
                Err(Stand::Held(held)) => return Ok(Said::Held(held)),
                Err(Stand::Done(_)) => return Err("a check gives no round's result".to_owned()),
            };
            let findings = renamed(&findings, since)?;
            let told = (&outcome.verdicts[..], &outcome.confirmed[..], &findings[..]);
            let place = operation(&self.epic, number);
            let before = past(&self.records().before(Some(&place))?)?;
            let before: Vec<_> = before.into_iter().flat_map(|it| it.findings).collect();
            let owing = renamed(owing, since)?;
            // Read after the check's branches, so none that it read is missing.
            let projects = self.projects()?;
            let audience = self.audience(&projects);
            let events = owing.events(number, told, &before, (state, audience))?;
            return Ok(Said::Events(events));
        }
    }

    // ---- the forge ------------------------------------------------------

    /// Take every operation as far as the forge lets it go now.
    fn carried(&self, state: &State) -> Result<Carried, String> {
        let mut carried = Carried::default();
        let due: Vec<(&Series, &Operation)> = (state.due().into_iter())
            .filter_map(|it| match it {
                Due::Carry { series, operation } => Some((series, operation)),
                Due::Ask { .. } => None,
            })
            .collect();
        if due.is_empty() {
            return Ok(carried);
        }
        if let Some(why) = stops(self.run) {
            carried.held = Some(why);
            return Ok(carried);
        }
        with_forge(&self.epic, async |forge, _| {
            for (series, operation) in due {
                let done = if operation.choice == Choice::Document {
                    self.documented(forge, series, operation, &mut carried)
                        .await
                } else {
                    self.remedied(forge, series, operation, &mut carried).await
                };
                // The others go on.
                if let Err(why) = done {
                    carried.held.get_or_insert(why);
                }
            }
            Ok(())
        })?;
        // A question's settle waits for the loop's ledger with a runtime of its own.
        for row in &carried.over {
            let why = "the resolution went on to its next choice";
            settle_two(self.run, row, None, Some(why), self.pace)?;
        }
        Ok(carried)
    }

    /// See that `operation` has its children, and give their steps. `None` while
    /// nobody knows whether an issue was made.
    async fn children(
        &self,
        forge: &dyn RunForge,
        (series, operation): (&Series, &Operation),
        carried: &mut Carried,
    ) -> Result<Option<Vec<Step>>, String> {
        let steps = steps_of(self.run, operation.number)?;
        let mut read = self.reviewed();
        let known: Vec<String> = read.iter().map(|it| it.of.clone()).collect();
        // A project that no search read stands as the three read it.
        let new = operation.read.iter().filter(|it| !known.contains(&it.of));
        read.extend(new.cloned());
        let Some(handed) = operation.children(series, &self.epic, &read)? else {
            return Ok(Some(steps));
        };
        let own = steps.iter().filter(|it| !repaired_by(it).is_empty());
        let own = own.count();
        if own > handed.findings.len() {
            // One of its projects became private since, and has no child any more.
            return Ok(Some(steps));
        }
        let projects = self.projects()?;
        let reviewed = Reviewed {
            place: &handed.grouping.place,
            all: &handed.findings,
            audience: self.audience(&projects),
            // An operation counts on no repair of a cycle.
            searched: &Searched::default(),
        };
        if own == handed.findings.len() && steps.iter().all(|it| it.state.is_finished()) {
            return Ok(Some(steps));
        }
        let all = self.folder.join(REPAIRS);
        fs::create_dir_all(&all).map_err(|error| unread(&all, &error))?;
        // `grand-check` files there too, and neither would see the other's children.
        let _one = held_in_turn(&all)?;
        let (filed, lines) = file_groups(forge, self.run, &reviewed, &handed.grouping).await?;
        carried.lines.extend(lines);
        if filed {
            return steps_of(self.run, operation.number).map(Some);
        }
        carried.held.get_or_insert_with(|| UNCERTAIN.to_owned());
        Ok(None)
    }

    async fn remedied(
        &self,
        forge: &dyn RunForge,
        series: &Series,
        operation: &Operation,
        carried: &mut Carried,
    ) -> Result<(), String> {
        let place = grand_review::operation(&self.epic, operation.number);
        if self.dir(&place).join(OWING).exists() {
            // Its check began, and its record has all that it landed. If that can't be
            // read, no other check begins either.
            carried.ready.push((operation.number, Vec::new()));
            return Ok(());
        }
        let Some(steps) = self.children(forge, (series, operation), carried).await? else {
            return Ok(());
        };
        let merged = self.taken_back(forge, (&steps, false), carried).await?;
        let steps = steps_of(self.run, operation.number)?;
        if steps.iter().any(|it| !it.state.is_finished()) {
            return Ok(());
        }
        let mut prs = self.prs_of(&steps)?;
        for step in &steps {
            // What a landed one says was repaired there, with no PR (#10685).
            prs.extend(own_text::replaced(self.run, &step.name)?);
        }
        prs.extend(merged);
        let mut seen = BTreeSet::new();
        prs.retain(|it| seen.insert(it.clone()));
        if !prs.is_empty() {
            carried.ready.push((operation.number, prs));
            return Ok(());
        }
        let why = if steps.iter().any(|it| it.state == StepState::Dropped) {
            "its child was dropped, such as for an approval that nobody has given"
        } else {
            "its children ended and landed nothing"
        };
        carried.events.push(Event::Unlanded {
            number: operation.number,
            why: why.to_owned(),
        });
        Ok(())
    }

    /// The PRs that `steps` landed.
    fn prs_of(&self, steps: &[Step]) -> Result<Vec<String>, String> {
        let landed = landed::of_run(self.run)?.unwrap_or_default();
        let mut all = Vec::new();
        for step in steps {
            let own = landed.landings.iter().filter(|it| it.step == step.name);
            let mut own: Vec<String> = own.map(|it| it.pr.clone()).collect();
            if own.is_empty() && step.state != StepState::Dropped {
                own.clone_from(&step.mr);
                own.extend(already_done::of(&step.note).map(str::to_owned));
            }
            all.extend(own);
        }
        Ok(all)
    }

    /// End each of `steps` that can't go on without a person, and see that no PR of a
    /// dropped one lands any more, whoever dropped it. Gives those of their PRs that
    /// merged. A step of which everything merged goes on to its landing. One that waits
    /// for a dropped one never starts, so it ends too. With `all` each of them ends.
    async fn taken_back(
        &self,
        forge: &dyn RunForge,
        (steps, all): (&[Step], bool),
        carried: &mut Carried,
    ) -> Result<Vec<String>, String> {
        let names: Vec<&String> = steps.iter().map(|it| &it.name).collect();
        let mut landed = Vec::new();
        let mut gone: BTreeSet<&str> = BTreeSet::new();
        // What waits comes after what it waits for.
        let mut left: Vec<&Step> = steps.iter().collect();
        while !left.is_empty() {
            let waits = |it: &&Step| {
                let mut on = it.blocked_by.iter().map(|it| reference_step(it).0);
                on.any(|on| left.iter().any(|it| it.name == on))
            };
            let next = left.iter().position(|it| !waits(it)).unwrap_or(0);
            let step = left.remove(next);
            let is_dropped = step.state == StepState::Dropped;
            if step.state.is_finished() && !is_dropped {
                continue;
            }
            let mut rows = self.run.waiting()?;
            rows.retain(|row| row.holds.contains(&step.name));
            let mut on = step.blocked_by.iter().map(|it| reference_step(it).0);
            let mut is_barred = all || is_dropped || on.any(|on| gone.contains(on));
            for row in &rows {
                is_barred = is_barred || lifting::is_unmet(forge, self.run, row, &names).await?;
            }
            if !is_barred {
                continue;
            }
            // Nothing is closed when all of it is there already.
            let mut merged: Vec<String> = Vec::new();
            let prs = one_owner::known_prs(forge, self.run, step).await?;
            for pr in &prs {
                let state = forge.read_change(pr).await;
                let state = state.map_err(|why| format!("{pr}: {why}"))?.state;
                if state == ChangeState::Merged {
                    merged.push(pr.clone());
                }
            }
            for pr in &prs {
                if !merged.contains(pr) && closed(forge, pr).await? == ChangeState::Merged {
                    merged.push(pr.clone());
                }
            }
            if !is_dropped {
                if !merged.is_empty() && merged.len() == prs.len() {
                    continue;
                }
                let done = step_op(forge, self.run, &step.name, &Op::Drop).await?;
                carried.lines.extend(done.lines);
            }
            landed.extend(merged);
            gone.insert(&step.name);
            let only = |row: &&WaitingRow| row.holds.iter().all(|it| names.contains(&it));
            let over = rows.iter().filter(only).map(|it| it.reference.clone());
            carried.over.extend(over);
        }
        Ok(landed)
    }

    /// Tell people of the harm that `operation` leaves, as far as that goes now.
    async fn documented(
        &self,
        forge: &dyn RunForge,
        series: &Series,
        operation: &Operation,
        carried: &mut Carried,
    ) -> Result<(), String> {
        let before = match &operation.outcome {
            Some(Ended::Documented(writes)) => &writes[..],
            _ => &[],
        };
        let Some(steps) = self.children(forge, (series, operation), carried).await? else {
            return Ok(());
        };
        let mut writes: Vec<Write> = Vec::new();
        for (project, private) in operation.told_in() {
            let there = |means: Means| {
                let own = before.iter().filter(|it| it.project == project);
                own.clone()
                    .find(|it| it.means == means && it.there.is_ok())
                    .cloned()
            };
            let write = |means, there| Write {
                project: project.clone(),
                means,
                there,
            };
            if private {
                // Nothing public follows any more.
                let own = |it: &&Step| repaired_by(it).iter().any(|it| it.project == project);
                let issues = steps.iter().filter(own).filter_map(|it| it.issue.as_ref());
                let issues: BTreeSet<&String> = issues.collect();
                // So does nothing that holds the rest of its issue.
                let shared = |it: &&Step| it.issue.as_ref().is_some_and(|it| issues.contains(it));
                let own = steps.iter().filter(|it| own(it) || shared(it));
                let own: Vec<Step> = own.cloned().collect();
                self.taken_back(forge, (&own, true), carried).await?;
                if let Some(kept) = there(Means::Private) {
                    writes.extend([Means::Issue, Means::Docs].into_iter().filter_map(there));
                    writes.push(kept);
                    continue;
                }
                writes.extend([Means::Issue, Means::Docs].into_iter().filter_map(there));
                writes.push(write(
                    Means::Private,
                    Ok(self.kept(series, operation, &project)?),
                ));
                continue;
            }
            writes.push(match there(Means::Issue) {
                Some(there) => there,
                None => write(
                    Means::Issue,
                    self.issue(forge, (series, operation), &project).await?,
                ),
            });
            writes.push(match there(Means::Docs) {
                Some(there) => there,
                None => write(Means::Docs, self.docs(&steps, operation, &project)?),
            });
        }
        if !same_writes(&writes, before) {
            carried.events.push(Event::Documented {
                number: operation.number,
                writes: writes.clone(),
            });
        }
        // Once every child has ended, none of them writes any more.
        let is_over = steps.iter().all(|it| it.state.is_finished());
        if let Some(why) = writes.iter().find_map(|it| it.there.as_ref().err())
            && is_over
        {
            if carried.events.is_empty() && operation.may_go_on() {
                let number = operation.number;
                carried.events.push(Event::Again { number });
            } else {
                carried.held.get_or_insert_with(|| why.clone());
            }
        }
        Ok(())
    }

    /// Keep the private text of the harm in `project`, and say where, in words that
    /// anybody may read.
    ///
    /// # Errors
    /// A finding whose own text isn't here: nobody could read what is left.
    fn kept(&self, series: &Series, one: &Operation, project: &str) -> Result<String, String> {
        let mut own = one.targets.iter().filter(|it| it.project == project);
        if let Some(gone) = own.find(|it| it.finding.told.is_none()) {
            return Err(format!(
                "the text of the private finding {} in {project} isn't on this machine",
                gone.key().0
            ));
        }
        let name = format!("left-x{}-{}.md", one.number, as_name(project));
        let text = one.private_file(series, &self.epic, project);
        let path = folder(self.run).join(&name);
        if read_optional_text(&path)?.as_ref() != Some(&text) {
            write_atomic(&path, &text)?;
        }
        Ok(format!("{KEPT}{name}{WHERE}"))
    }

    /// Those of the issues `open` that tell a harm which a lost review of this epic left.
    async fn left_before<'i>(
        &self,
        forge: &dyn RunForge,
        open: &'i [Issue],
    ) -> Result<Vec<&'i Issue>, String> {
        let review = progress::review(self.run)?;
        let is_one = |it: &&Issue| Operation::is_left_before(&it.body, &self.epic, review);
        let mut all: Vec<&Issue> = open.iter().filter(is_one).collect();
        if !all.is_empty() {
            let account = forge.current_user().await.map_err(|why| why.to_string())?;
            all.retain(|it| filed_by(it, &account.login));
        }
        Ok(all)
    }

    /// What a question says of the harms that lost reviews of this epic left, so that none
    /// of them gets a second issue. Empty in a first review.
    fn told_before(&self) -> Result<String, String> {
        if progress::review(self.run)? == 1 {
            return Ok(String::new());
        }
        let projects = self.projects()?;
        let mut text = String::new();
        with_forge(&self.epic, async |forge, _| {
            for project in &projects {
                let open = forge.open_issues(project).await;
                let open = open.map_err(|why| format!("{project}: {why}"))?;
                for one in self.left_before(forge, &open).await? {
                    let _ = writeln!(text, "- {}: {}", one.reference, one_line(&one.title));
                }
            }
            Ok(())
        })?;
        Ok(if text.is_empty() {
            text
        } else {
            format!(
                "\nAn earlier review of this epic, whose records are lost, left the harms of these issues. Where you leave the same harm in the same project, give its note exactly that title:\n\n{text}"
            )
        })
    }

    /// The issue that tells `project` of the harm, made unless it is there, or why
    /// it isn't.
    async fn issue(
        &self,
        forge: &dyn RunForge,
        (series, one): (&Series, &Operation),
        project: &str,
    ) -> Result<Result<String, String>, String> {
        let own = (self.epic.as_str(), project);
        let marker = one.marker(&progress::epic_in_review(self.run)?, project);
        let alone = !self.audience(&self.projects()?).has_others();
        let (title, body) = one.issue(series, own, alone, &marker)?;
        let open = match forge.open_issues(project).await {
            Ok(open) => open,
            Err(why) => return Ok(Err(outstanding("its issues can't be read", &why))),
        };
        if let Some(there) = marked_issue(forge, &open, &marker).await? {
            return Ok(Ok(there));
        }
        // The reviewers were asked to give the same harm the title that it has there.
        let before = self.left_before(forge, &open).await?;
        if let Some(there) = before.iter().find(|it| it.title == title) {
            return Ok(Ok(there.reference.clone()));
        }
        let name = format!("pending-x{}-{}", one.number, as_name(project));
        let pending = folder(self.run).join(name);
        if pending.exists() && still_late(&pending)?.is_some() {
            return Ok(Err(UNCERTAIN.to_owned()));
        }
        write_atomic(&pending, &title)?;
        let labels = labels_for(FoundKind::Bug, &[]);
        Ok(
            match forge.create_issue(project, &title, &body, &labels).await {
                Ok(issue) => Ok(issue),
                Err(why) => {
                    if !matches!(
                        why.kind,
                        FailureKind::Timeout | FailureKind::Other | FailureKind::Conflict
                    ) {
                        fs::remove_file(&pending).map_err(|error| error.to_string())?;
                    }
                    Err(outstanding("the forge didn't make it", &why))
                }
            },
        )
    }

    /// The PR with the note in the docs of `project`, or why it isn't there.
    fn docs(
        &self,
        steps: &[Step],
        one: &Operation,
        project: &str,
    ) -> Result<Result<String, String>, String> {
        let finding = repaired(project, &self.epic, one.number);
        let step = steps.iter().find(|it| repaired_by(it).contains(&finding));
        let Some(step) = step else {
            // The operator moved it out of the epic.
            return Ok(Err(format!(
                "the child of {finding} is no part of the epic any more"
            )));
        };
        let issue = step.issue.as_deref().unwrap_or("-");
        let own = |it: &&Step| it.name == step.name || it.issue.as_deref() == Some(issue);
        let own: Vec<Step> = steps.iter().filter(own).cloned().collect();
        if own.iter().any(|it| !it.state.is_finished()) {
            return Ok(Err(format!("{issue} is under way")));
        }
        let prs = self.prs_of(&own)?;
        Ok(prs
            .into_iter()
            .next()
            .ok_or_else(|| format!("{issue} ended without it")))
    }
}

/// `request` for the driver, whose brief names the trees of the cycle alone.
fn with_code(request: &str, trees: &Path) -> String {
    let trees = trees.display();
    format!("{request}\n# The code\n\nRead the code for this question in `{trees}`.\n")
}

/// The same with the folder of [`keep_evidence`], where there is any.
fn with_evidence(request: &str, trees: &Path, evidence: &Path) -> String {
    let mut text = with_code(request, trees);
    if evidence.is_dir() {
        let _ = writeln!(
            text,
            "The architecture files that bind it and the PRs' descriptions are in `{}`.",
            evidence.display()
        );
    }
    text
}

/// The evidence beside the request `file`.
fn beside(file: &Path) -> PathBuf {
    file.with_file_name(EVIDENCE)
}

/// Keep below `dir` what the driver reads of `material` beside its requests: the
/// architecture files and what each PR says of itself.
fn keep_evidence(dir: &Path, material: &[(String, String)]) -> Result<(), String> {
    let is_for_driver =
        |name: &str| name.starts_with(&staged("")) || name.starts_with(DESCRIPTIONS);
    for (name, own) in material.iter().filter(|(name, _)| is_for_driver(name)) {
        let path = dir.join(EVIDENCE).join(name);
        if text(&path)?.as_ref() == Some(own) {
            continue;
        }
        let (folder, name) = (path.parent().unwrap_or(dir), path.file_name());
        make(folder)?;
        let name = name.unwrap_or_default().to_string_lossy();
        keep_file(folder, &name, own.as_bytes())?;
    }
    Ok(())
}

fn outstanding(what: &str, why: &Failure) -> String {
    format!("{what}, and whoever may write to the project can settle it: {why}")
}

/// Close `pr` unless it has merged, and give what it is then.
async fn closed(forge: &dyn RunForge, pr: &str) -> Result<ChangeState, String> {
    let failed = |why: Failure| format!("{pr}: {why}");
    let state = forge.read_change(pr).await.map_err(failed)?.state;
    if state != ChangeState::Open {
        return Ok(state);
    }
    // Its reply can be lost, or the merge can be faster: what it is now counts.
    let told = forge.close_change(pr).await;
    let state = forge.read_change(pr).await.map_err(failed)?.state;
    match told {
        Err(why) if state == ChangeState::Open => Err(failed(why)),
        _ if state == ChangeState::Open => Err(format!("{pr} is still open")),
        _ => Ok(state),
    }
}

fn place(epic: &str, name: &str) -> Place {
    Place {
        subject: epic.to_owned(),
        unit: Unit::Resolution {
            check: name.to_owned(),
        },
        round: 1,
    }
}
