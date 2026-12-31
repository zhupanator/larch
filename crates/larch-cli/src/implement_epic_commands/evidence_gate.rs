//! The `reviewed` gate of protocol 3 (#9557): what lands is what a reviewer
//! read, and each change since is accounted for.
//!
//! [`Agreed`] says from the review's records alone whether it ended. The rest is
//! verified here: each push since the last reading against the commits, what it
//! repairs against larch's own record of the failure, and what the review left
//! against its file on the PR. The owner's word opens nothing.

use super::{
    Run, all_file_names,
    lift_carry::{Bare, target_of},
    one_owner, programs, red_round, remainders,
    review_cli::ReviewClone,
    same::{LocalGit, is_ancestor},
    write_atomic,
};
use crate::review_engine_commands::{
    checks::recorded,
    child_rounds::{Child, touched},
    driving::save,
};
use larch_adapters::{GixRepository, runtime::LarchRuntime};
use larch_core::{
    checked_run::{CheckState, Verdict as CheckVerdict},
    implement_epic::{
        forge::RunForge,
        identity::{ObjectSource, StackResult, StepPr, same_change, stack_change},
        red_round::RedRound,
        remainder_record,
        requests::{Cause as Owed, Due},
        reviewed::Verdict,
        same::{self, SameGit as _},
        table::Step,
        timeline::is_full_sha,
    },
    review_engine::{
        gate::{Agreed, Permitted},
        left::{Cause, Touched},
        record::Record as _,
        remainder::remainder,
        subject::{Commit, Digest, Place, Revision, Unit},
    },
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// The evidence for the landing, in the step directory.
const EVIDENCE: &str = "review-landing.json";
/// The directory of a step's checks, in the step directory.
const CHECKS: &str = "checks";

/// What the gate asks of a PR's commits.
pub(super) trait Commits {
    /// What the PR changed itself between two revisions, and whether it is the
    /// same change on a newer commit of the target.
    fn touched(&self, before: &Revision, now: &Revision) -> Result<Option<Touched>, String>;
    /// `head` of the PR `pr`, from where it left the target.
    fn revision(&self, pr: &str, head: &str) -> Result<Revision, String>;
    /// Whether `base` is a commit that `head` stands on, and the target's or
    /// one of `others`, the other PRs' heads.
    fn stands_on(&self, base: &str, head: &str, others: &[&str]) -> Result<bool, String>;
    /// Whether `head` makes the change of `before`.
    fn same(&self, before: &str, head: &str) -> Result<bool, String>;
    /// The commit the target is at, when `head` conflicts with it, or with
    /// the target's commit `with`.
    fn conflict(&self, head: &str, with: Option<&str>) -> Result<Option<String>, String>;
}

/// Everything that judging one step takes.
struct Judge<'a> {
    dir: &'a Path,
    agreed: &'a Agreed,
    open: OpenCommits,
}

/// A PR whose head isn't where the review left it.
struct Moved {
    pr: String,
    head: String,
    /// It makes the change that the review left.
    same: bool,
}

/// Judge `step` landing `heads` on `prs`, by the evidence of its review alone.
/// With `keep`, the evidence for a landing is kept in the step directory.
///
/// # Errors
/// A forge read that fails, and a commit that can't be read. A record that can't
/// be read blocks.
pub(super) async fn judge(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    (prs, heads): (&[String], &[String]),
    keep: bool,
) -> Result<Verdict, String> {
    let dir = run.step_dir(&step.name)?;
    let mut now = Vec::new();
    for (pr, head) in prs.iter().zip(heads) {
        // One that merged is judged at the head it merged at.
        now.push(if head == "-" {
            let change = forge.read_change(pr).await;
            change.map_err(|failure| failure.to_string())?.head
        } else {
            head.to_ascii_lowercase()
        });
    }
    let blocked = |why: String| {
        Ok(Verdict::Blocked {
            head: now.join(","),
            why,
        })
    };
    let first = Place {
        subject: run.epic(),
        unit: Unit::Child {
            step: step.name.clone(),
        },
        round: 1,
    };
    let agreed = match Child::load(&dir, &first).and_then(|it| it.history(Agreed::of)) {
        Ok(agreed) => agreed,
        Err(why) => return blocked(why),
    };
    let left = &agreed.left.revisions;
    if prs.is_empty() || left.len() != prs.len() || !prs.iter().all(|pr| agreed.at(pr).is_some()) {
        let read: Vec<&str> = left.iter().map(|it| it.of.as_str()).collect();
        return blocked(format!(
            "the review is of [{}], not of [{}]",
            read.join(","),
            prs.join(",")
        ));
    }
    if let Some(why) = unpublished(forge, run, step, prs, &agreed).await? {
        return blocked(why);
    }
    let moved = match moved(forge, prs, &now, &agreed).await? {
        Ok(moved) => moved,
        Err(why) => return blocked(why),
    };
    let judge = Judge {
        dir: &dir,
        agreed: &agreed,
        open: opener(),
    };
    let landing = if moved.is_empty() && agreed.pushes.is_empty() {
        agreed.landing(&[])?
    } else {
        let mut sources = Vec::new();
        for pr in prs {
            sources.push((pr.as_str(), target_of(forge, pr).await?));
        }
        match in_git(|| judge.prove(&sources, &moved))? {
            Ok(proven) => agreed.landing(&proven)?,
            Err(why) => return blocked(why),
        }
    };
    if keep {
        landing.check()?;
        save(&dir, EVIDENCE, &landing)?;
    }
    Ok(Verdict::Reviewed(format!(
        "round {} read it last, and each change since is accounted for",
        agreed.place().round
    )))
}

