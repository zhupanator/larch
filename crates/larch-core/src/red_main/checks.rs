//! The default branch by the checks of its newest commits, whoever reports
//! them (#10537): all of them on GitLab, and on GitHub those of other providers,
//! beside the runs of its workflows.

use crate::implement_epic::{
    ci::{
        Check, CheckState, Conclusion, NEEDS_FAILED, NO_RUNNER, Optional, Producer, missing_check,
    },
    forge::{DefaultCi, Failure, RunForge},
};
use std::collections::{BTreeMap, BTreeSet};

/// All checks together, as a claim names them beside the workflows.
pub const CHECKS: &str = "the checks of the default branch";
/// The most of the newest commits that are looked at. A filter by path can keep
/// a check from the newest ones.
pub const MOST_COMMITS: usize = 10;

/// What the checks say of the default branch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum BranchState {
    /// No commit has a check.
    #[default]
    Nothing,
    /// None of the checks failed, and one of them has no result. The newest
    /// results of those that passed.
    Open(Vec<Passed>),
    Known(Verdict),
}

/// The newest result of each check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verdict {
    /// The newest commit that is red, or one that all green results contain.
    pub commit: String,
    /// When the last of these results came, in seconds since 1970. A later
    /// verdict has a later one, also where a check ran again.
    pub ended: u64,
    /// The checks whose newest result failed, the newest commit's first; none
    /// when the branch is green.
    pub failed: Vec<Failed>,
    /// Those that passed, the newest commit's first.
    pub passed: Vec<Passed>,
}

/// A check whose newest result is bad.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Failed {
    pub commit: String,
    pub check: Check,
}

/// A check whose newest result is good.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Passed {
    pub name: String,
    pub commit: String,
    pub ended: u64,
}

/// Begins the name of each failure that is read from the checks.
pub const NAMED: &str = "check ";

/// The name of a check among those of all workflows and providers.
#[must_use]
pub fn name_of(check: &Check) -> String {
    if check.producer == Producer::Run {
        name_of_run(&check.workflow)
    } else {
        format!("{NAMED}{}", check.label())
    }
}

/// That of a run whose failure no job shows, as one that couldn't start.
fn name_of_run(workflow: &str) -> String {
    format!("{NAMED}run of {workflow}")
}

/// The names of all checks of `commits`, whatever their results.
#[must_use]
pub fn names(commits: &[(String, Vec<Check>)]) -> BTreeSet<String> {
    let all = commits.iter().flat_map(|(_, checks)| checks);
    all.map(name_of).collect()
}

/// Whether a job has ended that its run passes without, whatever its result.
fn is_waived(check: &Check) -> bool {
    let has_result = matches!(
        check.state,
        CheckState::Done(Conclusion::Success | Conclusion::Neutral)
    );
    (has_result || check.failed()) && check.optional != Optional::No && !check.required
}

/// Whether the check passed. `None` for one that says nothing of its commit: it
/// runs, waits for a person, was skipped or cancelled, or the forge itself failed.
fn passed(check: &Check) -> Option<bool> {
    if check.infra.is_some() || check.cause.as_deref() == Some(NO_RUNNER) {
        return None;
    }
    if is_waived(check) {
        return Some(true);
    }
    match check.state {
        CheckState::Done(Conclusion::Success | Conclusion::Neutral) => Some(true),
        CheckState::Done(Conclusion::Failure | Conclusion::TimedOut) => Some(false),
        _ => None,
    }
}

/// When the check ended, in seconds since 1970.
pub(super) fn ended(check: &Check) -> u64 {
    let end = check.completed.or(check.started);
    end.and_then(|end| u64::try_from(end).ok()).unwrap_or(0)
}

/// The jobs of `commits`, the newest first, that the forge itself failed and may
/// run again, where that is the newest result of their check.
#[must_use]
pub fn broken(commits: &[(String, Vec<Check>)]) -> Vec<&Check> {
    let mut seen = BTreeSet::new();
    let checks = commits.iter().flat_map(|own| &own.1);
    let newest = checks.filter(|check| {
        let has_result = check.infra.is_some() || check.running() || passed(check).is_some();
        has_result && seen.insert(name_of(check))
    });
    let is_broken = |check: &&Check| {
        // It can't run without the job it needs, or a runner.
        let may_run = !matches!(
            check.infra.as_deref(),
            None | Some(NEEDS_FAILED | NO_RUNNER)
        );
        may_run && check.required && check.failed()
    };
    newest.filter(is_broken).collect()
}

