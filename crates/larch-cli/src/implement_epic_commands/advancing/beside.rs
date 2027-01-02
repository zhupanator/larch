//! A child's review beside its CI under protocol 3 (#9738).
//!
//! The operation starts the review at the push, and waits for CI at the same time.
//! It ends when the owner is to answer something, with a job of the review still at
//! work where one is, or when the review has ended and CI is green. What CI shows
//! first is on record before the review asks, so one push repairs both.

use super::{
    Ending, Halt, Operation, SLOW_FILE, again, asked, ci_words, keep_transfer, to_the_end,
};
use crate::implement_epic_commands::{
    CiWaitArgs, ReviewFirstArgs, Run,
    binding::{Pace, blocking, with_blocking_forge, with_forge},
    cleaning::clones_of,
    evidence_gate::{conflicts, failures, keep_conflict},
    landing::{CiResult, CiStop, ci_waited, owe_stopped},
    ledger::is_cancelled,
    named_step, one_owner, read_optional_file,
    recovering::loop_of,
    red_round::{self, Red},
    remainders,
    replying::newest_owner,
    review_first::{
        child_panel::{self, Looked},
        child_requests::left_to_target,
        child_review::Stand,
        dispatch::Effects,
    },
    reviewing, round_files, round_inputs, write_atomic,
};
use crate::review_engine_commands::child_rounds::Child;
use larch_adapters::GixRepository;
use larch_core::implement_epic::{
    advance::Transfer,
    brief::{Phase, RoundWork},
    ci::{Check, CheckState, CiVerdict},
    conflict_round::{Record, conflict_findings},
    forge::{ChangeState, Gate, RunForge},
    handback::{Verdict, v2::parse_owner_v2},
    red_round::End,
    requests::{Cause, Due},
    table::one_line,
};
use larch_core::{RepositoryRead as _, Revision};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    pin::pin,
};

/// How often the operation looks whether a job of the review has ended.
const LOOK_SECONDS: u64 = 5;
/// How the name of a job of the review begins.
const REVIEW_JOB: &str = "first-";

/// Whether the job `name` is one of a child's review, which goes on while its owner
/// answers.
pub fn is_review(name: &str) -> bool {
    name.starts_with(REVIEW_JOB)
}

/// Whether the step goes on by its review once a hand-back that says `next` is
/// recorded: its owner has pushed, or answered what the review asked.
pub const fn goes_on(next: &Phase) -> bool {
    matches!(next, Phase::FirstReview | Phase::Round(_, RoundWork::Check))
}

/// The call that goes on with the review of `step`, of its `prs`.
fn review_args(run: &Run, step: &str, prs: &[String]) -> ReviewFirstArgs {
    ReviewFirstArgs {
        run: run.dir.clone(),
        step: step.to_owned(),
        prs: prs.to_vec(),
        add: Vec::new(),
        context_file: None,
        spent: Vec::new(),
        clone: Vec::new(),
        pr_text: Vec::new(),
        target: Vec::new(),
        request: None,
        answer: None,
        in_job: false,
    }
}

/// Keep the jobs that CI showed to be slow for the review's next check. No search
/// starts again for them.
fn keep_slow(dir: &Path, lines: &[String]) -> Result<(), String> {
    let file = dir.join(SLOW_FILE);
    let mut text = read_optional_file(&file)?;
    let had = text.len();
    for line in lines.iter().filter(|line| line.starts_with("slow ")) {
        if !text.lines().any(|known| known == line) {
            text = format!("{text}{line}\n");
        }
    }
    if text.len() == had {
        return Ok(());
    }
    write_atomic(&file, &text)
}

/// The wait for the CI of one PR, and how it ended.
type Heard = (String, String, Result<Result<CiResult, CiStop>, String>);

/// How often a red that is gone at once has CI asked again in one operation.
const RED_LOOKS: u32 = 3;

