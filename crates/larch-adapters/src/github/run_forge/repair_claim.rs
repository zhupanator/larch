//! The record of who repairs a red default branch (#10291).
//!
//! The record is the message of a commit under [`CLAIM_REF`], which no branch
//! list, CI or rule for branches sees. GitHub changes a ref only when it still
//! points where the writer read it, so of two writers one wins.

use super::{GitHubRunForge, Method, compare_path, failure, success, text};
use larch_core::implement_epic::forge::{Failure, FailureKind};
use serde_json::{Value, json};

/// Where the record is. Gone while main is green and nobody repairs.
pub const CLAIM_REF: &str = "refs/larch-repair/v1";

/// The record as read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredClaim {
    /// The commit that a change must still find.
    pub commit: String,
    pub text: String,
}

/// What became of a change of the record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClaimWrite {
    Written,
    /// Somebody else changed it first. Read it again.
    Lost,
    /// It was removed, but GitHub didn't say by whose change. What the caller
    /// does after a removal must bear being done twice.
    Gone,
    /// This login may not write to the repository.
    Refused(String),
}

impl GitHubRunForge<'_> {
    /// Read the record, `None` when there is none.
    ///
    /// # Errors
    /// A failed read.
    pub async fn read_claim(&self, project: &str) -> Result<Option<StoredClaim>, Failure> {
        let Some(commit) = self.claim_commit(project).await? else {
            return Ok(None);
        };
        let route = format!("/repos/{project}/git/commits/{commit}");
        let text = text(&self.get(&route).await?, "message");
        Ok(Some(StoredClaim { commit, text }))
    }

    /// Replace the record that `before` names by `after`, or remove it.
    ///
    /// `known` is any commit of the repository; the record's commit takes its
    /// tree. GitHub refuses a change with a general error, so without its yes
    /// the ref itself says who won.
    ///
    /// # Errors
    /// When GitHub can't be asked, or the ref is as before and nobody won.
    pub async fn write_claim(
        &self,
        project: &str,
        before: Option<&str>,
        after: Option<&str>,
        known: &str,
    ) -> Result<ClaimWrite, Failure> {
        let next = match after {
            None => None,
            Some(text) => match self.claim_record(project, before, text, known).await {
                Ok(commit) => Some(commit),
                Err(error) if matches!(error.kind, FailureKind::Denied | FailureKind::NotFound) => {
                    return Ok(ClaimWrite::Refused(error.detail));
                }
                Err(error) => return Err(error),
            },
        };
        let (_, repository) = self.repo(project).await?;
        let nothing = "0".repeat(known.len());
        let update = json!({
            "name": CLAIM_REF,
            "beforeOid": before.unwrap_or(&nothing),
            "afterOid": next.as_deref().unwrap_or(&nothing),
        });
        let input = json!({"repositoryId": text(&repository, "node_id"), "refUpdates": [update]});
        let mutation = "mutation($i:UpdateRefsInput!){updateRefs(input:$i){clientMutationId}}";
        let sent = self.graphql(mutation, json!({"i": input})).await;
        let said = |data: &Value| data.get("updateRefs").is_some_and(Value::is_object);
        if sent.as_ref().is_ok_and(said) {
            return Ok(ClaimWrite::Written);
        }
        let now = self.claim_commit(project).await?;
        if now.as_deref() == before {
            return match sent {
                Err(error) if error.kind == FailureKind::Denied => {
                    Ok(ClaimWrite::Refused(error.detail))
                }
                Err(error) => Err(error),
                Ok(_) => Err(failure(
                    FailureKind::Other,
                    format!("{CLAIM_REF} of {project} did not change"),
                )),
            };
        }
        if next.is_some() && now == next {
            return Ok(ClaimWrite::Written);
        }
        // The answer was a refusal or was lost. Each record's commit has the
        // one before as its parent, so one replaced since is in the history.
        match (next, now, before) {
            (Some(next), Some(now), _) => {
                match self.contains_commit(project, &now, &next).await {
                    Ok(true) => Ok(ClaimWrite::Written),
                    // Two first records have no common beginning.
                    Ok(false) => Ok(ClaimWrite::Lost),
                    Err(error) if error.kind == FailureKind::NotFound => Ok(ClaimWrite::Lost),
                    Err(error) => Err(error),
                }
            }
            (Some(_), None, _) | (None, _, None) => Ok(ClaimWrite::Lost),
            // The repository was readable a moment ago, so the ref is gone.
            (None, None, Some(_)) => Ok(ClaimWrite::Gone),
            // Only a sure answer lets the caller go on as after a removal.
            (None, Some(now), Some(before)) => {
                let changed = self.contains_commit(project, &now, before).await?;
                Ok(if changed {
                    ClaimWrite::Lost
                } else {
                    ClaimWrite::Gone
                })
            }
        }
    }

    /// Whether `commit` has `contained` in its history.
    ///
    /// # Errors
    /// A failed read.
    pub async fn contains_commit(
        &self,
        project: &str,
        commit: &str,
        contained: &str,
    ) -> Result<bool, Failure> {
        let route = format!("/repos/{project}/{}", compare_path(contained, commit));
        match text(&self.get(&route).await?, "status").as_str() {
            "ahead" | "identical" => Ok(true),
            "behind" | "diverged" => Ok(false),
            _ => Err(failure(
                FailureKind::Other,
                format!("{route} doesn't say how the commits relate"),
            )),
        }
    }

    async fn claim_commit(&self, project: &str) -> Result<Option<String>, Failure> {
        let name = CLAIM_REF.trim_start_matches("refs/");
        let route = format!("/repos/{project}/git/ref/{name}");
        let (status, value) = self.exchange(Method::Get, &route, None).await?;
        if status == 404 {
            return Ok(None);
        }
        let value = success(status, value, &route)?;
        value
            .pointer("/object/sha")
            .and_then(Value::as_str)
            .map(|sha| Some(sha.to_owned()))
            .ok_or_else(|| failure(FailureKind::Other, format!("{route} names no commit")))
    }

    async fn claim_record(
        &self,
        project: &str,
        before: Option<&str>,
        text_of_record: &str,
        known: &str,
    ) -> Result<String, Failure> {
        let commits = format!("/repos/{project}/git/commits");
        let tree = self.get(&format!("{commits}/{known}")).await?;
        let body = json!({
            "message": text_of_record,
            "tree": tree.pointer("/tree/sha"),
            "parents": before.into_iter().collect::<Vec<_>>(),
        });
        let created = self.json(Method::Post, &commits, Some(&body)).await?;
        Ok(text(&created, "sha"))
    }
}

