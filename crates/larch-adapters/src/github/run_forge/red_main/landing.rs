//! GitHub for [`larch_core::red_main::land`] (#10291).

use super::GitHubRepair;
use crate::github::run_forge::repository;
use larch_core::{
    implement_epic::{
        approvals::{LINEAR_HISTORY, Ruleset},
        ci::{Check, CheckState, Optional},
        ci_absence::{Absence, Evidence, Unshown},
        forge::{
            ChangeRequest, ChangeState, Failure, FailureKind, Gate, MergeMethod, MergeResult,
            Mergeability, RunForge, RunFuture,
        },
        landing::{MergeCall, leave_queue, settle_merge},
        timeline::is_full_sha,
    },
    red_main::{
        enter::ChangeNow,
        land::{Checks, LandForge, Look, Merge, Obstacle, Stopped, refused},
    },
};
use serde_json::Value;
use std::collections::BTreeSet;

impl GitHubRepair<'_> {
    async fn read_look(&self, number: u64, waited: Option<u64>) -> Result<Look, Failure> {
        let name = self.issue_name(number);
        let default_branch = self.forge.settings(self.project).await?.default_branch;
        let change = self.forge.read_change(&name).await?;
        let waited = waited.filter(|_| change.state == ChangeState::Open);
        let is_queued = waited.is_some() && change.queue && self.forge.queued(&name).await?;
        let checks = if let Some(waited) = waited {
            let gate = self.forge.gating_ci(&name, &change.head).await?;
            // Without a check the evidence says whether some are to come.
            match bare(&gate) {
                None => checks_of(gate),
                Some(unshown) => {
                    let evidence = self.forge.evidence(&name).await?;
                    absent(&evidence, (&change.head, &change.base), unshown, waited)
                }
            }
        } else {
            Checks::Waiting
        };
        look_of(change, self.project, &default_branch, is_queued, checks)
    }

    /// The pull request, and GitHub's own answer, if it still goes to `base` and
    /// owes no review. Otherwise what becomes of the merge.
    async fn mergeable(
        &self,
        name: &str,
        base: &str,
    ) -> Result<Result<(ChangeRequest, Value), Merge>, Failure> {
        let (change, value) = self.forge.change(name).await?;
        // The next look says what has changed.
        if change.state != ChangeState::Open || change.base != base {
            return Ok(Err(Merge::Asked));
        }
        // GitHub would let an administrator merge all the same. A pull request
        // that it calls clean can owe a review by now.
        if self.forge.approval_owed(name).await? {
            return Ok(Err(Merge::Refused("a review is required".to_owned())));
        }
        Ok(Ok((change, value)))
    }

    async fn merge_at(
        &self,
        number: u64,
        head: &str,
        stopped: Stopped<'_>,
    ) -> Result<Merge, Failure> {
        let name = self.issue_name(number);
        let settings = self.forge.settings(self.project).await?;
        let base = &settings.default_branch;
        let (change, value) = match self.mergeable(&name, base).await? {
            Ok(own) => own,
            Err(merge) => return Ok(merge),
        };
        if change.queue {
            if let Some(merge) = refused(stopped)? {
                return Ok(merge);
            }
            // Its merge doesn't wait behind others, where GitHub allows that.
            let mut answer = self.forge.enqueue_read(&value, head, true).await;
            if !matches!(answer, Ok(MergeResult::Queued | MergeResult::Unknown(_))) {
                let (_, value) = match self.mergeable(&name, base).await? {
                    Ok(own) => own,
                    Err(merge) => return Ok(merge),
                };
                match refused(stopped)? {
                    None => answer = self.forge.enqueue_read(&value, head, false).await,
                    // The queue may have it, whose answer got lost.
                    Some(_) if answer.is_err() => {}
                    Some(merge) => return Ok(merge),
                }
            }
            return settled(self.forge, &name, head, MergeCall::Queue, answer).await;
        }
        let Ok(methods) = self.allowed_methods(settings.methods, base).await else {
            let why = format!("the rules of {base} can't be read");
            return Ok(Merge::Refused(why));
        };
        // Read again, right before the merge.
        let (change, _) = match self.mergeable(&name, base).await? {
            Ok(own) => own,
            Err(merge) => return Ok(merge),
        };
        if change.mergeable != Mergeability::Clean {
            return Ok(Merge::Refused(
                "GitHub doesn't allow the merge yet".to_owned(),
            ));
        }
        for method in methods {
            if let Some(merge) = refused(stopped)? {
                return Ok(merge);
            }
            let answer = self.forge.merge(&name, head, method, None).await;
            if answer != Ok(MergeResult::MethodNotAllowed) {
                return settled(self.forge, &name, head, MergeCall::Merge, answer).await;
            }
        }
        Ok(Merge::Refused("no merge method is allowed".to_owned()))
    }

    /// Those of `methods` that every rule of `base` allows, because GitHub would
    /// let somebody who may bypass a rule use the others too.
    async fn allowed_methods(
        &self,
        mut methods: Vec<MergeMethod>,
        base: &str,
    ) -> Result<Vec<MergeMethod>, Failure> {
        let repository = repository(self.project)?;
        let rulesets = self.forge.rulesets_of(&repository, base).await?;
        let protection = self.forge.protection_of(&repository, base, "").await;
        // Who may bypass a protection can't always read it.
        let is_unread = matches!(&protection, Err(error)
            if matches!(error.kind, FailureKind::Denied | FailureKind::NotFound));
        let protection = if is_unread { None } else { protection? };
        let is_linear = is_unread
            || rulesets
                .iter()
                .map(|ruleset| &ruleset.gates)
                .chain(protection.iter().map(|own| &own.gates))
                .flatten()
                .any(|gate| gate == LINEAR_HISTORY);
        methods.retain(|method| {
            let allows = |ruleset: &Ruleset| {
                let named = ruleset.merge_methods.as_ref();
                named.is_none_or(|named| named.contains(method))
            };
            rulesets.iter().all(allows) && !(is_linear && *method == MergeMethod::Merge)
        });
        Ok(methods)
    }
}

