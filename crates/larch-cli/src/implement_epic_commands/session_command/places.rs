//! The session's part in the machine's total of child issues at work (#10674):
//! nothing of a step begins before the step has a place.

use super::{Driver, View, halted, unfinished_skill};
use crate::{
    implement_epic_commands::{
        session_requests::of_any,
        step_places::{asker, at_work, places_dir, work_of},
    },
    issue_places::{Register, Turn},
};
use larch_core::{implement_epic::table::StateTable, issue_places::Work};
use std::collections::BTreeSet;

/// What the operator was told of the machine's places, a line each, so that
/// nothing is told twice.
const TOLD: &str = "places-told";

/// What a pass asked of the machine's places.
#[derive(Default)]
pub(super) struct Asked {
    /// The work that got none.
    wants: Vec<Work>,
    /// What [`Turn::kept`] says.
    kept: Vec<String>,
}

impl Asked {
    /// Whether a step waits for a place.
    pub(super) const fn waits(&self) -> bool {
        !self.wants.is_empty()
    }
}

/// The step that `line` of `next` would set an agent or a job of its own to work
/// on. A landing waits for the forge, and never for a place.
fn begins_work(line: &str) -> Option<&str> {
    let words: Vec<&str> = line.split(' ').collect();
    match words[..] {
        [
            "start" | "review" | "advance" | "chore" | "reformat" | "close",
            step,
            ..,
        ] => Some(step),
        _ => None,
    }
}

impl Driver<'_> {
    /// Ask for a place for each step that `lines` would begin work on, but for those
    /// of a project in `held`. The names that have one.
    pub(super) fn places_for(
        &self,
        lines: &[String],
        held: &[String],
        view: &View,
    ) -> Result<BTreeSet<String>, String> {
        let table = self.run.table()?;
        let mut wants = Vec::new();
        for line in lines {
            let Some(step) = begins_work(line).and_then(|name| table.get(name)) else {
                continue;
            };
            let kind = line.split(' ').next();
            // As the pass, `prepared` and `begin` refuse them: none of these begins.
            let begins = match kind {
                Some("advance" | "chore" | "reformat") => !halted(self.run),
                Some("close") if !self.goes_on_with_skill(&table, &step.name) => false,
                _ => {
                    !self.stopping()
                        && !view.holds.contains_key(&step.name)
                        && !view.broken.contains_key(&step.name)
                }
            };
            // The checks of one under way go on beside the repair.
            let is_held = !matches!(kind, Some("advance" | "close")) && of_any(step, held);
            if begins && !is_held {
                wants.push(work_of(self.run, step));
            }
        }
        let turn = self.ask_places(&wants, view)?;
        wants.retain(|work| !turn.places.contains(&work.name));
        self.asked.replace(Asked {
            wants,
            kept: turn.kept,
        });
        Ok(turn.places)
    }

    fn ask_places(&self, wants: &[Work], view: &View) -> Result<Turn, String> {
        let at_work = at_work(self.run, &self.run.table()?, &view.left_at_work, &view.red)?;
        let register = Register::new(places_dir(self.run)?, self.settings.total);
        register.renew(
            self.asker.get_or_init(|| asker(self.run)),
            (&at_work, wants),
            self.pace.now(),
        )
    }

    /// Whether `line` of `next` would begin work on a step that has none of `places`.
    pub(super) fn lacks_place(
        &self,
        table: &StateTable,
        line: &str,
        places: &BTreeSet<String>,
    ) -> bool {
        let Some(step) = begins_work(line).filter(|step| !places.contains(*step)) else {
            return false;
        };
        // Any other `close` is the session's own act.
        !line.starts_with("close ") || self.goes_on_with_skill(table, step)
    }

    /// Whether the skill of `step` gets another agent for what its last one left. One whose
    /// records can't be read gets none: the pass says so and holds it.
    fn goes_on_with_skill(&self, table: &StateTable, step: &str) -> bool {
        unfinished_skill(table, &self.dir(step), step).unwrap_or(false)
    }

    /// Whether a step that waited for a place has one now: the next pass begins it.
    pub(super) fn has_got_a_place(&self, view: &View) -> Result<bool, String> {
        let asked = self.asked.borrow();
        if !asked.waits() {
            return Ok(false);
        }
        let turn = self.ask_places(&asked.wants, view)?;
        let mut wants = asked.wants.iter();
        Ok(wants.any(|work| turn.places.contains(&work.name)))
    }

    /// Say once of each step that the machine's total holds it, and of each place
    /// that is kept for a run nobody hears of.
    pub(super) fn places_told(&self) -> Result<Vec<String>, String> {
        let asked = self.asked.borrow();
        let mut told = self.run.read_kept(TOLD)?;
        let mut new = |line: &str| {
            let is_new = told.lines().all(|had| had != line);
            if is_new {
                told.push_str(line);
                told.push('\n');
            }
            is_new
        };
        let mut steps: Vec<&str> = asked.wants.iter().map(|work| work.name.as_str()).collect();
        steps.retain(|step| new(step));
        let kept = asked.kept.iter().filter(|line| new(line));
        let mut notes: Vec<String> = kept.map(|line| format!("note {line}")).collect();
        if !steps.is_empty() {
            let note = format!(
                "note all runs on this machine together work on at most {} child issues at once: {} starts by itself once a place is free",
                self.settings.total,
                steps.join(", ")
            );
            notes.insert(0, note);
        }
        if !notes.is_empty() {
            self.run.write(TOLD, &told)?;
        }
        Ok(notes)
    }

    /// The session ends, so what it has no agent or job for has no place any more.
    /// Where that fails, the other runs find it out.
    pub(super) fn gives_places_back(&self) {
        let view = self.look();
        if let Err(why) = view.and_then(|view| self.ask_places(&[], &view)) {
            eprintln!("the machine's places were not written at the session's end: {why}");
        }
    }
}