/// Wait for the CI of `pr` at `head`, a red one until no job of it runs. Where a rerun
/// began since, only what it shows counts.
async fn ended(
    run: &Run,
    step: &str,
    (pr, head): (&str, &str),
    (forge, pace): (&dyn RunForge, &Pace),
) -> Result<Result<CiResult, CiStop>, String> {
    let words = ci_words(run, step, (pr, head));
    let mut looks = 0;
    loop {
        let mut waited = ci_waited(run, &words, forge, pace).await?;
        if let Some(words) = to_the_end(&words, &waited) {
            waited = ci_waited(run, &words, forge, pace).await?;
        }
        looks += 1;
        let is_red = matches!(&waited, Ok(result) if result.verdict == CiVerdict::Red);
        let red = Red::waited(pr, head, false);
        // One that can't be read is told of where its round is made.
        if !is_red || looks == RED_LOOKS || !red.is_gone(forge, pace).await.unwrap_or(false) {
            return Ok(waited);
        }
        pace.sleep(LOOK_SECONDS).await;
    }
}

/// What the operation knows of the step beside its records.
#[derive(Default)]
struct Known {
    ci_ended: bool,
    /// The review has ended, and nothing was heard of CI since.
    agreed: bool,
    /// What only a person or another run of CI can put right. The review goes on
    /// first, and this ends the operation in place of its agreement.
    outside: Option<Ending>,
    /// What CI showed, for an owner that the review asks nothing.
    owed: Vec<(Cause, u32, String)>,
    /// The PRs that a red or a conflict keeps from landing.
    unmet: Vec<String>,
    /// Whether the owner has what CI showed: by the review's request, or by an answer
    /// that left it.
    told: bool,
}

