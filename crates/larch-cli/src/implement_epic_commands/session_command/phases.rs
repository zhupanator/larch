//! The order of an epic's phases in its session (#9574): what the present phase has
//! to do, and the move to the next one once its evidence is there.
//!
//! The records alone say what is due, so a session that takes the epic over asks
//! them again and goes on at the same place. A phase with nothing to do is left at
//! once: no agent is woken for it, and no reviewer called.

use super::{Act, Driver, Kind, Pass, View, grand::GRAND_REVIEW, results::NOTE};
use crate::implement_epic_commands::{
    Run,
    checkpoint::NOSTEP,
    epic_check::{self, CHECKS},
    epic_driver, epic_resolution, epic_snapshot,
    finding::judged::of_epic,
    progress, review_anew,
    session_requests::operation_of,
};
use larch_core::implement_epic::{
    going_on::Action,
    phases::{Phase, Position},
    table::one_line,
};
use larch_core::review_engine::subject::Digest;
use std::fmt;

/// The run's file that says that the epic hasn't heard of a move yet.
const UNTOLD: &str = "phase-untold";
/// The run's file of the older defects that have no issue yet, and of what the
/// session was asked about them.
const UNFILED: &str = "older-unfiled";
/// The run's file of how the epic's children and its steps differed when the session
/// last compared them.
const APART: &str = "children-apart";
/// The command that freezes what a cycle reads.
pub(super) const SNAPSHOT: &str = "epic-snapshot";

/// What the epic does next beside its steps.
#[derive(Debug, Eq, PartialEq)]
pub(in crate::implement_epic_commands) enum Next {
    /// The records of the review are gone: it begins anew.
    Again,
    /// The evidence of the present phase is there.
    Move(Position),
    /// The job of this verb runs in the folder of the cycle, and does the work.
    Job(u8, (&'static str, String)),
    /// The steps under way, or what the present job waits for, come first.
    Steps,
    /// Only an older defect that the review found has no issue yet.
    File,
    /// Every record is there: the epic can be closed.
    Close,
}

impl fmt::Display for Next {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Again => f.write_str("lost its records and begins its review anew"),
            Self::Move(to) => write!(f, "goes on to {to}"),
            Self::Job(_, (verb, _)) => write!(f, "runs {verb}"),
            Self::Steps => f.write_str("waits for the steps"),
            Self::File => f.write_str("files older defects"),
            Self::Close => f.write_str("can be closed"),
        }
    }
}

/// What the records of `run` say that comes next at `at`. `settled` says that every
/// step is done, with the checks of what it landed.
///
/// # Errors
/// Records that can't be read, or don't follow from each other.
pub(in crate::implement_epic_commands) fn next(
    run: &Run,
    at: Position,
    settled: bool,
) -> Result<Next, String> {
    if at.phase == Phase::Children {
        // A limited run, or one that waits for a person, ends as before.
        let first = at.next().into_iter().next().filter(|_| settled);
        return Ok(first.map_or(Next::Steps, Next::Move));
    }
    if review_anew::is_lost(run, at)? {
        return Ok(Next::Again);
    }
    let job = |cycle, verb, of: &str| {
        // Each work of a cycle reads a snapshot, so that is made first.
        let frozen = epic_snapshot::is_frozen(run, cycle)?;
        let (verb, of) = if frozen {
            (verb, of)
        } else {
            (SNAPSHOT, SNAPSHOT)
        };
        Ok(Next::Job(cycle, (verb, of.to_owned())))
    };
    // A round's job files its findings too, so it ends before the epic goes on. Of an
    // earlier larch's third search only one that has begun goes on.
    let searches =
        at.phase == Phase::GrandReview && epic_snapshot::searched(run, at.cycle) == at.cycle;
    if searches && epic_driver::handed_back(run, at)?.is_none() {
        return job(at.cycle, GRAND_REVIEW, &epic_driver::round_work(at.round));
    }
    let course = epic_check::course(run)?;
    if let Some(to) = at.towards(course.position) {
        // What lands after the last cycle brings no other one, so it lands first.
        return Ok(if to.phase == Phase::Resolution && !settled {
            Next::Steps
        } else {
            Next::Move(to)
        });
    }
    if !epic_check::works(run)?.is_empty() {
        return job(at.cycle, "grand-check", CHECKS);
    }
    for action in &course.due {
        match action {
            // The cycle reads what is under way now, so that lands first.
            Action::Freeze { cycle } if settled => return job(*cycle, SNAPSHOT, SNAPSHOT),
            Action::Resolve(_) if epic_resolution::has_work(run)? => {
                return job(at.cycle, "grand-resolve", epic_resolution::WORK);
            }
            Action::Resolve(_) if settled => {
                let account = epic_resolution::ledger(run)?.state()?.account();
                if account.frozen && account.open.is_empty() {
                    return match at.next().first() {
                        Some(to) => Ok(Next::Move(*to)),
                        None if of_epic::open(run)?.is_empty() => Ok(Next::Close),
                        None => Ok(Next::File),
                    };
                }
            }
            _ => {}
        }
    }
    Ok(Next::Steps)
}

