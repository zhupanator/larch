//! The default branch by the checks of its newest commits, whoever reports
//! them: for a repository without larch's own workflows (#10537).

use super::{SCAN, Workflow};
use crate::implement_epic::{
    ci::{Check, CheckState, Conclusion, NO_RUNNER, Optional, Producer, missing_check},
    forge::{Commit, DefaultCi, Failure, RunForge, RunFuture},
};
use std::collections::{BTreeMap, BTreeSet};

/// All checks together, as a claim names them beside the workflows.
pub const CHECKS: Workflow = Workflow {
    name: "the checks of the default branch",
    file: "",
};
/// How many of the newest commits are looked at. A filter by path can keep a
/// check from the newest one.
const COMMITS: usize = 3;
/// The same while all their checks still run.
const MOST_COMMITS: usize = 10;

/// The app by which GitHub's code scanning reports. Its red is of another kind,
/// as that of [`SCAN`].
pub const SCAN_APP: &str = "github-advanced-security";

/// What the checks say of the default branch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum BranchState {
    /// No commit has a check.
    #[default]
    Nothing,
    /// None of the checks that decide failed, and one of them has no result, or
    /// what decides isn't known. The newest results of those that passed.
    Open(Vec<Passed>),
    Known(Verdict),
}

/// The newest result of each check that decides.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verdict {
    /// The commit that is red, or one that all green results contain.
    pub commit: String,
    /// When the last of these results came, in seconds since 1970. A later
    /// verdict has a later one, also where a check ran again.
    pub ended: u64,
    /// The checks that failed at `commit`; none when the branch is green.
    pub failed: Vec<Check>,
    /// Those that passed, the newest commit's first.
    pub passed: Vec<Passed>,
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
fn ended(check: &Check) -> u64 {
    let end = check.completed.or(check.started);
    end.and_then(|end| u64::try_from(end).ok()).unwrap_or(0)
}