/// What `answer` to a merge comes to.
pub async fn settled(
    forge: &dyn RunForge,
    name: &str,
    head: &str,
    call: MergeCall,
    answer: Result<MergeResult, Failure>,
) -> Result<Merge, Failure> {
    match settle_merge(forge, name, head, call, answer).await {
        Ok(answer) => Ok(merge_of(answer)),
        // This login may not merge here; another one can.
        Err(error) if error.kind == FailureKind::Denied => Ok(Merge::Refused(error.detail)),
        Err(error) => Err(error),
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

/// The checks of a head that has none, after `waited` seconds.
fn absent(
    evidence: &Evidence,
    (head, base): (&str, &str),
    unshown: &Unshown,
    waited: u64,
) -> Checks {
    let is_now = evidence.is_of(head, base) && evidence.saw(unshown, &BTreeSet::new());
    match evidence.decide(waited, false) {
        Absence::NoCi(_) if is_now => Checks::Passed,
        _ => Checks::Waiting,
    }
}

/// What the gate of a head without a check couldn't show.
pub fn bare(gate: &Gate) -> Option<&Unshown> {
    match gate {
        Gate::Ours {
            checks, unshown, ..
        } => checks.is_empty().then_some(unshown),
        Gate::Absent(unshown) => Some(unshown),
        _ => None,
    }
}

/// The checks of a head. One that nobody has to wait for still counts once it
/// has failed.
pub fn checks_of(gate: Gate) -> Checks {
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

/// What the merge of `change` needs to know of it.
pub fn look_of(
    change: ChangeRequest,
    project: &str,
    default_branch: &str,
    is_queued: bool,
    checks: Checks,
) -> Result<Look, Failure> {
    let source = change.source_project.as_deref().unwrap_or_default();
    let is_ours = source.eq_ignore_ascii_case(project) && change.base == default_branch;
    let obstacle = if change.mergeable == Mergeability::Conflict {
        Some(Obstacle::Conflict(format!(
            "it conflicts with {default_branch}"
        )))
    } else if change.behind || change.mergeable == Mergeability::Behind {
        Some(Obstacle::Behind(format!(
            "it needs the newest {default_branch}"
        )))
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
    fn look(&self, number: u64, waited: Option<u64>) -> RunFuture<'_, Look> {
        Box::pin(self.read_look(number, waited))
    }

    fn merge<'a>(
        &'a self,
        number: u64,
        head: &'a str,
        stopped: Stopped<'a>,
    ) -> RunFuture<'a, Merge> {
        Box::pin(self.merge_at(number, head, stopped))
    }

    fn leave_queue(&self, number: u64) -> RunFuture<'_, ()> {
        Box::pin(async move { leave_queue(self.forge, &self.issue_name(number)).await })
    }

    fn owes_approval(&self, number: u64) -> RunFuture<'_, bool> {
        Box::pin(async move { self.forge.approval_owed(&self.issue_name(number)).await })
    }
}