impl Operation<'_> {
    /// Go on with the review beside CI until it is the owner's turn, or the step's
    /// end.
    ///
    /// # Errors
    /// A record or a forge that can't be read or written.
    pub(super) fn beside(&self) -> Result<Halt, String> {
        if let Some(ending) = self.ruled()? {
            return Ok(Halt::Ends(ending));
        }
        if let Some(why) = self.moved()? {
            return Ok(Halt::Ends(again(&why)));
        }
        let run = self.run;
        let made = self.kept.transfer.clone();
        let heard: RefCell<Vec<Heard>> = RefCell::default();
        let mut known = Known::default();
        let heads: Vec<&str> = made.open().map(|(_, head, _)| head.as_str()).collect();
        let failed = failures(self.dir, &heads)?;
        let halt = with_blocking_forge(&run.epic(), async |forge, pace| {
            let mut ci = pin!(async {
                for (pr, head, _) in made.open() {
                    let end = ended(run, &made.step, (pr, head), (forge, pace)).await;
                    heard.borrow_mut().push((pr.clone(), head.clone(), end));
                }
            });
            // What failed at these heads before may have passed since, in a rerun.
            if !failed.is_empty() {
                tokio::select! {
                    biased;
                    () = &mut ci => known.ci_ended = true,
                    () = pace.sleep(LOOK_SECONDS) => {}
                }
            }
            loop {
                let news = heard.take();
                // A cancelled session posts nothing of it: the next one asks CI again.
                if !news.is_empty()
                    && is_cancelled(self.run)?
                    && let Some(halt) = self.stopped()?
                {
                    return Ok(halt);
                }
                // What CI shows comes first, so that the review asks for it too.
                for one in news {
                    known.agreed = false;
                    if let Some(halt) = blocking(|| self.heard(one, &mut known))? {
                        return Ok(halt);
                    }
                }
                if let Some(halt) = blocking(|| self.looked(&mut known))? {
                    return Ok(halt);
                }
                if known.ci_ended {
                    pace.sleep(LOOK_SECONDS).await;
                    continue;
                }
                tokio::select! {
                    biased;
                    () = &mut ci => known.ci_ended = true,
                    () = pace.sleep(LOOK_SECONDS) => {}
                }
            }
        })?;
        if matches!(halt, Halt::Ends(_)) && !known.told {
            for (cause, round, head) in known.owed {
                self.owe(cause, round, &head)?;
            }
        }
        Ok(halt)
    }

    /// Put what CI came to on record.
    fn heard(&self, (pr, head, end): Heard, known: &mut Known) -> Result<Option<Halt>, String> {
        let result = match end? {
            Ok(result) => result,
            Err(stop) => {
                owe_stopped(self.run, &self.kept.transfer.step, &pr, &stop)?;
                return Ok(Some(Halt::Ends(again(&stop.why))));
            }
        };
        keep_slow(self.dir, &result.lines)?;
        match result.verdict {
            CiVerdict::Green => red_round::keep_passed(self.dir, &pr, &head)?,
            CiVerdict::None => {}
            CiVerdict::Manual => {
                let why = again(&result.lines.join(" "));
                known.outside.get_or_insert(why);
            }
            CiVerdict::Conflict => match self.conflicts(&pr, &head)? {
                Ok(round) => {
                    known.unmet.push(format!("conflict {pr} at {head}"));
                    known.owed.push((Cause::Conflict, round, head));
                }
                Err(why) => return Ok(Some(Halt::Ends(again(&why)))),
            },
            CiVerdict::Red => {
                let step = self.kept.transfer.step.clone();
                let (run, dir) = (self.run, self.dir);
                let red = Red::waited(&pr, &head, result.waited_out);
                let found = with_forge(&run.epic(), async |forge, pace| {
                    let at = (forge, pace);
                    let round = match red_round::reserved(at, (run, &step), &red).await? {
                        Ok(round) => round,
                        Err(why) => return Ok(Err(why)),
                    };
                    let outcome = red_round::red(forge, pace, dir, round, &red).await?;
                    Ok(Ok((round, outcome)))
                })?;
                let (round, outcome) = match found {
                    Ok(found) => found,
                    Err(why) => return Ok(Some(Halt::Ends(again(&why)))),
                };
                let last = outcome.lines.first().map_or("", String::as_str);
                match (outcome.code, last.strip_prefix("infra ")) {
                    (0, Some(url)) => {
                        let why = Ending::Escalate(format!("infra {url}"));
                        known.outside.get_or_insert(why);
                    }
                    (0, None) => {
                        known
                            .unmet
                            .push(format!("red-ci {pr} at {head}, round {round}"));
                        known.owed.push((Cause::Red, round, head));
                        let posted = self.post(round, &format!("findings-{round}.md"));
                        if posted != Ending::More(format!("round {round} fix")) {
                            return Ok(Some(Halt::Ends(posted)));
                        }
                    }
                    _ => {
                        let why = format!("round {round} of the red CI is {last}");
                        return Ok(Some(Halt::Ends(again(&why))));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Keep a conflict of `pr` at `head` with its findings, or say why it is another
    /// one by now.
    fn conflicts(&self, pr: &str, head: &str) -> Result<Result<u32, String>, String> {
        let known = conflicts(self.dir, &[head])?;
        if let Some((round, _)) = known.iter().find(|(_, met)| met.pr == pr) {
            return Ok(Ok(*round));
        }
        let change = with_forge(&self.run.epic(), async |forge, _| {
            let read = forge.read_change(pr).await;
            read.map_err(|error| format!("cannot read {pr}: {error}"))
        })?;
        let made = &self.kept.transfer;
        let same = made
            .open()
            .any(|(own, _, target)| own == pr && *target == change.base);
        if change.state != ChangeState::Open || change.head != head || !same {
            return Ok(Err(format!(
                "{pr} is no longer open at {head} on its target, as its owner left it"
            )));
        }
        let round = round_files::reserve_kept(self.run, &made.step, None, &[], |_| Ok(()))?;
        let record = Record {
            heads: made.heads.clone(),
            ..Record::default()
        };
        let why = format!("{pr}: the forge reports a conflict with its target");
        let text = conflict_findings(&record, &change.base, &change.branch, &why);
        write_atomic(&self.dir.join(format!("findings-{round}.md")), &text)?;
        with_forge(&self.run.epic(), async |forge, _| {
            keep_conflict(forge, self.dir, round, pr).await
        })?;
        Ok(Ok(round))
    }

    /// Look at the review once no job of it works.
    fn looked(&self, known: &mut Known) -> Result<Option<Halt>, String> {
        if let Some(halt) = self.stopped()? {
            return Ok(Some(halt));
        }
        if known.agreed && !known.ci_ended {
            return Ok(None);
        }
        let live = (self.ports.effects.live)(self.dir)?;
        if live.iter().any(|job| is_review(&job.name)) {
            return Ok(None);
        }
        let made = &self.kept.transfer;
        let mut args = review_args(self.run, &made.step, &made.prs);
        if !child_panel::is_whole(self.run, &made.step)? {
            args.clone = clones_at(
                self.run,
                &made.step,
                &made.open().map(|it| it.1).collect::<Vec<_>>(),
            );
            // An owner has to start it, and gets what CI shows with that.
            let begun = child_panel::is_begun(self.run, &made.step)?;
            if args.clone.is_empty() && !begun && !known.ci_ended {
                return Ok(None);
            }
        }
        let root = self.ports.root.ok_or("CLAUDE_PLUGIN_ROOT is unset")?;
        let looked = match child_panel::look(self.run, &args, root, self.ports.effects) {
            Ok(looked) => looked,
            Err(why) => {
                let ending = asked(&why).unwrap_or_else(|| again(&why));
                return Ok(Some(Halt::Ends(ending)));
            }
        };
        if let Some(request) = &looked.request {
            let (cause, work) = if request.repairs {
                (Cause::Repair, RoundWork::Fix)
            } else {
                (Cause::Position, RoundWork::Triage)
            };
            let due = Due::new(cause, vec![request.evidence.display().to_string()]);
            one_owner::owe(self.dir, &due)?;
            known.told = true;
            let next = Phase::Round(request.round.into(), work);
            return Ok(Some(Halt::Ends(Ending::More(format!(
                "{next}: {}",
                request.id
            )))));
        }
        let Some(stand) = &looked.stand else {
            return Ok(None);
        };
        if matches!(stand, Stand::Agreed(_)) {
            known.agreed = true;
            if !known.ci_ended {
                return Ok(None);
            }
            if !known.unmet.is_empty() {
                // The owner left it, so its repair isn't asked for again.
                known.told = true;
                let why = known.unmet.join("; ");
                let first = remainders::place(self.run, &made.step, 1);
                let heads: Vec<&str> = made.open().map(|it| it.1.as_str()).collect();
                if conflicts(self.dir, &heads)?.is_empty()
                    && left_to_target(self.dir, &Child::load(self.dir, &first)?, &heads)?
                {
                    return Ok(Some(Halt::Ends(Ending::Escalate(format!(
                        "infra {why}: its target has the same failure, which others repair: once it passes there, merge the target into the PR's branch and push"
                    )))));
                }
                return Ok(Some(Halt::Ends(Ending::Escalate(format!(
                    "stuck {why}: the review has ended, and the owner's answer leaves this"
                )))));
            }
            let first = remainders::place(self.run, &made.step, 1);
            let keys = Child::load(self.dir, &first)?.hand_back();
            let lines = keys
                .iter()
                .map(|(key, value)| format!("handback {key}: {value}"));
            let agreed = Ending::Agreed(lines.collect());
            return Ok(Some(Halt::Ends(known.outside.take().unwrap_or(agreed))));
        }
        Ok(Some(Halt::Ends(held_up(&looked, stand))))
    }
}

/// The clone of `step` at each of `heads`, where one is there. A first review that
/// its owner didn't start is of these.
fn clones_at(run: &Run, step: &str, heads: &[&String]) -> Vec<PathBuf> {
    let (clones, _) = clones_of(run, step);
    let at = |clone: &PathBuf| {
        let git = GixRepository::open(clone).ok()?;
        let head = git.resolve_revision(&Revision::new("HEAD")).ok()?;
        Some(head.to_hex())
    };
    let clones: Vec<_> = (clones.into_iter())
        .filter_map(|clone| Some((at(&clone)?, clone)))
        .collect();
    let of = |head: &String| clones.iter().find(|(at, _)| at == head);
    let found = heads.iter().copied().filter_map(of);
    found.map(|(_, clone)| clone.clone()).collect()
}

/// What the review that `stand` holds up leads to.
fn held_up(looked: &Looked, stand: &Stand) -> Ending {
    let lines = &looked.outcome.lines;
    let out = lines
        .iter()
        .find(|line| line.starts_with(child_panel::SIGNED_OUT));
    if let Some(line) = out {
        return Ending::Escalate(format!("infra {}", one_line(line)));
    }
    let last = lines.last().map_or("", String::as_str);
    match stand {
        Stand::Refused(why) | Stand::Unread(why) => {
            Ending::Escalate(format!("infra {}", one_line(why)))
        }
        // Whether such a call was spent is a judgment, so an owner makes it.
        Stand::Uncertain(_) => {
            let calls = lines.iter().filter(|line| line.starts_with("uncertain "));
            let calls: Vec<&str> = calls.map(String::as_str).collect();
            again(&calls.join("; "))
        }
        // What a job came to stands above the line that says to call again.
        _ if last.starts_with("again: ") => {
            let told = lines[..lines.len() - 1].iter();
            let told = told.filter(|line| !line.starts_with("BGJOB_"));
            again(&told.map(String::as_str).collect::<Vec<_>>().join("; "))
        }
        _ => asked(last).unwrap_or_else(|| again(last)),
    }
}

/// Keep what the owner of `step` hands over with its account `text`, where the
/// review goes on without it: an operation of its own, though nothing was pushed.
///
/// # Errors
/// A PR that isn't open at the head that the hand-back names, and a record or a
/// forge that can't be read or written.
pub fn hand_over(run: &Run, step: &str, dir: &Path, text: &str) -> Result<(), String> {
    let given = parse_owner_v2(&read_optional_file(&dir.join("handback.md"))?, step);
    // `record` says what is wrong with one that can't be read.
    let Ok(given) = given else { return Ok(()) };
    let next = given.next.as_ref().is_some_and(|next| goes_on(&next.phase));
    let (prs, heads) = (&given.owner.mr, &given.owner.head);
    if given.owner.verdict != Verdict::More || !next || prs.is_empty() || loop_of(run).is_none() {
        return Ok(());
    }
    let changes = with_forge(&run.epic(), async |forge, _| {
        let (changes, _) = reviewing::current(forge, prs).await?;
        for change in &changes {
            if let Some(why) = round_inputs::unproven(forge, run, step, change).await? {
                return Err(why);
            }
        }
        Ok(changes)
    })?;
    let table = run.table()?;
    let row = named_step(&table, step)?;
    let (mut all, mut merged) = (Vec::new(), Vec::new());
    for (change, head) in changes.iter().zip(heads) {
        if change.state == ChangeState::Merged {
            let had = row.mr.iter().position(|pr| *pr == change.reference);
            if had.and_then(|at| row.head.get(at)) != Some(&change.head) {
                return Err(format!(
                    "{} was merged at {}, which is not the head that the state has: hand back `escalate`",
                    change.reference, change.head
                ));
            }
            merged.push(change.reference.clone());
            all.push((
                change.reference.clone(),
                change.head.clone(),
                change.base.clone(),
            ));
            continue;
        }
        if change.state != ChangeState::Open || change.head != *head {
            return Err(format!(
                "{} is not open at {head}: push first, and name the pushed head in your hand-back",
                change.reference
            ));
        }
        all.push((change.reference.clone(), head.clone(), change.base.clone()));
    }
    let (owner, _) = newest_owner(dir, step)?;
    let name = run.dir.file_name().unwrap_or_default().to_string_lossy();
    if merged.len() == all.len() {
        return Ok(());
    }
    let words = one_owner::shown_words(dir, &table, row)?;
    let mut made = Transfer::new((&name, step, &owner), all, Vec::new(), &words, text)?;
    made.merged = merged;
    keep_transfer(dir, &made)
}

/// What the review of `step` asks its owner now, with what CI shows at `prs`, each
/// with its head: an owner looks before each push. It starts no job.
///
/// # Errors
/// A record that can't be read. What the forge refuses is told in a line.
pub fn asks(
    run: &Run,
    step: &str,
    prs: &[(String, String)],
    effects: &Effects<'_>,
) -> Result<Vec<String>, String> {
    let dir = run.step_dir(step)?;
    if !child_panel::is_begun(run, step)? {
        return Ok(Vec::new());
    }
    let mut lines = Vec::new();
    for (pr, head) in prs {
        match ci_now(run, step, &dir, (pr, head)) {
            Ok(line) => lines.extend(line),
            Err(why) => lines.push(format!("note the CI of {pr}: {}", one_line(&why))),
        }
    }
    let effects = Effects {
        start: &|_, _, _, _| Ok(String::new()),
        ..*effects
    };
    let names: Vec<String> = prs.iter().map(|(pr, _)| pr.clone()).collect();
    // The caller's own words name the command, and no job starts from here.
    let looked = child_panel::look(run, &review_args(run, step, &names), "", &effects);
    match looked {
        Ok(looked) if looked.request.is_some() => {
            let marks = ["request ", "evidence ", "answer ", "accepts "];
            let of_request = |line: &String| marks.iter().any(|mark| line.starts_with(mark));
            // The turn's own line begins with `request` too.
            let own = looked.outcome.lines.into_iter().filter(of_request);
            lines.extend(own.map(|line| format!("review {line}")));
        }
        Ok(looked) => {
            let last = looked.outcome.lines.last().map_or("", String::as_str);
            lines.push(format!("review asks nothing: {}", one_line(last)));
        }
        Err(why) => lines.push(format!("note the review: {}", one_line(&why))),
    }
    Ok(lines)
}

/// What the CI of `pr` shows at `head` now, a red one put on record once no job of it
/// runs. `None` where it is green or there is none.
fn ci_now(
    run: &Run,
    step: &str,
    dir: &Path,
    (pr, head): (&str, &str),
) -> Result<Option<String>, String> {
    let checks = with_forge(&run.epic(), async |forge, _| {
        match forge.gating_ci(pr, head).await {
            Ok(Gate::Ours { checks, .. }) => Ok(checks),
            Ok(_) => Ok(Vec::new()),
            Err(failure) => Err(failure.to_string()),
        }
    })?;
    let running = checks.iter().filter(|it| it.running()).count();
    let failed: Vec<&Check> = checks.iter().filter(|it| it.failed()).collect();
    if failed.is_empty() {
        if running > 0 {
            return Ok(Some(format!("ci {pr} {head}: {running} still to end")));
        }
        let done = |it: &&Check| matches!(it.state, CheckState::Done(_));
        let wait: Vec<String> = (checks.iter().filter(|it| !done(it)))
            .map(Check::label)
            .collect();
        if !wait.is_empty() {
            return Ok(Some(format!(
                "ci {pr} {head}: {} waits for an approval, or has not come",
                wait.join(", ")
            )));
        }
        if !checks.is_empty() {
            // What was slow is for the check of the push that comes now.
            let words = ci_words(run, step, (pr, head));
            let ended = with_forge(&run.epic(), async |forge, pace| {
                ci_waited(
                    run,
                    &CiWaitArgs {
                        step: None,
                        ..words
                    },
                    forge,
                    pace,
                )
                .await
            })?;
            if let Ok(result) = ended {
                if result.verdict == CiVerdict::Green {
                    red_round::keep_passed(dir, pr, head)?;
                }
                keep_slow(dir, &result.lines)?;
            }
        }
        return Ok(None);
    }
    let is_own = with_forge(&run.epic(), async |forge, _| {
        red_round::has_own_failure(forge, (pr, head), &checks).await
    })?;
    let failed = failed
        .iter()
        .map(|it| it.label())
        .collect::<Vec<_>>()
        .join(", ");
    if !is_own {
        // `advance` has them run again, and only what they show then counts.
        return Ok(Some(format!(
            "ci {pr} {head}: {failed} failed for the infrastructure, which is no repair of yours"
        )));
    }
    let found = with_forge(&run.epic(), async |forge, pace| {
        let red = Red::waited(pr, head, false);
        let round = match red_round::reserved((forge, pace), (run, step), &red).await? {
            Ok(round) => round,
            Err(why) => return Ok(Err(why)),
        };
        let outcome = red_round::red(forge, pace, dir, round, &red).await?;
        Ok(Ok((round, outcome)))
    })?;
    let (round, outcome) = match found {
        Ok(found) => found,
        Err(why) => return Ok(Some(format!("ci {pr} {head}: {why}"))),
    };
    let red = red_round::read(dir, round)?;
    // Optional jobs hold no push: the round says what its repair waits for.
    let open = red.as_ref().filter(|red| red.end == End::Open);
    if let Some(running) = open.map(|red| red.running.len()) {
        return Ok(Some(format!(
            "ci {pr} {head}: {failed} failed, and {running} are still to end: push nothing before they did. Run `ci-wait --ended` as a job, then this again"
        )));
    }
    let known = red.and_then(|red| red.repair);
    if let Some(repair) = known.filter(|repair| repair.head != head) {
        return Ok(Some(format!(
            "ci {pr} {head}: {failed} failed, and round {round} is answered: push its repair, {}",
            repair.head
        )));
    }
    let first = outcome.lines.first().map_or("", String::as_str);
    Ok(Some(format!("ci {pr} {head}: {failed} failed: {first}")))
}
