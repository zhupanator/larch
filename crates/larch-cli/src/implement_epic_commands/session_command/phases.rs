//! The order of an epic's phases in its session (#9574): what the present phase has
//! to do, and the move to the next one once its evidence is there.
//!
//! The records alone say what is due, so a session that takes the epic over asks
//! them again and goes on at the same place. A phase with nothing to do is left at
//! once: no agent is woken for it, and no reviewer called.

use super::{Act, Driver, Pass, View, grand::GRAND_REVIEW};
use crate::implement_epic_commands::{
    epic_check::{self, CHECKS},
    epic_driver, epic_resolution, progress,
};
use larch_core::implement_epic::{
    going_on::{Action, Course},
    phases::{Phase, Position},
    table::one_line,
};

/// The run's file that says that the epic hasn't heard of a move yet.
const UNTOLD: &str = "phase-untold";
/// The command that freezes what a cycle reads.
pub(super) const SNAPSHOT: &str = "epic-snapshot";

/// What the epic's present phase comes to.
enum Then {
    Move(Position),
    /// Something of it is under way, or waits for what is.
    Goes,
    /// Nothing of it goes on, and why.
    Held(String),
    /// Every record is there: the epic can be closed.
    Close,
}

impl Driver<'_> {
    /// Go on with the epic's phase beside its steps, one move for each checkpoint.
    pub(super) fn phases_pass(&self, pass: &mut Pass, view: &mut View) -> Result<(), String> {
        let Some(at) = progress::of_run(self.run)?.map(|it| it.position) else {
            return Ok(());
        };
        if self.run.exists(UNTOLD) && !self.tell_move(view) {
            return Ok(());
        }
        let then = self.phase(at, pass, view).unwrap_or_else(|why| {
            view.acts.push(Act::judge(at.phase.as_str(), &why));
            Then::Held(why)
        });
        match then {
            Then::Move(to) if !self.stopping() => return self.go_to(to, view),
            // The scheduler knows only steps, and those can all be done.
            _ if pass.verdict != "done" => {}
            Then::Move(_) | Then::Goes => {
                let going = if self.stopping() { "drain" } else { "go" };
                going.clone_into(&mut pass.verdict);
            }
            Then::Held(why) => {
                pass.verdict = format!("held the review can't go on: {}", one_line(&why));
            }
            Then::Close => {}
        }
        Ok(())
    }

    /// Move the epic to `to` and tell it so. What is due is asked again then.
    fn go_to(&self, to: Position, view: &mut View) -> Result<(), String> {
        self.run.write(UNTOLD, "\n")?;
        progress::advance(self.run, to)?;
        view.taken = self.tell_move(view);
        Ok(())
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

    fn phase(&self, at: Position, pass: &mut Pass, view: &mut View) -> Result<Then, String> {
        if at.phase == Phase::Children {
            // A limited run, or one that waits for a person, ends as before.
            let first = at.next().into_iter().next();
            let first = first.filter(|_| pass.verdict == "done");
            return Ok(first.map_or(Then::Goes, Then::Move));
        }
        self.driver_asked(at.cycle, pass, view)?;
        // A round's job files its findings too, so it ends before the epic goes on.
        if at.phase == Phase::GrandReview && epic_driver::handed_back(self.run, at)?.is_none() {
            let work = (GRAND_REVIEW, &*epic_driver::round_work(at.round));
            let held = self.job(at.cycle, work, pass, view)?;
            return Ok(held.map_or(Then::Goes, Then::Held));
        }
        let course = epic_check::course(self.run)?;
        if let Some(to) = at.towards(course.position) {
            return Ok(Then::Move(to));
        }
        self.after_search(at, &course, pass, view)
    }

    /// What follows the search of the cycle of `at`.
    fn after_search(
        &self,
        at: Position,
        course: &Course,
        pass: &mut Pass,
        view: &mut View,
    ) -> Result<Then, String> {
        let job = |cycle, work, pass: &mut Pass, view: &mut View| {
            let held = self.job(cycle, work, pass, view)?;
            Ok(held.map_or(Then::Goes, Then::Held))
        };
        if !epic_check::works(self.run)?.is_empty() {
            return job(at.cycle, ("grand-check", CHECKS), pass, view);
        }
        let settled = pass.verdict == "done";
        for action in &course.due {
            match action {
                // The cycle reads what is under way now, so that lands first.
                Action::Freeze { cycle } if settled => {
                    return job(*cycle, (SNAPSHOT, SNAPSHOT), pass, view);
                }
                Action::Resolve(_) if epic_resolution::has_work(self.run)? => {
                    let work = ("grand-resolve", epic_resolution::WORK);
                    return job(at.cycle, work, pass, view);
                }
                Action::Resolve(_) if settled => {
                    let account = epic_resolution::ledger(self.run)?.state()?.account();
                    if account.frozen && account.open.is_empty() {
                        return Ok(at.next().first().map_or(Then::Close, |to| Then::Move(*to)));
                    }
                }
                _ => {}
            }
        }
        Ok(Then::Goes)
    }
}