#[cfg(test)]
mod tests {
    use super::{absent, bare, checks_of, merge_of};
    use crate::github::run_forge::{
        GitHubRunForge, red_main::GitHubRepair, tests::github_run_forge_tests::scripted,
    };
    use larch_core::{
        implement_epic::{
            ci::{CheckState, Conclusion, Optional, missing_check},
            ci_absence::{Evidence, Expected, Unshown},
            forge::{Gate, MergeResult, Review, ReviewKind},
        },
        red_main::{
            enter::ChangeNow,
            land::{Checks, LandForge as _, Look, Merge},
        },
    };
    use serde_json::{Value, json};
    use std::collections::BTreeSet;

    type Answer = (&'static str, &'static str, u16, Value);
    const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const COMMIT: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const PULL: &str = "/repos/o/r/pulls/5";
    const RULES: &str = "/repos/o/r/rules/branches/main";
    const PROTECTION: &str = "/repos/o/r/branches/main/protection";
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

    /// The rules of main: a ruleset with `rules`, and what the classic
    /// protection answers.
    fn rules(rules: &Value, protection: (u16, Value)) -> [Answer; 4] {
        let detail = json!({"name": "main", "current_user_can_bypass": "always"});
        [
            ("GET", RULES, 200, rules.clone()),
            ("GET", "/repos/o/r/rulesets/3", 200, detail),
            ("GET", PROTECTION, protection.0, protection.1),
            // Its rule about deployments.
            (
                "POST",
                "/graphql",
                200,
                json!({"data": {"repository": {"ref":
                {"branchProtectionRule": {"requiresDeployments": false}}}}}),
            ),
        ]
    }

    fn decision(decision: Option<&str>) -> Answer {
        let pull = json!({"reviewDecision": decision});
        let data = json!({"data": {"repository": {"pullRequest": pull}}});
        ("POST", "/graphql", 200, data)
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
            let look = GitHubRepair::new(&forge, "o/r", 0).look(5, Some(0)).await;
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
        for (base, state, late, expected) in [
            ("main", "blocked", Some("REVIEW_REQUIRED"), owed.clone()),
            // Asked for after GitHub called it clean.
            ("main", "clean", Some("CHANGES_REQUESTED"), owed),
            ("main", "blocked", None, not_yet),
            ("other", "clean", None, Merge::Asked),
        ] {
            let [pull, review, (_, _, _, compare)] = change_as(base, state, late, false);
            let compare = ("GET", COMPARE, 200, compare.clone());
            let other = ("GET", COMPARE_OTHER, 200, compare.3.clone());
            let mut answers = vec![repo(), pull, review, compare, other, decision(late)];
            let unprotected = (404, json!({"message": "Branch not protected"}));
            answers.extend(rules(&json!([]), unprotected).into_iter().take(3));
            answers.extend(change_as(base, state, late, false));
            answers.push(decision(late));
            let (service, log) = scripted(answers);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            let merge = GitHubRepair::new(&forge, "o/r", 0)
                .merge(5, HEAD, &|| Ok(None))
                .await;
            assert_eq!(merge, Ok(expected), "{base} {state}");
            let log = log.lock().expect("log").clone();
            assert!(!log.iter().any(|line| line.starts_with("PUT")), "{log:?}");
        }
    }

