//! GitHub for [`larch_core::red_main::land`] (#10291).

use super::GitHubRepair;
use larch_core::{
    implement_epic::{
        ci::{Check, CheckState, Optional},
        forge::{
            ChangeRequest, ChangeState, Failure, FailureKind, Gate, MergeResult, Mergeability,
            RunFuture,
        },
        landing::{MergeCall, settle_merge},
        timeline::is_full_sha,
    },
    red_main::{
        enter::ChangeNow,
        land::{Checks, LandForge, Look, Merge},
    },
};

impl GitHubRepair<'_> {
    async fn read_look(&self, number: u64, needs_checks: bool) -> Result<Look, Failure> {
        let name = self.issue_name(number);
        let default_branch = self.forge.settings(self.project).await?.default_branch;
        let change = self.forge.read_change(&name).await?;
        let is_open = needs_checks && change.state == ChangeState::Open;
        let is_queued = is_open && change.queue && self.forge.queued(&name).await?;
        let checks = if is_open {
            checks_of(self.forge.gating_ci(&name, &change.head).await?)
        } else {
            Checks::Waiting
        };
        look_of(change, self.project, &default_branch, is_queued, checks)
    }

    async fn merge_at(&self, number: u64, head: &str) -> Result<Merge, Failure> {
        let name = self.issue_name(number);
        let settings = self.forge.settings(self.project).await?;
        let change = self.forge.read_change(&name).await?;
        // The next look says what has changed.
        if change.state != ChangeState::Open || change.base != settings.default_branch {
            return Ok(Merge::Asked);
        }
        // GitHub would let an administrator merge all the same.
        if let Mergeability::ReviewRequired(review) = change.mergeable {
            return Ok(Merge::Refused(review.why));
        }
        if change.queue {
            // Its merge doesn't wait behind others, where GitHub allows that.
            let mut answer = self.forge.enqueue_at(&name, head, true).await;
            if !matches!(answer, Ok(MergeResult::Queued | MergeResult::Unknown(_))) {
                answer = self.forge.enqueue_at(&name, head, false).await;
            }
            return self.settled(&name, head, MergeCall::Queue, answer).await;
        }
        if change.mergeable != Mergeability::Clean {
            return Ok(Merge::Refused(
                "GitHub doesn't allow the merge yet".to_owned(),
            ));
        }
        for method in settings.methods {
            let answer = self.forge.merge(&name, head, method, None).await;
            if answer != Ok(MergeResult::MethodNotAllowed) {
                return self.settled(&name, head, MergeCall::Merge, answer).await;
            }
        }
        Ok(Merge::Refused("no merge method is allowed".to_owned()))
    }

    async fn settled(
        &self,
        name: &str,
        head: &str,
        call: MergeCall,
        answer: Result<MergeResult, Failure>,
    ) -> Result<Merge, Failure> {
        match settle_merge(self.forge, name, head, call, answer).await {
            Ok(answer) => Ok(merge_of(answer)),
            // This login may not merge here; another one can.
            Err(error) if error.kind == FailureKind::Denied => Ok(Merge::Refused(error.detail)),
            Err(error) => Err(error),
        }
    }
}

fn merge_of(answer: MergeResult) -> Merge {
    match answer {
        MergeResult::Merged { commit, .. } => Merge::Merged { commit },
        // The next look sees another head too.
        MergeResult::Queued
        | MergeResult::Unknown(_)
        | MergeResult::MergedElsewhere(_)
        | MergeResult::HeadMoved => Merge::Asked,
        MergeResult::ReviewRequired(review) => Merge::Refused(review.why),
        MergeResult::Refused(why) | MergeResult::Conflict(why) | MergeResult::QueueRed(why) => {
            Merge::Refused(why)
        }
        MergeResult::MethodNotAllowed => {
            Merge::Refused("the merge method is not allowed".to_owned())
        }
        MergeResult::Moved { answer, .. } => merge_of(*answer),
    }
}

/// The checks of a head. One that nobody has to wait for still counts once it
/// has failed.
fn checks_of(gate: Gate) -> Checks {
    let Gate::Ours { checks, .. } = gate else {
        return Checks::Waiting;
    };
    let failed: Vec<_> = checks
        .iter()
        .filter(|check| check.failed())
        .map(Check::label)
        .collect();
    let is_open = |check: &Check| {
        !matches!(check.state, CheckState::Done(_)) && check.optional == Optional::No
    };
    if !failed.is_empty() {
        Checks::Failed(failed)
    } else if checks.iter().any(is_open) {
        Checks::Waiting
    } else {
        Checks::Passed
    }
}