/// Judge the branch by the checks of its `commits`, the newest first. One whose
/// checks came at several times has an entry for each, the newest first.
///
/// Each counts, required or not, but for one that its run may pass without. It
/// does by its own newest result, so one that is missing or still runs at a
/// commit is neither green nor red there.
#[must_use]
pub fn judge(commits: &[(String, Vec<Check>)]) -> BranchState {
    if commits.iter().all(|(_, checks)| checks.is_empty()) {
        return BranchState::Nothing;
    }
    // A running one can't be shown to be optional before it ends.
    let decides = |check: &&Check| check.optional == Optional::No || check.running();
    // By name, where the newest result is. That of a job which its run passed
    // without ends the failure that it had in a run that failed.
    let mut newest: BTreeMap<String, usize> = BTreeMap::new();
    let mut good_runs = Vec::new();
    let mut running = BTreeSet::new();
    for (at, (commit, checks)) in commits.iter().enumerate() {
        let is_seen = |check: &&Check| decides(check) || is_waived(check);
        for check in checks.iter().filter(is_seen) {
            if passed(check).is_some() {
                newest.entry(name_of(check)).or_insert(at);
            } else if check.running() {
                running.insert(name_of(check));
            }
        }
        // A run that failed without a job is over once the workflow runs well.
        let workflows: BTreeSet<_> = checks.iter().map(|check| &check.workflow).collect();
        for workflow in workflows {
            let own = || checks.iter().filter(|check| check.workflow == *workflow);
            let is_good = own().any(|check| passed(check) == Some(true))
                && own().all(|check| !check.running() && passed(check) != Some(false));
            let name = name_of_run(workflow);
            if is_good && !newest.contains_key(&name) {
                good_runs.push(Passed {
                    name: name.clone(),
                    commit: commit.clone(),
                    ended: own().map(ended).max().unwrap_or(0),
                });
                newest.insert(name, at);
            }
        }
    }
    let results = |at: usize, good: bool| {
        let newest = &newest;
        (commits[at].1.iter())
            .filter(move |check| passed(check) == Some(good))
            .filter(move |check| newest.get(&name_of(check)) == Some(&at))
    };
    let passed_of = |at: usize, check: &Check| Passed {
        name: name_of(check),
        commit: commits[at].0.clone(),
        ended: ended(check),
    };
    let good = || {
        let all = (0..commits.len()).flat_map(|at| results(at, true).map(move |own| (at, own)));
        all.map(|(at, check)| (decides(&check), passed_of(at, check)))
    };
    let deciding: Vec<_> = good().filter(|own| own.0).map(|own| own.1).collect();
    let passed = good().map(|own| own.1).chain(good_runs).collect();
    let bad = |at: usize| {
        let own = results(at, false).filter(decides);
        own.map(move |check| Failed {
            commit: commits[at].0.clone(),
            check: check.clone(),
        })
    };
    let failed: Vec<_> = (0..commits.len()).flat_map(bad).collect();
    if let Some(newest) = failed.first() {
        return BranchState::Known(Verdict {
            commit: newest.commit.clone(),
            ended: failed
                .iter()
                .map(|own| ended(&own.check))
                .max()
                .unwrap_or(0),
            failed,
            passed,
        });
    }
    let is_open = running.iter().any(|name| !newest.contains_key(name));
    match deciding.last() {
        Some(oldest) if !is_open => BranchState::Known(Verdict {
            commit: oldest.commit.clone(),
            ended: deciding.iter().map(|own| own.ended).max().unwrap_or(0),
            failed: Vec::new(),
            passed,
        }),
        _ => BranchState::Open(passed),
    }
}

/// The log of the job behind `check`, by which its failed tests are named.
///
/// # Errors
/// None: a log too large, or one that can't be read now, is none.
pub async fn log_of(
    forge: &dyn RunForge,
    project: &str,
    check: &Check,
) -> Result<Option<String>, Failure> {
    // Another provider's check and a whole pipeline have no job, and the name
    // says enough.
    if check.job.parse::<u64>().is_err() {
        return Ok(None);
    }
    let log = forge.job_log(project, &check.job).await;
    Ok(log.unwrap_or_default())
}

/// The end of a GitLab pipeline as a check, which fails only for what no job
/// shows, such as its configuration.
fn pipeline_of(read: &DefaultCi) -> Option<Check> {
    let is_shown =
        |bad: &dyn Fn(&Check) -> bool| read.checks.iter().any(|own| own.required && bad(own));
    let conclusion = match read.status.as_str() {
        "success" => Conclusion::Success,
        // With a job that failed, the pipeline itself came about. One that the forge
        // failed shows nothing.
        "failed" if is_shown(&|own| passed(own) == Some(false)) => Conclusion::Success,
        "failed" if is_shown(&Check::failed) => return None,
        "failed" => Conclusion::Failure,
        _ => return None,
    };
    Some(Check {
        workflow: "pipeline".to_owned(),
        state: CheckState::Done(conclusion),
        url: read.url.clone(),
        producer: Producer::Run,
        ..missing_check("run".to_owned())
    })
}

