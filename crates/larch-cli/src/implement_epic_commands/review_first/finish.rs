//! `review-first` past its outcome (#9800): it takes a first review with
//! nothing left to triage to its agreement.
//!
//! It makes the records an owner makes of a review with findings, by the same
//! checks and posts: the triage, its settlement and the compiled list, each
//! with no item. Each is made only when it is missing, so the same call after
//! a cut goes on at the first one that is. Nothing is written for a review that
//! leaves a finding, that says nothing, or whose PRs moved since. The step is
//! agreed only by the ordinary gate, with the PRs and their CI read again.

use super::{Context, Now, moved, read_now, stale};
use crate::implement_epic_commands::{
    Outcome, Run, SettleArgs, land_check, locks, named_step,
    posting::{UNCONFIRMED_EXIT, Unposted},
    read_optional_file,
    review_cli::panel::{Took, left, standing},
    reviewing, round_files, round_inputs, round_names, steps,
};
use larch_core::implement_epic::{
    agreement::held_answer,
    checks::Files,
    forge::{ChangeState, RunForge},
    handback::compiled::{Next, next},
    inputs,
    reviewed::Verdict,
    timeline::{Agreed, Pipeline, Text, parse_timeline},
    utc_now, waiting,
};

/// Exit status of a clean review that something holds from agreement.
const HELD_EXIT: u8 = 8;

/// Exit status of a clean review whose PR's CI is not green.
const PIPELINE_EXIT: u8 = 9;

/// Why the finish stopped: its lines and the exit status.
type Stopped = (Vec<String>, u8);

/// How a finish goes wrong.
enum Fault {
    Stopped(Stopped),
    Failed(String),
}

impl From<String> for Fault {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

fn stopped(line: String, code: u8) -> Fault {
    Fault::Stopped((vec![line], code))
}

fn held(round: u32, why: &str) -> Fault {
    stopped(format!("held {round}: {why}"), HELD_EXIT)
}

/// A step's finished review: what every part of the finish reads.
struct Finish<'a> {
    forge: &'a dyn RunForge,
    run: &'a Run,
    context: &'a Context,
    round: u32,
    /// The step's PRs in order.
    prs: Vec<String>,
    /// The heads the review read, `-` for a merged PR.
    heads: Vec<String>,
    took: Took,
}

/// Go on from `done`, the outcome of review round `round`: with findings left,
/// what their triage is to be made of; with none, on to the agreement.
/// `given` says that the call names the PRs.
///
/// # Errors
/// Files or a log that can't be read or written, a record that its check
/// refuses, and a post that failed.
pub(super) async fn on_from(
    forge: &dyn RunForge,
    run: &Run,
    context: &Context,
    (round, given): (u32, bool),
    mut done: Outcome,
) -> Result<Outcome, String> {
    // A later review's round, and one with no answer, are the owner's.
    if done.code != 0 || round_files::review_rounds(context)? != [round] {
        return Ok(done);
    }
    let files = round_inputs::trusted(&context.dir)?;
    let record = inputs::of_round(&files, round)?
        .ok_or_else(|| format!("round {round} has no {}", inputs::Inputs::file(round)))?;
    let had = record.references();
    let mut prs = if given {
        context.asked.clone()
    } else {
        had.clone()
    };
    if !given {
        let more = context.prs.iter().filter(|pr| !had.contains(pr));
        prs.extend(more.cloned());
    }
    let finish = Finish {
        forge,
        run,
        context,
        round,
        prs,
        heads: record.prs.iter().map(|pr| pr.head.clone()).collect(),
        took: standing(&context.dir, &context.step, round)?,
    };
    if !left(&files, round)?.is_empty() {
        let line = finish.triage_line();
        let last = done.lines.len().saturating_sub(1);
        done.lines.insert(last, line);
        return Ok(done);
    }
    let (lines, code) = match finish.agree(&files).await {
        Ok(lines) => (lines, 0),
        Err(Fault::Stopped(stopped)) => stopped,
        Err(Fault::Failed(why)) => return Err(why),
    };
    done.lines.extend(lines);
    done.code = code;
    Ok(done)
}