fn look_of(
    change: ChangeRequest,
    project: &str,
    default_branch: &str,
    is_queued: bool,
    checks: Checks,
) -> Result<Look, Failure> {
    let source = change.source_project.as_deref().unwrap_or_default();
    let is_ours = source.eq_ignore_ascii_case(project) && change.base == default_branch;
    let obstacle = if change.mergeable == Mergeability::Conflict {
        Some(format!("it conflicts with {default_branch}"))
    } else if change.behind || change.mergeable == Mergeability::Behind {
        Some(format!("it needs the newest {default_branch}"))
    } else {
        None
    };
    // GitHub works out whether it can be merged, or a rule is still open.
    let is_blocked = change.mergeable == Mergeability::Pending && !change.queue;
    let checks = if checks == Checks::Passed && is_blocked {
        Checks::Waiting
    } else {
        checks
    };
    // It can say that it merged before it says how.
    let commit = change.merge_commit.filter(|commit| is_full_sha(commit));
    let now = match (change.state, commit) {
        (ChangeState::Open, _) => ChangeNow::Open { head: change.head },
        (ChangeState::Merged, Some(commit)) => ChangeNow::Merged {
            head: change.head,
            commit,
        },
        (ChangeState::Merged, None) => {
            let detail = format!("{} names no merge commit", change.reference);
            return Err(Failure::new(FailureKind::Other, detail));
        }
        (ChangeState::Closed, _) => ChangeNow::Closed,
    };
    Ok(Look {
        now,
        branch: change.branch,
        is_ours,
        is_draft: change.draft,
        is_queued,
        obstacle,
        checks,
    })
}

impl LandForge for GitHubRepair<'_> {
    fn look(&self, number: u64, needs_checks: bool) -> RunFuture<'_, Look> {
        Box::pin(self.read_look(number, needs_checks))
    }

    fn merge<'a>(&'a self, number: u64, head: &'a str) -> RunFuture<'a, Merge> {
        Box::pin(self.merge_at(number, head))
    }
}

#[cfg(test)]
mod tests {
    use super::{checks_of, merge_of};
    use crate::github::run_forge::{
        GitHubRunForge, red_main::GitHubRepair, tests::github_run_forge_tests::scripted,
    };
    use larch_core::{
        implement_epic::{
            ci::{CheckState, Conclusion, Optional, missing_check},
            ci_absence::Unshown,
            forge::{Gate, MergeResult, Review, ReviewKind},
        },
        red_main::{
            enter::ChangeNow,
            land::{Checks, LandForge as _, Look, Merge},
        },
    };
    use serde_json::{Value, json};