/// What the pipeline `read` says of its commit: each job as the pipeline takes
/// it, and its own end where no job shows that.
#[must_use]
pub fn of_pipeline(read: DefaultCi) -> Vec<Check> {
    let whole = pipeline_of(&read);
    let mut checks = read.checks;
    checks.extend(whole);
    for check in &mut checks {
        check.completed = check.completed.or(check.started).or(read.ended);
        // A job of GitLab says itself that it may fail.
        if !check.required && check.producer != Producer::Run {
            check.optional = Optional::Ordinary;
        }
    }
    checks
}

#[cfg(test)]
mod tests {
    use super::{BranchState, Verdict, judge, of_pipeline, pipeline_of};
    use crate::implement_epic::ci::{
        Check, CheckState, Conclusion, Optional, Producer, missing_check,
    };
    use crate::implement_epic::forge::DefaultCi;

    fn check(name: &str, state: CheckState, ended: i64) -> Check {
        Check {
            state,
            required: false,
            optional: Optional::No,
            completed: Some(ended),
            ..missing_check(name.to_owned())
        }
    }

    fn done(name: &str, conclusion: Conclusion, ended: i64) -> Check {
        check(name, CheckState::Done(conclusion), ended)
    }

    fn state(commits: &[&[Check]]) -> BranchState {
        let commits: Vec<_> = commits
            .iter()
            .enumerate()
            .map(|(at, checks)| (format!("c{at}"), checks.to_vec()))
            .collect();
        judge(&commits)
    }

    /// The commit, the end and the names of what failed.
    fn known(state: BranchState) -> (String, u64, Vec<String>) {
        let BranchState::Known(Verdict {
            commit,
            ended,
            failed,
            ..
        }) = state
        else {
            panic!("{state:?}");
        };
        let failed = failed.into_iter().map(|own| own.check.name).collect();
        (commit, ended, failed)
    }

    const GOOD: Conclusion = Conclusion::Success;
    const BAD: Conclusion = Conclusion::Failure;

    #[test]
    fn a_check_counts_unless_its_run_may_pass_without_it() {
        let (good, bad) = (done("build", GOOD, 5), done("lint", BAD, 7));
        let red = known(state(&[&[good.clone(), bad.clone()]]));
        assert_eq!(red, ("c0".to_owned(), 7, vec!["lint".to_owned()]));
        // A required one beside it changes nothing.
        let mut required = good.clone();
        required.required = true;
        assert_eq!(known(state(&[&[required, bad.clone()]])).2, ["lint"]);
        let may_fail = Check {
            optional: Optional::Ordinary,
            ..bad.clone()
        };
        // It ends what the same job did in a run that failed.
        let passed = known(state(&[&[good, may_fail], std::slice::from_ref(&bad)]));
        assert_eq!(passed, ("c0".to_owned(), 5, Vec::new()));
        // A pipeline says it by whether the job may fail.
        for (required, failed) in [(true, 1), (false, 0)] {
            let pipeline = DefaultCi {
                status: if required { "failed" } else { "success" }.to_owned(),
                checks: vec![
                    Check {
                        required,
                        ..bad.clone()
                    },
                    Check {
                        required: true,
                        ..done("build", GOOD, 5)
                    },
                ],
                ..DefaultCi::default()
            };
            assert_eq!(known(state(&[&of_pipeline(pipeline)])).2.len(), failed);
        }
    }

    #[test]
    fn what_has_no_result_is_neither_green_nor_red() {
        assert_eq!(state(&[&[], &[]]), BranchState::Nothing);
        for open in [
            CheckState::Pending,
            CheckState::Running,
            CheckState::WaitingApproval,
            CheckState::Done(Conclusion::Cancelled),
            CheckState::Done(Conclusion::Skipped),
        ] {
            let open = check("build", open, 9);
            assert_eq!(
                state(&[std::slice::from_ref(&open)]),
                BranchState::Open(Vec::new())
            );
            // An older result stands meanwhile.
            let red = state(&[&[open], &[done("build", BAD, 3)]]);
            assert_eq!(known(red), ("c1".to_owned(), 3, vec!["build".to_owned()]));
        }
        let mut infra = done("build", BAD, 9);
        infra.infra = Some("no-runner".to_owned());
        assert_eq!(state(&[&[infra]]), BranchState::Open(Vec::new()));
    }

    #[test]
    fn a_check_that_runs_without_a_result_leaves_the_others_open() {
        let (lint, runs) = (done("lint", GOOD, 9), check("test", CheckState::Running, 9));
        let open = state(&[&[lint.clone(), runs.clone()]]);
        let BranchState::Open(passed) = open else {
            panic!("{open:?}");
        };
        assert_eq!(passed[0].name, "check required/lint");
        // Its last result counts, whatever it is.
        let states = state(&[&[lint, runs], &[done("test", GOOD, 3)]]);
        assert_eq!(known(states), ("c1".to_owned(), 9, Vec::new()));
    }