/// Why what the review left isn't on the PR as the records have it.
async fn unpublished(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    prs: &[String],
    agreed: &Agreed,
) -> Result<Option<String>, String> {
    let file = "what the review left isn't on record: publish it";
    let Some(named) = remainder_record::of(step) else {
        return Ok(Some(file.to_owned()));
    };
    let texts = remainder(&agreed.left)?;
    let digests = texts.iter().map(|text| Digest::of(text).to_string());
    if named.round != u32::from(agreed.place().round) || !digests.eq(named.digests.iter().cloned())
    {
        return Ok(Some(format!(
            "the step names another record of what the review left than its rounds give: {file}"
        )));
    }
    let pr = step.mr.first().or_else(|| prs.first());
    let pr = pr.ok_or("the step has no PR")?;
    let shown = remainders::read_named(forge, run, (&step.name, pr), &named).await?;
    Ok(shown.err())
}

/// The PRs whose heads `now` aren't where the review left them. The inner error
/// is a push that is called the same and is not.
async fn moved(
    forge: &dyn RunForge,
    prs: &[String],
    now: &[String],
    agreed: &Agreed,
) -> Result<Result<Vec<Moved>, String>, String> {
    for push in &agreed.pushes {
        for it in push.changes.iter().filter(|it| it.equivalent) {
            let (pr, from, to) = (&it.change.pr, &it.change.from, &it.change.to);
            let same = same_change(forge, pr, from.as_str(), to.as_str()).await;
            if !same.map_err(|failure| failure.to_string())? {
                return Ok(Err(format!(
                    "{pr}: {to} is on record as the change of {from}, and isn't"
                )));
            }
        }
    }
    let step: Vec<StepPr> = (agreed.left.revisions.iter())
        .map(|it| StepPr {
            change: it.of.clone(),
            reviewed: it.head.to_string(),
        })
        .collect();
    let mut moved = Vec::new();
    for (pr, head) in prs.iter().zip(now) {
        let Some(last) = agreed.at(pr).filter(|it| it.head.as_str() != head) else {
            continue;
        };
        let found = stack_change(forge, &step, pr, last.head.as_str(), head).await;
        moved.push(Moved {
            pr: pr.clone(),
            head: head.clone(),
            same: found.map_err(|failure| failure.to_string())? != StackResult::Differs,
        });
    }
    Ok(Ok(moved))
}

/// Each PR with its commits.
type Opened<'a> = Vec<(&'a str, Box<dyn Commits>)>;