    #[tokio::test]
    async fn only_a_method_that_every_rule_allows_is_used() {
        let only = |method: &str| {
            json!({"type": "pull_request", "ruleset_id": 3,
                "parameters": {"allowed_merge_methods": [method]}})
        };
        let linear = json!({"type": "required_linear_history", "ruleset_id": 3});
        let protected = json!({"enforce_admins": {"enabled": false},
            "required_linear_history": {"enabled": true}});
        let reader = || (403, json!({"message": "Resource not accessible"}));
        let unprotected = || (404, json!({"message": "Branch not protected"}));
        for (own, protection, method) in [
            (json!([]), reader(), Some("squash")),
            (json!([only("rebase")]), reader(), Some("rebase")),
            (json!([only("merge")]), unprotected(), Some("merge")),
            (json!([only("merge")]), reader(), None),
            (json!([only("merge"), linear]), unprotected(), None),
            (json!([only("merge")]), (200, protected), None),
        ] {
            let (_, _, _, mut settings) = repo();
            settings["allow_rebase_merge"] = json!(true);
            let is_protected = protection.0 == 200;
            let mut answers = vec![("GET", "/repos/o/r", 200, settings)];
            answers.extend(change(false));
            answers.push(decision(None));
            let used = if is_protected { 4 } else { 3 };
            answers.extend(rules(&own, protection).into_iter().take(used));
            answers.extend(change(false));
            answers.push(decision(None));
            let merged = json!({"merged": true, "sha": COMMIT});
            answers.push(("PUT", "/repos/o/r/pulls/5/merge", 200, merged));
            let (service, log) = scripted(answers);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            let merge = GitHubRepair::new(&forge, "o/r", 0)
                .merge(5, HEAD, &|| Ok(None))
                .await;
            let log = log.lock().expect("log").clone();
            let sent: Vec<_> = log.iter().filter(|line| line.starts_with("PUT")).collect();
            if let Some(method) = method {
                let commit = COMMIT.to_owned();
                assert_eq!(merge, Ok(Merge::Merged { commit }));
                let named = format!(r#""merge_method":"{method}""#);
                assert!(sent.len() == 1 && sent[0].contains(&named), "{sent:?}");
            } else {
                let why = "no merge method is allowed".to_owned();
                assert_eq!((merge, sent.len()), (Ok(Merge::Refused(why)), 0), "{own}");
            }
        }
    }

    #[tokio::test]
    async fn a_pull_request_that_changed_isnt_put_into_a_queue_again() {
        let refused = json!({"data": {"enqueuePullRequest": null}, "errors": [{
            "type": "UNPROCESSABLE", "path": ["enqueuePullRequest"], "message": "no jump"}]});
        let owed = Merge::Refused("a review is required".to_owned());
        for (base, late, expected) in [
            ("other", None, Merge::Asked),
            ("main", Some("CHANGES_REQUESTED"), owed),
        ] {
            let mut answers = vec![repo()];
            answers.extend(change(true));
            answers.push(decision(None));
            answers.push(("POST", "/graphql", 200, refused.clone()));
            let [pull, state, compare] = change_as(base, "clean", None, true);
            let other = ("GET", COMPARE_OTHER, 200, compare.3.clone());
            answers.extend([pull, state, compare, other, decision(late)]);
            let (service, log) = scripted(answers);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            let merge = GitHubRepair::new(&forge, "o/r", 0)
                .merge(5, HEAD, &|| Ok(None))
                .await;
            assert_eq!(merge, Ok(expected));
            let log = log.lock().expect("log").clone();
            let asked = log.iter().filter(|line| line.contains("mutation")).count();
            assert_eq!(asked, 1, "{log:?}");
        }
    }

    /// The operator cancels while GitHub is asked: nothing more is sent.
    #[tokio::test]
    async fn no_request_goes_out_after_a_cancellation() {
        let refused = json!({"data": {"enqueuePullRequest": null}, "errors": [{
            "type": "UNPROCESSABLE", "path": ["enqueuePullRequest"], "message": "no jump"}]});
        let entry = json!({"mergeQueueEntry": {"state": "QUEUED"}});
        let queued = json!({"data": {"repository": {"pullRequest": entry}}});
        for (has_queue, sent, is_lost) in [
            (true, 0, false),
            (true, 1, false),
            (true, 1, true),
            (false, 0, false),
        ] {
            let mut answers = vec![repo()];
            answers.extend(change(has_queue));
            answers.push(decision(None));
            if is_lost {
                answers.push(("POST", "/graphql", 502, json!({})));
            } else if has_queue {
                answers.push(("POST", "/graphql", 200, refused.clone()));
            } else {
                let unprotected = (404, json!({"message": "Branch not protected"}));
                answers.extend(rules(&json!([]), unprotected).into_iter().take(3));
            }
            answers.extend(change(has_queue));
            answers.push(decision(None));
            if is_lost {
                answers.extend(change(true));
                answers.push(("POST", "/graphql", 200, queued.clone()));
            }
            let (service, log) = scripted(answers);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            let asked = std::sync::atomic::AtomicUsize::new(0);
            let stopped = || {
                let before = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok((before == sent).then(|| "cancelled".to_owned()))
            };
            let repair = GitHubRepair::new(&forge, "o/r", 0);
            let merge = repair.merge(5, HEAD, &stopped).await;
            // What may be in the queue isn't called refused.
            let expected = if is_lost {
                Merge::Asked
            } else {
                Merge::Refused("cancelled".to_owned())
            };
            assert_eq!(merge, Ok(expected));
            let log = log.lock().expect("log").clone();
            let writes = |line: &&String| line.contains("mutation") || line.starts_with("PUT");
            assert_eq!(log.iter().filter(writes).count(), sent, "{log:?}");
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
            answers.push(decision(None));
            answers.push(("POST", "/graphql", 200, first));
            answers.extend(change(true));
            if sent == 2 {
                answers.push(decision(None));
            }
            answers.push(("POST", "/graphql", 200, queued.clone()));
            let (service, log) = scripted(answers);
            let cancellation = crate::runtime::Cancellation::new();
            let forge = GitHubRunForge::new(&service, &cancellation);
            let merge = GitHubRepair::new(&forge, "o/r", 0)
                .merge(5, HEAD, &|| Ok(None))
                .await;
            assert_eq!(merge, Ok(Merge::Asked));
            let log = log.lock().expect("log").clone();
            let asked: Vec<_> = log
                .iter()
                .filter(|line| line.contains("mutation"))
                .map(|line| {
                    let is_bound = line.contains("expectedHeadOid:$head") && line.contains(HEAD);
                    (line.contains("jump:true"), is_bound)
                })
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
    fn a_head_without_a_check_passes_only_once_none_is_to_come() {
        let unread = Unshown {
            unread: Some("the rules of main".to_owned()),
            ..Unshown::default()
        };
        let none = Unshown::default();
        let late = Expected::Checks("a push workflow".to_owned());
        for (expected, unshown, head, waited, checks) in [
            (Expected::Nothing, &none, HEAD, 30, Checks::Waiting),
            (Expected::Nothing, &none, HEAD, 60, Checks::Passed),
            (Expected::Nothing, &none, COMMIT, 60, Checks::Waiting),
            (Expected::Nothing, &unread, HEAD, 60, Checks::Waiting),
            (late, &none, HEAD, 3_000, Checks::Waiting),
        ] {
            let evidence = Evidence {
                head: HEAD.to_owned(),
                target: "main".to_owned(),
                unshown: unshown.clone(),
                present: BTreeSet::new(),
                expected,
            };
            let gate = Gate::Absent(unshown.clone());
            let unshown = bare(&gate).expect("no check");
            assert_eq!(absent(&evidence, (head, "main"), unshown, waited), checks);
        }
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