/// What `next` tells of the epic's phase, before its `verdict`: `None` for an epic
/// that keeps none. `done` is `review` while the phase has something to do.
///
/// # Errors
/// The run's own record of the phase can't be read.
pub(in crate::implement_epic_commands) fn told(
    run: &Run,
    verdict: &str,
    owes: bool,
) -> Result<Option<(String, &'static str)>, String> {
    let Some(at) = progress::of_run(run)?.map(|it| it.position) else {
        return Ok(None);
    };
    let settled = verdict == "done" && !owes;
    let (does, over) = match next(run, at, settled) {
        Ok(_) if settled && !run.read(APART).trim().is_empty() => (
            "is held: the epic's children and its steps differ".to_owned(),
            false,
        ),
        Ok(next) => (next.to_string(), next == Next::Close),
        Err(why) => (format!("is held: {}", one_line(&why)), false),
    };
    let word = if over { "done" } else { REVIEW };
    Ok(Some((format!("phase {at} {does}"), word)))
}

/// The verdict of `next` when no step is left and the epic's review isn't over.
pub(in crate::implement_epic_commands) const REVIEW: &str = "review";

/// Whether `line` of a checkpoint names a child without a step.
fn is_nostep(line: &str) -> bool {
    line.split(' ').next() == Some(NOSTEP)
}