#[cfg(test)]
mod tests {
    use super::{ClaimWrite, StoredClaim};
    use crate::github::run_forge::{GitHubRunForge, tests::github_run_forge_tests::scripted};
    use larch_core::implement_epic::forge::FailureKind;
    use serde_json::{Value, json};

    const REF: &str = "/repos/o/r/git/ref/larch-repair/v1";
    const COMMITS: &str = "/repos/o/r/git/commits";
    const KNOWN: &str = "cccccccccccccccccccccccccccccccccccccccc";
    type Answer = (&'static str, &'static str, u16, Value);

    fn points_to(sha: &str) -> Answer {
        ("GET", REF, 200, json!({"object": {"sha": sha}}))
    }

    /// The answers of one change of the record, up to its last read.
    fn change(sent: Value) -> Vec<Answer> {
        change_with(200, sent)
    }

    fn change_with(status: u16, sent: Value) -> Vec<Answer> {
        vec![
            (
                "GET",
                "/repos/o/r/git/commits/cccccccccccccccccccccccccccccccccccccccc",
                200,
                json!({"tree": {"sha": "tree"}}),
            ),
            ("POST", COMMITS, 201, json!({"sha": "mine"})),
            (
                "GET",
                "/repos/o/r",
                200,
                json!({"node_id": "R1", "full_name": "o/r", "default_branch": "main"}),
            ),
            ("POST", "/graphql", status, sent),
        ]
    }

    async fn write(
        answers: Vec<Answer>,
        before: Option<&str>,
        after: Option<&str>,
    ) -> (Result<ClaimWrite, FailureKind>, Vec<String>) {
        let (service, log) = scripted(answers);
        let cancellation = crate::runtime::Cancellation::new();
        let written = GitHubRunForge::new(&service, &cancellation)
            .write_claim("o/r", before, after, KNOWN)
            .await
            .map_err(|error| error.kind);
        let log = log.lock().expect("log").clone();
        (written, log)
    }