    #[test]
    fn a_pipeline_that_failed_without_a_job_is_red_until_the_next_good_one() {
        let of = |status: &str, checks: &[Check]| DefaultCi {
            status: status.to_owned(),
            checks: checks.to_vec(),
            ..DefaultCi::default()
        };
        let bad = Check {
            required: true,
            ..done("build", BAD, 3)
        };
        let by_forge = Check {
            infra: Some("no-runner".to_owned()),
            ..bad.clone()
        };
        for unclear in [of("running", &[]), of("", &[]), of("failed", &[by_forge])] {
            assert_eq!(pipeline_of(&unclear), None);
        }
        // A job that failed says so itself, and that the pipeline came about.
        let by_job = pipeline_of(&of("failed", &[bad])).expect("a check");
        let red = pipeline_of(&of("failed", &[])).expect("a check");
        let green = pipeline_of(&of("success", &[])).expect("a check");
        let commits: [&[Check]; 2] = [std::slice::from_ref(&red), &[]];
        assert_eq!(known(state(&commits)).2, ["run"]);
        for later in [green, by_job] {
            let state = state(&[&[later], std::slice::from_ref(&red)]);
            assert_eq!(known(state).2, [""; 0]);
        }
    }

    /// What still fails since an earlier commit is told with that commit.
    #[test]
    fn every_failure_that_no_later_result_ended_is_told() {
        let (docs, build) = (done("docs", BAD, 9), done("build", BAD, 5));
        let lint = |conclusion| done("lint", conclusion, 4);
        let commits: [&[Check]; 3] = [&[docs, lint(GOOD)], &[build, lint(BAD)], &[lint(BAD)]];
        let BranchState::Known(verdict) = state(&commits) else {
            panic!("no verdict");
        };
        let failed = verdict.failed.iter();
        let failed: Vec<_> = failed
            .map(|own| (own.commit.as_str(), own.check.name.as_str()))
            .collect();
        assert_eq!(failed, [("c0", "docs"), ("c1", "build")]);
        assert_eq!((verdict.commit.as_str(), verdict.ended), ("c0", 9));
    }

    #[test]
    fn a_later_good_run_ends_what_an_earlier_one_left_unclear() {
        let of = |workflow: &str, mut check: Check| {
            workflow.clone_into(&mut check.workflow);
            check
        };
        // A required workflow failed by one job, and another that may fail is
        // required with it. The next run passes without that one.
        let (build, lint) = (done("build", GOOD, 9), done("lint", BAD, 9));
        let red = |name: &str| Check {
            required: true,
            ..of("ci", done(name, BAD, 3))
        };
        let green = Check {
            required: true,
            ..of("ci", build)
        };
        let waived = Check {
            optional: Optional::Ordinary,
            ..of("ci", lint)
        };
        let commits: [&[Check]; 2] = [&[green, waived], &[red("build"), red("lint")]];
        let BranchState::Known(verdict) = state(&commits) else {
            panic!("no verdict");
        };
        assert_eq!(verdict.failed, []);
        let names: Vec<_> = verdict.passed.iter().map(|own| own.name.as_str()).collect();
        assert_eq!(
            names,
            ["check ci/build", "check ci/lint", "check run of ci"]
        );
        // A run that couldn't start has no job, and the next one no such check.
        let mut run = of("ci", done("run", BAD, 3));
        run.producer = Producer::Run;
        let good = of("ci", done("build", GOOD, 9));
        let of_other = of("nightly", done("build", GOOD, 9));
        for (newest, failed) in [(good, 0), (of_other, 1)] {
            let state = state(&[&[newest], std::slice::from_ref(&run)]);
            assert_eq!(known(state).2.len(), failed);
        }
    }

    #[test]
    fn each_check_counts_by_its_newest_result() {
        let (lint, fixed) = (done("lint", GOOD, 9), done("build", GOOD, 8));
        let red = done("build", BAD, 4);
        // A filter by path kept the build from the newest commit.
        let states = state(&[std::slice::from_ref(&lint), &[red.clone(), lint.clone()]]);
        assert_eq!(
            known(states),
            ("c1".to_owned(), 4, vec!["build".to_owned()])
        );
        let states = state(&[&[lint.clone(), fixed.clone()], &[red]]);
        assert_eq!(known(states), ("c0".to_owned(), 9, Vec::new()));
        // Every result is contained in the commit that is named.
        let states = state(&[&[lint], &[fixed]]);
        assert_eq!(known(states).0, "c1");
    }
}