impl Driver<'_> {
    /// Go on with the epic's phase beside its steps, one move for each checkpoint.
    pub(super) fn phases_pass(&self, pass: &mut Pass, view: &mut View) -> Result<(), String> {
        let Some(at) = progress::of_run(self.run)?.map(|it| it.position) else {
            return Ok(());
        };
        // Nothing is asked about records that are gone, and none are made in their place.
        if at.phase != Phase::Children && !review_anew::is_lost(self.run, at).unwrap_or(true) {
            review_anew::had(self.run)?;
            self.works_told(at.cycle, view)?;
            self.driver_asked(at.cycle, pass, view)?;
            self.older_filed(view);
        }
        if self.run.exists(UNTOLD) && !self.tell_move(view) {
            return Ok(());
        }
        let settled = pass.verdict == "done" && pass.owed.is_empty();
        let held = match next(self.run, at, settled) {
            Ok(next) => self.goes_on(at, &next, settled, pass, view)?,
            Err(why) => {
                view.acts.push(Act::judge(at.phase.as_str(), &why));
                Some(why)
            }
        };
        // The scheduler knows only steps, and those can all be done.
        if pass.verdict == "done"
            && let Some(verdict) = held
        {
            pass.verdict = verdict;
        }
        Ok(())
    }

    /// Do what is `next`. The verdict in the place of `done`, if the epic isn't.
    fn goes_on(
        &self,
        at: Position,
        next: &Next,
        settled: bool,
        pass: &mut Pass,
        view: &mut View,
    ) -> Result<Option<String>, String> {
        let held = |why: &str| Some(format!("held {}", one_line(why)));
        let going = if self.stopping() { "drain" } else { "go" };
        let goes = Ok(Some(going.to_owned()));
        // Before the review begins or freezes, or its loop ends, the epic has no
        // child that nobody works.
        let compares = match next {
            Next::Move(to) => match to.phase {
                Phase::GrandReview => (to.cycle, to.round) == (1, 1),
                phase => phase != Phase::Repairs,
            },
            Next::Job(_, (verb, _)) => *verb == SNAPSHOT,
            Next::Close => true,
            Next::Steps | Next::File | Next::Again => false,
        };
        // A snapshot under way was compared for when it began.
        let due = match next {
            Next::Job(cycle, _) => operation_of(&epic_driver::dir(self.run, *cycle))?.is_none(),
            _ => settled,
        };
        if compares && due && !self.stopping() {
            let apart = match self.apart() {
                Ok(apart) => apart,
                Err(why) => {
                    view.acts.push(self.checkpoint_act(&one_line(&why)));
                    return Ok(held("the epic's children can't be compared"));
                }
            };
            self.run.write(APART, &apart.join("\n"))?;
            if !apart.is_empty() {
                // A child whose status the forge refuses has its step, and needs no other.
                let act = |it: &String| {
                    let name = if is_nostep(it) {
                        "children"
                    } else {
                        "child-status"
                    };
                    Act::judge(name, it)
                };
                view.acts.extend(apart.iter().map(act));
                return Ok(held("the epic's children and its steps differ"));
            }
        }
        match next {
            Next::Close => Ok(None),
            Next::Move(_) | Next::Again if self.stopping() => goes,
            Next::Again => {
                self.run.write(UNTOLD, "\n")?;
                review_anew::again(self.run, at)?;
                view.taken = self.tell_move(view);
                goes
            }
            Next::Move(to) => {
                if at.phase == Phase::Children {
                    review_anew::begins(self.run)?;
                }
                self.run.write(UNTOLD, "\n")?;
                progress::advance(self.run, *to)?;
                // What is due is asked again then.
                view.taken = self.tell_move(view);
                goes
            }
            Next::Job(cycle, (verb, of)) => {
                let why = self.job(*cycle, (verb, of), pass, view)?;
                Ok(why.map_or_else(
                    || Some(going.to_owned()),
                    |why| held(&format!("the review can't go on: {why}")),
                ))
            }
            Next::File => Ok(held(
                "an older defect that the review found has no issue yet",
            )),
            // Its job, if one runs, is waited for.
            Next::Steps if !pass.owed.is_empty() => {
                Ok(held("the check of a landed commit is open"))
            }
            Next::Steps => goes,
        }
    }

    /// File the older defects that the review and those of the done steps found, and give
    /// the session what it has to look at, once.
    fn older_filed(&self, view: &mut View) {
        let filed = |view: &mut View| -> Result<Vec<String>, String> {
            let open = of_epic::open(self.run)?.join("\n");
            if open.is_empty() || self.stopping() {
                return Ok(Vec::new());
            }
            let kept = self.run.read(UNFILED);
            if let Some(asked) = kept.strip_prefix(&format!("{open}\n\n")) {
                let asked = asked.lines().filter(|it| !it.is_empty());
                return Ok(asked.map(str::to_owned).collect());
            }
            let mut lines = self.verb(&["file-older", "--run", &self.run_dir()])?.lines;
            of_epic::waiting(&mut lines);
            // The next look finds what waits of a step, but this pass may be the last.
            for step in &self.run.table()?.steps {
                let name = format!("{}:older", step.name);
                if !view.acts.iter().any(|act| act.name == name) {
                    self.older(&step.name, &self.dir(&step.name), view)?;
                }
            }
            let left = of_epic::open(self.run)?.join("\n");
            let text = format!("{left}\n\n{}\n", lines.join("\n"));
            self.run.write(UNFILED, &text)?;
            Ok(lines)
        };
        match filed(view) {
            Ok(lines) if lines.is_empty() => {}
            Ok(lines) => {
                // The epic is told the key of an act that is left, and no title.
                let key = Digest::of(&lines.join("\n"));
                let then = format!(
                    "command file-older --run {} --step <review> --looked <file>",
                    self.run_argument()
                );
                let lines = lines.iter().map(|it| format!("line {}", one_line(it)));
                let lines = lines.chain([then]).collect();
                view.acts
                    .push(Act::new(Kind::Judge, "older", key.as_str(), lines));
            }
            Err(why) => {
                view.cut.insert("older".to_owned());
                view.acts.push(Act::judge("older", &why));
            }
        }
    }

    /// How the epic's children and its steps differ after a checkpoint, which makes
    /// them alike where it can: a line for each.
    fn apart(&self) -> Result<Vec<String>, String> {
        let done = self.verb(&["checkpoint", "--run", &self.run_dir()])?;
        let notes = self.keep_asked(&done.lines)?.into_iter();
        let lines = notes.filter_map(|it| Some(it.strip_prefix(NOTE)?.to_owned()));
        Ok(lines
            .filter(|it| is_nostep(it) || it.starts_with("differs "))
            .collect())
    }

    /// The checkpoint of a move: whether the epic has it. Without it there is no
    /// other move, since the epic would refuse two at once.
    fn tell_move(&self, view: &mut View) -> bool {
        let told = self
            .verb(&["checkpoint", "--run", &self.run_dir()])
            .and_then(|done| self.keep_asked(&done.lines))
            .and_then(|_| larch_adapters::remove_file_if_present(&self.run.dir.join(UNTOLD)));
        if let Err(why) = &told {
            let why = format!("the epic must hear of its new phase first: {why}");
            view.acts.push(self.checkpoint_act(&one_line(&why)));
        }
        told.is_ok()
    }
}