/// Judge the branch by the checks of its `commits`, the newest first.
///
/// Required checks decide; without `names_required` every check does that is
/// not shown to be optional. Each counts by its own newest result, so one that
/// is missing or still runs at a commit is neither green nor red there.
#[must_use]
pub fn judge(commits: &[(String, Vec<Check>)], names_required: bool) -> BranchState {
    if commits.iter().all(|(_, checks)| checks.is_empty()) {
        return BranchState::Nothing;
    }
    let decides = |check: &&Check| {
        if names_required {
            check.required
        } else {
            // A running one can't be shown to be optional before it ends.
            check.optional == Optional::No || check.running()
        }
    };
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
    for (at, (commit, _)) in commits.iter().enumerate() {
        let failed: Vec<_> = results(at, false).filter(decides).cloned().collect();
        if !failed.is_empty() {
            return BranchState::Known(Verdict {
                commit: commit.clone(),
                ended: failed.iter().map(ended).max().unwrap_or(0),
                failed,
                passed,
            });
        }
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

/// The end of a GitLab pipeline as a check: it passed, or it failed for what no
/// job shows, such as its configuration.
fn pipeline_of(read: &DefaultCi) -> Option<Check> {
    let is_shown = || read.checks.iter().any(|own| own.failed() && own.required);
    let conclusion = match read.status.as_str() {
        "success" => Conclusion::Success,
        "failed" if !is_shown() => Conclusion::Failure,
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

/// Read `branch`, the default one of `project`, by the checks of its newest
/// commits, without those of the workflow `beside`, which is judged by its runs. `ci_at`
/// gives the CI of a commit on a branch.
///
/// # Errors
/// When the forge can't be asked.
pub async fn read<'a>(
    forge: &dyn RunForge,
    project: &str,
    branch: &str,
    beside: Option<&str>,
    ci_at: impl Fn(String, String) -> RunFuture<'a, Option<DefaultCi>>,
) -> Result<BranchState, Failure> {
    let mut commits: Vec<(String, Vec<Check>)> = Vec::new();
    let mut names_required = Some(false);
    let mut next = Some(branch.to_owned());
    while let Some(at) = next.filter(|_| commits.len() < MOST_COMMITS) {
        let Commit { id, parents } = forge.commit(project, &at).await?;
        let read = ci_at(id.clone(), branch.to_owned()).await?;
        let read = read.unwrap_or_default();
        let whole = pipeline_of(&read);
        let is_pipeline = !read.status.is_empty();
        let DefaultCi {
            mut checks,
            requires,
            undecided,
            ended,
            ..
        } = read;
        checks.extend(whole);
        if !checks.is_empty() {
            names_required = requires;
        }
        checks.retain(|check| {
            let is_scan = check.workflow == SCAN.name || check.workflow == SCAN_APP;
            beside != Some(check.workflow.as_str()) && (check.required || !is_scan)
        });
        for check in &mut checks {
            if undecided.contains(&check.job) {
                check.state = CheckState::Running;
            }
            check.completed = check.completed.or(check.started).or(ended);
            // A job of GitLab says itself that it may fail.
            if is_pipeline && !check.required {
                check.optional = Optional::Ordinary;
            }
        }
        commits.push((id, checks));
        let state = judge(&commits, names_required.unwrap_or(true));
        let runs = |(_, checks): &(_, Vec<Check>)| {
            let mut checks = checks.iter();
            checks.any(|check| check.running() && (check.required || names_required == Some(false)))
        };
        let is_open = matches!(state, BranchState::Open(_)) && commits.iter().any(runs);
        if commits.len() >= COMMITS && !is_open {
            break;
        }
        next = parents.into_iter().next();
    }
    Ok(names_required.map_or_else(
        // Which checks decide isn't known.
        || BranchState::Open(Vec::new()),
        |names_required| judge(&commits, names_required),
    ))
}

#[cfg(test)]
mod tests {
    use super::{BranchState, Verdict, judge, pipeline_of};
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

    fn state(commits: &[&[Check]], names_required: bool) -> BranchState {
        let commits: Vec<_> = commits
            .iter()
            .enumerate()
            .map(|(at, checks)| (format!("c{at}"), checks.to_vec()))
            .collect();
        judge(&commits, names_required)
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
        let failed = failed.into_iter().map(|check| check.name).collect();
        (commit, ended, failed)
    }

    const GOOD: Conclusion = Conclusion::Success;
    const BAD: Conclusion = Conclusion::Failure;

    #[test]
    fn required_checks_decide_and_optional_ones_never() {
        let required = |mut check: Check| {
            check.required = true;
            check
        };
        let optional = |mut check: Check| {
            check.optional = Optional::Ordinary;
            check
        };
        let (good, bad) = (done("build", GOOD, 5), done("lint", BAD, 7));
        let red = known(state(&[&[good.clone(), bad.clone()]], false));
        assert_eq!(red, ("c0".to_owned(), 7, vec!["lint".to_owned()]));
        let green = ("c0".to_owned(), 5, Vec::new());
        assert_eq!(
            known(state(&[&[required(good.clone()), bad.clone()]], true)),
            green
        );
        let may_fail = optional(bad.clone());
        // It ends what the same job did in a run that failed.
        let passed = known(state(
            &[&[good.clone(), may_fail], std::slice::from_ref(&bad)],
            false,
        ));
        assert_eq!(passed, ("c0".to_owned(), 5, Vec::new()));
        let red = known(state(&[&[good.clone(), required(bad.clone())]], true));
        assert_eq!(red.2, ["lint"]);
        // The required ones run on pull requests alone.
        assert_eq!(state(&[&[good, bad]], true), BranchState::Open(Vec::new()));
    }

    #[test]
    fn what_has_no_result_is_neither_green_nor_red() {
        assert_eq!(state(&[&[], &[]], false), BranchState::Nothing);
        for open in [
            CheckState::Pending,
            CheckState::Running,
            CheckState::WaitingApproval,
            CheckState::Done(Conclusion::Cancelled),
            CheckState::Done(Conclusion::Skipped),
        ] {
            let open = check("build", open, 9);
            assert_eq!(
                state(&[std::slice::from_ref(&open)], false),
                BranchState::Open(Vec::new())
            );
            // An older result stands meanwhile.
            let red = state(&[&[open], &[done("build", BAD, 3)]], false);
            assert_eq!(known(red), ("c1".to_owned(), 3, vec!["build".to_owned()]));
        }
        let mut infra = done("build", BAD, 9);
        infra.infra = Some("no-runner".to_owned());
        assert_eq!(state(&[&[infra]], false), BranchState::Open(Vec::new()));
    }

    #[test]
    fn a_check_that_runs_without_a_result_leaves_the_others_open() {
        let (lint, runs) = (done("lint", GOOD, 9), check("test", CheckState::Running, 9));
        let open = state(&[&[lint.clone(), runs.clone()]], false);
        let BranchState::Open(passed) = open else {
            panic!("{open:?}");
        };
        assert_eq!(passed[0].name, "check required/lint");
        // Its last result counts, whatever it is.
        let states = state(&[&[lint, runs], &[done("test", GOOD, 3)]], false);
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
        for unclear in [of("failed", &[bad]), of("running", &[]), of("", &[])] {
            assert_eq!(pipeline_of(&unclear), None);
        }
        let red = pipeline_of(&of("failed", &[])).expect("a check");
        let green = pipeline_of(&of("success", &[])).expect("a check");
        let commits: [&[Check]; 2] = [std::slice::from_ref(&red), &[]];
        assert_eq!(known(state(&commits, true)).2, ["run"]);
        assert_eq!(known(state(&[&[green], &[red]], true)).2, [""; 0]);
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
        let BranchState::Known(verdict) = state(&commits, true) else {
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
            let state = state(&[&[newest], std::slice::from_ref(&run)], false);
            assert_eq!(known(state).2.len(), failed);
        }
    }

    #[test]
    fn each_check_counts_by_its_newest_result() {
        let (lint, fixed) = (done("lint", GOOD, 9), done("build", GOOD, 8));
        let red = done("build", BAD, 4);
        // A filter by path kept the build from the newest commit.
        let states = state(
            &[std::slice::from_ref(&lint), &[red.clone(), lint.clone()]],
            false,
        );
        assert_eq!(
            known(states),
            ("c1".to_owned(), 4, vec!["build".to_owned()])
        );
        let states = state(&[&[lint.clone(), fixed.clone()], &[red]], false);
        assert_eq!(known(states), ("c0".to_owned(), 9, Vec::new()));
        // Every result is contained in the commit that is named.
        let states = state(&[&[lint], &[fixed]], false);
        assert_eq!(known(states).0, "c1");
    }
}