    type Answer = (&'static str, &'static str, u16, Value);
    const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const COMMIT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const PULL: &str = "/repos/o/r/pulls/5";
    const COMPARE: &str = "/repos/o/r/compare/main...aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const COMPARE_OTHER: &str =
        "/repos/o/r/compare/other...aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn repo() -> Answer {
        let repo = json!({"full_name": "o/r", "default_branch": "main",
            "allow_squash_merge": true, "allow_merge_commit": true});
        ("GET", "/repos/o/r", 200, repo)
    }

    /// What one read of the open pull request asks.
    fn change(has_queue: bool) -> [Answer; 3] {
        change_as("main", "clean", None, has_queue)
    }

    fn change_as(base: &str, state: &str, decision: Option<&str>, has_queue: bool) -> [Answer; 3] {
        let pull = json!({"state": "open", "node_id": "P", "mergeable_state": state,
            "head": {"sha": HEAD, "ref": "larch/red-main-1-1", "repo": {"full_name": "o/r"}},
            "base": {"sha": COMMIT, "ref": base, "repo": {"full_name": "o/r"}}});
        let state = json!({"data": {"repository": {"pullRequest": {"reviewDecision": decision,
            "isMergeQueueEnabled": has_queue, "reviewThreads": {"nodes": []}}}}});
        let compare = json!({"behind_by": 0, "merge_base_commit": {"sha": COMMIT}});
        [
            ("GET", PULL, 200, pull),
            ("POST", "/graphql", 200, state),
            ("GET", COMPARE, 200, compare),
        ]
    }

    #[tokio::test]
    async fn a_merged_pull_request_is_seen_once_its_commit_is_known() {
        for commit in [Some(COMMIT), None] {
            let [_, state, _] = change(false);
            let pull = json!({"state": "closed", "merged": true, "merge_commit_sha": commit,
                "head": {"sha": HEAD, "ref": "b", "repo": {"full_name": "f/r"}},
                "base": {"sha": COMMIT, "ref": "main", "repo": {"full_name": "o/r"}}});
            let (service, _) = scripted(vec![repo(), ("GET", PULL, 200, pull), state]);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            let look = GitHubRepair::new(&forge, "o/r", 0).look(5, true).await;
            let expected = commit.map(|commit| Look {
                now: ChangeNow::Merged {
                    head: HEAD.to_owned(),
                    commit: commit.to_owned(),
                },
                branch: "b".to_owned(),
                // It came from a fork.
                is_ours: false,
                is_draft: false,
                is_queued: false,
                obstacle: None,
                checks: Checks::Waiting,
            });
            assert_eq!(look.ok(), expected);
        }
    }

    #[tokio::test]
    async fn nothing_is_asked_that_only_a_bypass_or_another_branch_would_allow() {
        let owed = Merge::Refused("a review is required".to_owned());
        let not_yet = Merge::Refused("GitHub doesn't allow the merge yet".to_owned());
        for (base, state, decision, expected) in [
            ("main", "blocked", Some("REVIEW_REQUIRED"), owed),
            ("main", "blocked", None, not_yet),
            ("other", "clean", None, Merge::Asked),
        ] {
            let [pull, review, (_, _, _, compare)] = change_as(base, state, decision, false);
            let compare = ("GET", COMPARE, 200, compare.clone());
            let other = ("GET", COMPARE_OTHER, 200, compare.3.clone());
            let (service, log) = scripted(vec![repo(), pull, review, compare, other]);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            let merge = GitHubRepair::new(&forge, "o/r", 0).merge(5, HEAD).await;
            assert_eq!(merge, Ok(expected), "{base} {state}");
            let log = log.lock().expect("log").clone();
            assert!(!log.iter().any(|line| line.starts_with("PUT")), "{log:?}");
        }
    }

    #[tokio::test]
    async fn it_goes_to_the_front_of_the_queue_where_github_allows_that() {
        let refused = json!({"data": {"enqueuePullRequest": null}, "errors": [{
            "type": "UNPROCESSABLE", "path": ["enqueuePullRequest"], "message": "no jump"}]});
        let queued =
            json!({"data": {"enqueuePullRequest": {"mergeQueueEntry": {"state": "QUEUED"}}}});
        for (first, sent) in [(queued.clone(), 1), (refused, 2)] {
            let mut answers = vec![repo()];
            answers.extend(change(true));
            for answer in [first, queued.clone()] {
                answers.extend(change(true));
                answers.push(("POST", "/graphql", 200, answer));
            }
            let (service, log) = scripted(answers);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            let merge = GitHubRepair::new(&forge, "o/r", 0).merge(5, HEAD).await;
            assert_eq!(merge, Ok(Merge::Asked));
            let log = log.lock().expect("log").clone();
            let asked: Vec<_> = log
                .iter()
                .filter(|line| line.contains("mutation"))
                .map(|line| (line.contains("jump:true"), line.contains(HEAD)))
                .collect();
            assert_eq!(asked, [(true, true), (false, true)][..sent], "{log:?}");
        }
    }

    #[test]
    fn only_checks_that_are_all_done_and_good_let_a_change_through() {
        let check = |state, optional| {
            let mut check = missing_check("tests".to_owned());
            (check.state, check.optional) = (state, optional);
            check
        };
        let good = || check(CheckState::Done(Conclusion::Success), Optional::No);
        let bad = |optional| check(CheckState::Done(Conclusion::Failure), optional);
        let gate = |checks| Gate::Ours {
            checks,
            url: None,
            seconds: None,
            project: None,
            notes: Vec::new(),
            unshown: Unshown::default(),
        };
        let failed = Checks::Failed(vec!["required/tests".to_owned()]);
        for (one, expected) in [
            (good(), Checks::Passed),
            (
                check(CheckState::Running, Optional::Ordinary),
                Checks::Passed,
            ),
            (check(CheckState::Running, Optional::No), Checks::Waiting),
            (check(CheckState::Missing, Optional::No), Checks::Waiting),
            (bad(Optional::No), failed.clone()),
            (bad(Optional::Proven), failed),
        ] {
            assert_eq!(checks_of(gate(vec![good(), one])), expected);
        }
        assert_eq!(checks_of(Gate::NotYet), Checks::Waiting);
    }

    #[test]
    fn an_answer_that_leaves_the_merge_open_is_looked_up() {
        let owed = Review::new(ReviewKind::Approval, "a review is owed");
        for (answer, expected) in [
            (MergeResult::Unknown("timeout".to_owned()), Merge::Asked),
            (MergeResult::HeadMoved, Merge::Asked),
            (
                MergeResult::ReviewRequired(owed),
                Merge::Refused("a review is owed".to_owned()),
            ),
        ] {
            assert_eq!(merge_of(answer), expected);
        }
    }
}