impl Finish<'_> {
    /// The words that name the run and the step to a verb.
    fn step_words(&self) -> String {
        format!(
            "--run {} --step {}",
            self.run.dir.display(),
            self.context.step
        )
    }

    /// The one action that findings left leave the owner.
    fn triage_line(&self) -> String {
        let round = self.round;
        format!(
            "triage {round}: judge each `##` finding here in triage-{round}.md, with `heads: {}` and `reviewers: {}`, then `round-post {} --file triage-{round}.md --pr {}`, which logs it, and `settle --dir {} --round {round}`",
            self.heads.join(","),
            self.took.ran.join(" "),
            self.step_words(),
            self.prs[0],
            self.context.dir.display()
        )
    }

    /// The PRs as they are now, once they are what the review read.
    async fn unmoved(&self, files: &Files) -> Result<Now, Fault> {
        let now = read_now(self.forge, self.run, self.context, &self.prs)
            .await
            .map_err(|why| held(self.round, &why))?;
        if let Some(why) = moved(files, None, (self.round, &now.inputs))? {
            let line = stale(&self.context.step, files, (self.round, &why), &self.prs);
            return Err(stopped(line, super::STALE_EXIT));
        }
        Ok(now)
    }

    /// The round's `file`: the one that is there, else `text`, on the PR.
    async fn record(&self, file: &str, text: &str) -> Result<(), Fault> {
        locks::create(&self.context.dir.join(file), text)?;
        self.post(file).await
    }

    async fn post(&self, file: &str) -> Result<(), Fault> {
        let pr = &self.prs[0];
        let of = (self.context.step.as_str(), pr.as_str(), file);
        match round_files::posted(self.forge, self.run, of, None).await {
            Ok(_) => Ok(()),
            Err(Unposted::Pending(question)) => Err(stopped(
                format!("pending {pr} {file} {question}"),
                UNCONFIRMED_EXIT,
            )),
            Err(Unposted::Failed(why)) => Err(why.into()),
        }
    }

    /// Every record of the review with no finding, then its agreement: the
    /// lines of the hand-back's review part and the next action.
    async fn agree(&self, files: &Files) -> Result<Vec<String>, Fault> {
        let (round, step) = (self.round, self.context.step.as_str());
        for name in &self.took.ran {
            let text = files.get(&format!("findings-{round}-{name}.md"));
            held_answer(round, name, text.map_or("", String::as_str))
                .map_err(|why| held(round, &why))?;
        }
        self.unmoved(files).await?;
        let heads = self.heads.join(",");
        self.record(
            &format!("triage-{round}.md"),
            &format!("heads: {heads}\nreviewers: {}\n", self.took.ran.join(" ")),
        )
        .await?;
        let dir = &self.context.dir;
        let settled = steps::settle(&SettleArgs {
            dir: dir.clone(),
            round,
        })?;
        if settled.lines.last().map(String::as_str) != Some("due compile") {
            return Err(held(round, &settled.lines.join("; ")));
        }
        let list = format!("findings-{round}.md");
        locks::create(&dir.join(&list), &format!("heads: {heads}\n"))?;
        let compiled = steps::checked_list(self.run, step, dir, round)?;
        self.post(&list).await?;

        // The writes took time: all that the agreement stands on, once more.
        let now = self.unmoved(files).await?;
        let pipeline = self.pipeline(&now).await?;
        match next(&compiled, pipeline.is_none()) {
            Next::Agreement => {}
            Next::Pipeline => {
                return Err(stopped(pipeline.unwrap_or_default(), PIPELINE_EXIT));
            }
            Next::LastFix | Next::FixRound => {
                return Err(held(round, &format!("{list} holds findings")));
            }
        }
        let table = self.run.table()?;
        let row = named_step(&table, step)?;
        let verdict = reviewing::gate(self.forge, self.run, row, &self.prs, &self.heads, true);
        if let blocked @ Verdict::Blocked { .. } = verdict.await? {
            return Err(held(round, &blocked.line(step)));
        }
        // `land` and the log take each PR's own head, a merged one's too.
        let own: Vec<String> = (now.changes.iter())
            .map(|change| change.head.clone())
            .collect();
        let heads = own.join(",");
        let agreed = Agreed {
            heads: own,
            rounds: 1,
            blocking: 0,
            other: 0,
            capped: 0,
            decided_alone: 0,
        };
        let mut lines = vec![format!("agreed {heads}")];
        lines.extend(self.handback());
        lines.push(if let Some(why) = steps::session_lands(row) {
            format!("next hand back `agreed`: the session agent lands this step ({why})")
        } else {
            // The log has it for a landing of the owner's alone.
            self.log_agreed(&agreed.to_string())?;
            format!(
                "next land {} --prs {} --heads {heads}",
                self.step_words(),
                self.prs.join(",")
            )
        });
        Ok(lines)
    }

    /// The line of the first open PR whose CI is not green now, `None` when
    /// each one's is.
    async fn pipeline(&self, now: &Now) -> Result<Option<String>, Fault> {
        let log = read_optional_file(&self.context.dir.join("log.md"))?;
        let (entries, _) = parse_timeline(&format!("### step\n{log}"));
        let waits: Vec<Pipeline> = entries
            .iter()
            .filter_map(|entry| match entry.form() {
                Ok(Some(Text::Pipeline(wait))) => Some(wait),
                _ => None,
            })
            .collect();
        for change in &now.changes {
            if change.state != ChangeState::Open {
                continue;
            }
            let waited = waits.iter().rfind(|wait| wait.head == change.head);
            let (pr, head) = (&change.reference, &change.head);
            if let Some(status) = land_check::standing_ci(self.forge, (pr, head), waited).await? {
                return Ok(Some(format!(
                    "pipeline {status} {pr} {head}: run `ci-wait {} --pr {pr} --head {head}` as the job `green-<k>`; once it is green or none, run the same review-first again, and a red or a conflict is a round of its own",
                    self.step_words()
                )));
            }
        }
        Ok(None)
    }

    /// The hand-back's keys that a clean first review fills.
    fn handback(&self) -> Vec<String> {
        let name = round_names::Rounds::of(self.run, &self.context.step).name(self.round);
        let mut who = format!("{name} {}", self.took.ran.join(" "));
        if !self.took.failed.is_empty() {
            who = format!("{who}, {} failed", self.took.failed.join(" "));
        }
        [
            ("reviewers", who.as_str()),
            ("contested", "0"),
            ("settled", "accepted 0 agreed 0 majority 0 tie 0 dropped 0"),
            ("rounds", "1"),
            ("blocking", "0"),
            ("other", "0"),
            ("capped", "0"),
            ("decided_alone", "0"),
        ]
        .map(|(key, value)| format!("handback {key}: {value}"))
        .to_vec()
    }

    /// Log the agreement unless the log has this very one.
    fn log_agreed(&self, text: &str) -> Result<(), String> {
        let log = read_optional_file(&self.context.dir.join("log.md"))?;
        let (entries, _) = parse_timeline(&format!("### step\n{log}"));
        if (entries.iter()).any(|entry| entry.phase == "agreed" && entry.text == text) {
            return Ok(());
        }
        let line = waiting::log_line(&utc_now(), "agreed", text);
        self.run.log(&self.context.step, &line)
    }
}