    #[tokio::test]
    async fn the_ref_says_who_won_whatever_the_answer_was() {
        let ok = json!({"data": {"updateRefs": {"clientMutationId": null}}});
        let refused = json!({"errors": [{"message": "Something went wrong"}]});
        for (status, sent, now, result) in [
            (200, &ok, "mine", Ok(ClaimWrite::Written)),
            // The answer was lost, the change was not.
            (0, &ok, "mine", Ok(ClaimWrite::Written)),
            (200, &refused, "theirs", Ok(ClaimWrite::Lost)),
            (200, &refused, "old", Err(FailureKind::Rejected)),
        ] {
            let mut answers = change_with(status, sent.clone());
            answers.push(points_to(now));
            let (written, log) = write(answers, Some("old"), Some("{}")).await;
            assert_eq!(written, result, "{now}: {log:#?}");
            let sent = log.iter().find(|line| line.starts_with("POST /graphql"));
            let sent = sent.expect("an update");
            assert!(
                sent.contains(r#""beforeOid":"old""#) && sent.contains(r#""afterOid":"mine""#),
                "{sent}"
            );
        }
    }

    #[tokio::test]
    async fn a_change_that_was_replaced_at_once_was_still_made() {
        let ok = json!({"data": {"updateRefs": {"clientMutationId": null}}});
        let mut lost_answer = change_with(0, ok);
        lost_answer.push(points_to("theirs"));
        lost_answer.push((
            "GET",
            "/repos/o/r/compare/mine...theirs",
            200,
            json!({"status": "ahead"}),
        ));
        let (written, log) = write(lost_answer, Some("old"), Some("{}")).await;
        assert_eq!(written, Ok(ClaimWrite::Written), "{log:#?}");
    }

    #[tokio::test]
    async fn a_removal_is_not_taken_for_done_while_the_history_is_unreadable() {
        let refused = json!({"errors": [{"message": "Something went wrong"}]});
        let compare = "/repos/o/r/compare/old...theirs";
        for (status, answer, result) in [
            (200, json!({"status": "ahead"}), Some(ClaimWrite::Lost)),
            (200, json!({"status": "diverged"}), Some(ClaimWrite::Gone)),
            (200, json!({}), None),
            (404, json!({"message": "Not Found"}), None),
            (403, json!({"message": "Forbidden"}), None),
        ] {
            let mut answers = change(refused.clone()).split_off(2);
            answers.push(points_to("theirs"));
            answers.push(("GET", compare, status, answer));
            let (written, log) = write(answers, Some("old"), None).await;
            assert_eq!(written.ok(), result, "{status}: {log:#?}");
        }
    }

    #[tokio::test]
    async fn the_first_record_expects_none_and_the_last_removes_the_ref() {
        let nothing = "0".repeat(40);
        let ok = json!({"data": {"updateRefs": {"clientMutationId": null}}});
        let mut answers = change(ok.clone());
        answers.push(points_to("mine"));
        let (written, log) = write(answers, None, Some("{}")).await;
        assert_eq!(written, Ok(ClaimWrite::Written));
        assert!(
            log.iter()
                .any(|line| line.contains(&format!(r#""beforeOid":"{nothing}""#))),
            "{log:#?}"
        );

        for (status, sent, result) in [
            (200, &ok, ClaimWrite::Written),
            (0, &ok, ClaimWrite::Gone),
            (200, &json!({}), ClaimWrite::Gone),
        ] {
            let mut removal = change_with(status, sent.clone()).split_off(2);
            removal.push(("GET", REF, 404, json!({"message": "Not Found"})));
            let (written, log) = write(removal, Some("old"), None).await;
            assert_eq!(written, Ok(result.clone()));
            let read = log.last().is_some_and(|last| last.contains(REF));
            assert_eq!(read, result != ClaimWrite::Written, "{log:#?}");
            assert!(
                log.iter()
                    .any(|line| line.contains(&format!(r#""afterOid":"{nothing}""#))),
                "{log:#?}"
            );
        }
    }

    #[tokio::test]
    async fn a_login_without_write_access_is_refused_before_the_ref() {
        let mut answers = change(Value::Null);
        answers[1] = (
            "POST",
            COMMITS,
            403,
            json!({"message": "Resource not accessible"}),
        );
        let (written, log) = write(answers, None, Some("{}")).await;
        assert!(matches!(written, Ok(ClaimWrite::Refused(_))), "{written:?}");
        assert!(!log.iter().any(|line| line.contains("graphql")), "{log:#?}");
    }

    #[tokio::test]
    async fn reads_the_record_and_whether_a_commit_is_contained() {
        let (service, _log) = scripted(vec![
            points_to("one"),
            (
                "GET",
                "/repos/o/r/git/commits/one",
                200,
                json!({"message": "{\"a\":1}"}),
            ),
            (
                "GET",
                "/repos/o/r/compare/fix...head",
                200,
                json!({"status": "ahead"}),
            ),
            (
                "GET",
                "/repos/o/r/compare/fix...old",
                200,
                json!({"status": "diverged"}),
            ),
        ]);
        let cancellation = crate::runtime::Cancellation::new();
        let forge = GitHubRunForge::new(&service, &cancellation);
        let stored = StoredClaim {
            commit: "one".to_owned(),
            text: r#"{"a":1}"#.to_owned(),
        };
        assert_eq!(forge.read_claim("o/r").await, Ok(Some(stored)));
        assert_eq!(forge.read_claim("o/r").await, Ok(None), "no ref any more");
        assert_eq!(forge.contains_commit("o/r", "head", "fix").await, Ok(true));
        assert_eq!(forge.contains_commit("o/r", "old", "fix").await, Ok(false));
    }
}
