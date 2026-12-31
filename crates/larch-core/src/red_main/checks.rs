//! The default branch by the checks of its newest commits, whoever reports
//! them: for a repository without larch's own workflows (#10537).

use super::{SCAN, Workflow};
use crate::implement_epic::{
    ci::{Check, CheckState, Conclusion, NO_RUNNER, Optional},
    forge::{Commit, Failure, RunForge},
};
use std::collections::BTreeMap;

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

/// What the checks say of the default branch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum BranchState {
    /// No commit has a check.
    #[default]
    Nothing,
    /// There are checks, and none of those that decide has a result.
    Open,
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
}

/// Whether the check passed. `None` for one that says nothing of its commit: it
/// runs, waits for a person, was skipped or cancelled, or the forge itself failed.
fn passed(check: &Check) -> Option<bool> {
    if check.infra.is_some() || check.cause.as_deref() == Some(NO_RUNNER) {
        return None;
    }
    match check.state {
        CheckState::Done(Conclusion::Success | Conclusion::Neutral) => Some(true),
        CheckState::Done(Conclusion::Failure | Conclusion::TimedOut) => Some(false),
        _ => None,
    }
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
            check.optional == Optional::No
        }
    };
    // By name, where the newest result is.
    let mut newest: BTreeMap<String, usize> = BTreeMap::new();
    for (at, (_, checks)) in commits.iter().enumerate() {
        for check in checks.iter().filter(decides) {
            if passed(check).is_some() {
                newest.entry(check.label()).or_insert(at);
            }
        }
    }
    let results = |at: usize| {
        let of_commit = commits[at].1.iter().filter(decides);
        let newest = &newest;
        of_commit
            .filter(move |check| passed(check).is_some() && newest.get(&check.label()) == Some(&at))
    };
    let ended = |checks: &[&Check]| {
        let ends = checks
            .iter()
            .filter_map(|check| check.completed.or(check.started));
        ends.filter_map(|end| u64::try_from(end).ok())
            .max()
            .unwrap_or(0)
    };
    for (at, (commit, _)) in commits.iter().enumerate() {
        let failed: Vec<_> = results(at)
            .filter(|check| passed(check) == Some(false))
            .collect();
        if !failed.is_empty() {
            return BranchState::Known(Verdict {
                commit: commit.clone(),
                ended: ended(&failed),
                failed: failed.into_iter().cloned().collect(),
            });
        }
    }
    let Some(oldest) = newest.values().max() else {
        return BranchState::Open;
    };
    let all: Vec<_> = (0..commits.len()).flat_map(results).collect();
    BranchState::Known(Verdict {
        commit: commits[*oldest].0.clone(),
        ended: ended(&all),
        failed: Vec::new(),
    })
}

/// Read `branch`, the default one of `project`, by the checks of its newest
/// commits, without those of the workflow `beside`, which is judged by its runs.
///
/// # Errors
/// When the forge can't be asked.
pub async fn read(
    forge: &dyn RunForge,
    project: &str,
    branch: &str,
    beside: Option<&str>,
) -> Result<BranchState, Failure> {
    let mut commits: Vec<(String, Vec<Check>)> = Vec::new();
    let mut next = Some(branch.to_owned());
    while let Some(at) = next.filter(|_| commits.len() < MOST_COMMITS) {
        let Commit { id, parents } = forge.commit(project, &at).await?;
        let read = forge.default_ci(project, &id, branch, None).await?;
        let mut checks = read.unwrap_or_default().checks;
        checks.retain(|check| {
            beside != Some(check.workflow.as_str())
                // Its red is of another kind.
                && (check.required || check.workflow != SCAN.name)
        });
        commits.push((id, checks));
        let mut all = commits.iter().flat_map(|(_, checks)| checks);
        let is_over = all.clone().any(|check| passed(check).is_some()) || all.next().is_none();
        if commits.len() >= COMMITS && is_over {
            break;
        }
        next = parents.into_iter().next();
    }
    let mut all = commits.iter().flat_map(|(_, checks)| checks);
    let has_checks = all.clone().next().is_some();
    // Those that it requires can run on pull requests alone.
    let names_required =
        all.any(|check| check.required) || (has_checks && forge.requires_checks(project).await?);
    Ok(judge(&commits, names_required))
}

#[cfg(test)]
mod tests {
    use super::{BranchState, Verdict, judge};
    use crate::implement_epic::ci::{Check, CheckState, Conclusion, Optional, missing_check};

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
        assert_eq!(
            known(state(&[&[good.clone(), optional(bad.clone())]], false)),
            green
        );
        let red = known(state(&[&[good.clone(), required(bad.clone())]], true));
        assert_eq!(red.2, ["lint"]);
        // The required ones run on pull requests alone.
        assert_eq!(state(&[&[good, bad]], true), BranchState::Open);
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
                BranchState::Open
            );
            // An older result stands meanwhile.
            let red = state(&[&[open], &[done("build", BAD, 3)]], false);
            assert_eq!(known(red), ("c1".to_owned(), 3, vec!["build".to_owned()]));
        }
        let mut infra = done("build", BAD, 9);
        infra.infra = Some("no-runner".to_owned());
        assert_eq!(state(&[&[infra]], false), BranchState::Open);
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