impl Judge<'_> {
    /// The revisions that the PRs of `moved` land at. The inner error says what
    /// nothing accounts for.
    fn prove(
        &self,
        sources: &[(&str, ObjectSource)],
        moved: &[Moved],
    ) -> Result<Result<Vec<(Revision, Digest)>, String>, String> {
        let mut opened = Vec::new();
        for (pr, source) in sources {
            opened.push((*pr, (self.open)(source)?));
        }
        if let Err(why) = self.pushes(&opened)? {
            return Ok(Err(why));
        }
        let mut proven = Vec::new();
        for (pr, commits) in &opened {
            let Some(of) = moved.iter().find(|it| it.pr == *pr) else {
                continue;
            };
            let last = (self.agreed.at(pr)).ok_or_else(|| format!("{pr} was never reviewed"))?;
            let now = commits.revision(pr, &of.head)?;
            let change = commits.touched(last, &now)?;
            let change = change.ok_or_else(|| format!("{pr} didn't move"))?;
            if !of.same {
                return Ok(Err(self.unaccounted(&**commits, last, &change)?));
            }
            proven.push((now, change.change.digest));
        }
        Ok(Ok(proven))
    }

    /// Whether the pushes that no reviewer read did what their records say, for
    /// something that larch saw fail.
    fn pushes(&self, opened: &Opened<'_>) -> Result<Result<(), String>, String> {
        let mut before = &self.agreed.reviewed;
        for (push, outside) in self.agreed.pushes.iter().zip(&self.agreed.outside) {
            let now = &push.repairs.revisions;
            let changed: Vec<&Touched> = push.changes.iter().filter(|it| !it.equivalent).collect();
            for change in &changed {
                if let Err(why) = as_recorded(opened, (before, now), change)? {
                    return Ok(Err(why));
                }
            }
            for cause in outside.iter().filter(|_| !changed.is_empty()) {
                let mut seen = false;
                for (pr, commits) in opened {
                    if let Some(from) = before.iter().find(|it| it.of == *pr) {
                        seen = seen || failed_before(self.dir, &**commits, cause, from)?;
                    }
                }
                if !seen {
                    let paths = changed.iter().flat_map(|it| it.paths.iter());
                    let paths: Vec<&str> = paths.map(String::as_str).collect();
                    return Ok(Err(format!(
                        "{}, so nothing accounts for the last repair that changed {}",
                        unseen(cause),
                        paths.join(", ")
                    )));
                }
            }
            before = now;
        }
        Ok(Ok(()))
    }

    /// What is wrong with `change`, which follows `last`, and what may become
    /// of it.
    fn unaccounted(
        &self,
        commits: &dyn Commits,
        last: &Revision,
        change: &Touched,
    ) -> Result<String, String> {
        let failed = failure_at(self.dir, commits, last)?;
        let paths = if change.paths.is_empty() {
            "in its target's files alone".to_owned()
        } else {
            change.paths.join(", ")
        };
        let next = match (self.agreed.permitted(failed.is_some()), failed) {
            (Permitted::Check { round }, Some(failed)) => format!(
                "if it repairs {failed}, answer that, and round {round} checks it; else take it back"
            ),
            (Permitted::LastRepair, Some(failed)) => format!(
                "no round is left: if it repairs {failed}, answer that, which puts it on record as a last repair; else take it back"
            ),
            _ => format!(
                "larch has no failed job, check or conflict at {} that it could repair: take it back",
                last.head
            ),
        };
        Ok(format!(
            "nothing accounts for the change of {} from {} to {}: {paths}; {next}",
            last.of, last.head, change.change.to
        ))
    }
}

/// Whether a push made `change`, as its record says, between the revisions
/// `before` and `now` of the step's PRs.
fn as_recorded(
    opened: &Opened<'_>,
    (before, now): (&[Revision], &[Revision]),
    change: &Touched,
) -> Result<Result<(), String>, String> {
    let pr = change.change.pr.as_str();
    let commits = opened.iter().find(|(of, _)| *of == pr).map(|(_, it)| it);
    let own = |of: &'_ [Revision]| of.iter().find(|it| it.of == pr).cloned();
    let (Some(commits), Some(from), Some(to)) = (commits, own(before), own(now)) else {
        return Ok(Err(format!("{pr} has no revision in the record of a push")));
    };
    for (it, all) in [(&from, before), (&to, now)] {
        let others: Vec<&str> = (all.iter().filter(|other| other.of != pr))
            .map(|other| other.head.as_str())
            .collect();
        if !commits.stands_on(it.base.as_str(), it.head.as_str(), &others)? {
            return Ok(Err(format!(
                "{pr}: {} stands on no commit {} of its target",
                it.head, it.base
            )));
        }
    }
    Ok(if commits.touched(&from, &to)?.as_ref() == Some(change) {
        Ok(())
    } else {
        Err(format!(
            "{pr}: the record of the push to {} isn't what it changed",
            to.head
        ))
    })
}

/// Whether larch saw `cause` at `from`, before the push that repairs it. An item
/// is held to its round by [`Agreed::of`].
///
/// # Errors
/// A record or a commit that can't be read.
fn failed_before(
    dir: &Path,
    commits: &dyn Commits,
    cause: &Cause,
    from: &Revision,
) -> Result<bool, String> {
    let head = from.head.as_str();
    match cause {
        Cause::Item(_) => Ok(true),
        Cause::Conflict(with) => Ok(commits.conflict(head, Some(with.as_str()))?.is_some()),
        Cause::Job(_) => {
            for red in reds(dir, from)? {
                if jobs(&red).any(|name| Cause::job(name) == *cause)
                    && commits.same(head, &red.head)?
                {
                    return Ok(true);
                }
            }
            for (name, of) in failed_checks(dir)? {
                if Cause::job(&name) == *cause && commits.same(head, &of)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
}

fn unseen(cause: &Cause) -> String {
    format!("larch has no record of {cause} where the review left the PR")
}

/// What larch saw fail at `last`, in words; `None` when nothing did.
///
/// # Errors
/// As [`failed_before`].
fn failure_at(
    dir: &Path,
    commits: &dyn Commits,
    last: &Revision,
) -> Result<Option<String>, String> {
    let head = last.head.as_str();
    for red in reds(dir, last)? {
        if commits.same(head, &red.head)? {
            let names: Vec<&str> = jobs(&red).collect();
            return Ok(Some(format!("the red CI ({})", names.join(", "))));
        }
    }
    for (name, of) in failed_checks(dir)? {
        if commits.same(head, &of)? {
            return Ok(Some(format!("the failed check `{name}`")));
        }
    }
    let conflict = commits.conflict(head, None)?;
    Ok(conflict.map(|with| format!("the conflict with {with}")))
}

/// The red rounds of the PR that `of` is of, the newest first.
fn reds(dir: &Path, of: &Revision) -> Result<Vec<RedRound>, String> {
    let names = all_file_names(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut rounds: Vec<u32> = (names.iter())
        .filter_map(|name| {
            name.strip_prefix("red-")?
                .strip_suffix(".json")?
                .parse()
                .ok()
        })
        .collect();
    rounds.sort_unstable_by(|one, other| other.cmp(one));
    let mut reds = Vec::new();
    for round in rounds {
        reds.extend(red_round::read(dir, round)?.filter(|red| red.subject == of.of));
    }
    Ok(reds)
}

/// The failed jobs of `red`, by name.
fn jobs(red: &RedRound) -> impl Iterator<Item = &str> {
    let own = red.jobs.iter().map(|job| job.name.as_str());
    let others = red.repeats.iter().chain(&red.unchecked);
    own.chain(others.filter(|it| it.failed).map(|it| it.name.as_str()))
}

/// The checks of the step that failed on a commit without any change beside it,
/// the newest first: the words and the commit.
fn failed_checks(dir: &Path) -> Result<Vec<(String, String)>, String> {
    let launches = recorded(&dir.join(CHECKS))?;
    let failed = launches.into_iter().rev().filter_map(|launch| {
        let CheckState::Ended(record) = launch.state else {
            return None;
        };
        let start = record.start;
        let counts = start.subject.is_some() && is_full_sha(&start.head);
        (matches!(
            record.verdict,
            CheckVerdict::Failed | CheckVerdict::Contradictory
        ) && counts)
            .then(|| (start.command.join(" "), start.head))
    });
    Ok(failed.collect())
}

/// Refuse a last repair of what larch didn't see fail, before it goes on record.
/// `clone` has every commit of the PRs, which stood at `before` and are at `now`.
///
/// # Errors
/// Says what isn't on record, and what can't be read.
pub fn hold_to_failure(
    dir: &Path,
    clone: &Path,
    causes: &[Cause],
    (before, now): (&[Revision], &[Revision]),
) -> Result<(), String> {
    in_git(|| {
        for cause in causes {
            let mut seen = false;
            for to in now {
                let Some(from) = before.iter().find(|it| it.of == to.of) else {
                    continue;
                };
                let commits = Clone {
                    git: LocalGit::open(clone)?,
                    dir: clone.to_path_buf(),
                    target: to.base.to_string(),
                    bare: None,
                };
                seen = seen || failed_before(dir, &commits, cause, from)?;
            }
            if !seen {
                return Err(format!(
                    "{}: after the last round only what failed there is repaired",
                    unseen(cause)
                ));
            }
        }
        Ok(())
    })
}

/// A block goes to the step's owner: its next request names a file with the
/// reason.
///
/// # Errors
/// Names a file that can't be written.
pub(super) fn owe(run: &Run, step: &str, head: &str, why: &str) -> Result<(), String> {
    let dir = run.step_dir(step)?;
    let text = format!("# Why {step} can't land\n\nno review of {head}: {why}\n");
    let file = dir.join(format!(
        "not-accounted-{}.md",
        &Digest::of(&text).as_str()[..12]
    ));
    write_atomic(&file, &text)?;
    let due = Due {
        head: is_full_sha(head).then(|| head.to_owned()),
        ..Due::new(Owed::Repair, vec![file.display().to_string()])
    };
    one_owner::owe(&dir, &due)
}

/// Run `work`, whose Git work has runtimes of its own, on a thread apart from
/// the forge call's.
fn in_git<T: Send>(work: impl FnOnce() -> Result<T, String> + Send) -> Result<T, String> {
    let result = std::thread::scope(|scope| scope.spawn(programs::handed_on(work)).join());
    programs::joined(result, "the Git work of the review's gate")?
}

/// Opens the commits of a PR.
pub(super) type OpenCommits =
    Arc<dyn Fn(&ObjectSource) -> Result<Box<dyn Commits>, String> + Send + Sync>;

/// The commits of the PR that `source` is of, fetched from its project.
fn fetched(source: &ObjectSource) -> Result<Box<dyn Commits>, String> {
    let bare = Bare::fetch(source)?;
    Ok(Box::new(Clone {
        git: LocalGit::open(bare.dir())?,
        dir: bare.dir().to_path_buf(),
        target: bare.target(source)?,
        bare: Some(bare),
    }))
}

#[cfg(not(test))]
fn opener() -> OpenCommits {
    Arc::new(fetched)
}

#[cfg(test)]
fn opener() -> OpenCommits {
    TEST_COMMITS.with_borrow(|own| own.clone().unwrap_or_else(|| Arc::new(fetched)))
}

#[cfg(test)]
thread_local! {
    /// What a test's PRs have for commits.
    pub(super) static TEST_COMMITS: std::cell::RefCell<Option<OpenCommits>> =
        const { std::cell::RefCell::new(None) };
}

/// [`Commits`] in a clone: the owner's, or a bare one that fetches a commit it
/// doesn't hold.
struct Clone {
    git: LocalGit,
    dir: PathBuf,
    target: String,
    bare: Option<Bare>,
}

impl Clone {
    fn need(&self, commit: &str) -> Result<(), String> {
        match &self.bare {
            Some(bare) if bare.read(commit).is_none() => Err(format!("{commit} can't be read")),
            _ => Ok(()),
        }
    }

    fn is_below(&self, one: &str, other: &str) -> Result<bool, String> {
        let repository = GixRepository::open_ignoring_environment(&self.dir)
            .map_err(|error| error.to_string())?;
        is_ancestor(&repository, one, other)
    }
}

impl Commits for Clone {
    fn touched(&self, before: &Revision, now: &Revision) -> Result<Option<Touched>, String> {
        for it in [before, now] {
            self.need(it.head.as_str())?;
            self.need(it.base.as_str())?;
        }
        let runner = programs::programs();
        let clone = ReviewClone::new(&self.dir, &runner);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        runtime.block_on(touched(&clone, before, now))
    }

    fn revision(&self, pr: &str, head: &str) -> Result<Revision, String> {
        self.need(head)?;
        Ok(Revision {
            of: pr.to_owned(),
            base: Commit::new(&self.git.merge_base(&self.target, head)?)?,
            head: Commit::new(head)?,
        })
    }

    fn stands_on(&self, base: &str, head: &str, others: &[&str]) -> Result<bool, String> {
        self.need(base)?;
        self.need(head)?;
        if !self.is_below(base, head)? {
            return Ok(false);
        }
        if self.is_below(base, &self.target)? {
            return Ok(true);
        }
        for other in others {
            self.need(other)?;
            if self.is_below(base, other)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn same(&self, before: &str, head: &str) -> Result<bool, String> {
        self.need(before)?;
        self.need(head)?;
        Ok(same::judge(&self.git, &self.target, before, head)? == same::Verdict::Same)
    }

    fn conflict(&self, head: &str, with: Option<&str>) -> Result<Option<String>, String> {
        self.need(head)?;
        let with = with.unwrap_or(&self.target);
        self.need(with)?;
        if !self.is_below(with, &self.target)? {
            return Ok(None);
        }
        Ok((self.git.replay(head, with)?.is_none()).then(|| with.to_owned()))
    }
}
