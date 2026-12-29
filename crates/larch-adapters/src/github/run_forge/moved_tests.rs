//! A repository with another name now, as GitHub answers for its old one:
//! 301 for a read, and 307 for a write, both with an address by the
//! repository's number (#10130).
#[cfg(test)]
mod github_moved_tests {
    use super::super::{FailureKind, GitHubRunForge, Moved};
    use crate::github::OctocrabGitHubService;
    use larch_core::implement_epic::{forge::Failure, settings::MergeMethod};
    use larch_test_support::{HttpResponse, HttpResponseBuilder, IssueServiceStub, StubRequest};
    use serde_json::{Value, json};
    use std::sync::{Arc, OnceLock};

    const HEAD: &str = "1111111111111111111111111111111111111111";

    fn answer(status: u16, body: &Value, location: Option<&str>) -> HttpResponse {
        let mut response = HttpResponseBuilder::new(status)
            .header("content-type", "application/json")
            .expect("header");
        if let Some(location) = location {
            response = response.header("location", location).expect("location");
        }
        response.body(body.to_string()).build().expect("response")
    }

    /// GitHub after `old/repo` became `new/repo`, number 7: `address` is where
    /// its redirects point, from the stub's own origin.
    fn moved_github(
        request: &StubRequest,
        origin: &str,
        address: impl Fn(&str, &str) -> Option<String>,
    ) -> HttpResponse {
        if request.path == "/repositories/7" {
            return answer(200, &json!({"id": 7, "full_name": "new/repo"}), None);
        }
        let Some(rest) = request.path.strip_prefix("/repos/old/repo") else {
            return answer(404, &json!({"message": "Not Found"}), None);
        };
        let to = address(origin, rest);
        let status = if request.method == "GET" { 301 } else { 307 };
        answer(
            status,
            &json!({"message": "Moved Permanently", "url": to}),
            to.as_deref(),
        )
    }

    /// What `ask` gets from `github`, and each request made, as `METHOD path`.
    fn asked<T: std::fmt::Debug>(
        mut github: impl FnMut(&StubRequest, &str) -> HttpResponse + Send + 'static,
        ask: impl AsyncFnOnce(&GitHubRunForge<'_>) -> Result<T, Failure>,
    ) -> (Failure, Vec<String>) {
        let origin = Arc::new(OnceLock::<String>::new());
        let known = Arc::clone(&origin);
        let server = IssueServiceStub::start_with_handler(move |request| {
            github(request, known.get().map_or("", String::as_str))
        })
        .expect("server");
        origin
            .set(server.base_url().trim_end_matches('/').to_owned())
            .expect("origin");
        let failure = crate::runtime::LarchRuntime::new()
            .expect("runtime")
            .block_on(async {
                let service = OctocrabGitHubService::with_test_base(server.base_url());
                let cancellation = crate::runtime::Cancellation::new();
                ask(&GitHubRunForge::new(&service, &cancellation)).await
            })
            .expect_err("a refusal");
        let requests = server
            .requests()
            .expect("requests")
            .iter()
            .map(|request| format!("{} {}", request.method, request.path))
            .collect();
        (failure, requests)
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "one of the addresses a test gives, and another gives none"
    )]
    fn by_number(origin: &str, rest: &str) -> Option<String> {
        Some(format!("{origin}/repositories/7{rest}"))
    }

    fn place() -> Moved {
        Moved {
            from: "old/repo".to_owned(),
            id: Some(7),
            to: Some("new/repo".to_owned()),
        }
    }

    #[test]
    fn a_read_of_a_moved_repository_says_where_it_went() {
        let (failure, requests) = asked(
            |request, origin| moved_github(request, origin, by_number),
            async |forge| forge.read_issue("old/repo#5").await,
        );
        assert_eq!(failure.kind, FailureKind::Moved);
        assert_eq!(failure.moved.as_deref(), Some(&place()));
        let said = failure.to_string();
        assert!(
            said.contains("old/repo has moved to new/repo") && said.contains("loop-relocate"),
            "{said}"
        );
        assert_eq!(
            requests,
            [
                "GET /repos/old/repo/issues/5",
                "GET /repos/old/repo",
                "GET /repositories/7"
            ]
        );
    }

    #[test]
    fn a_write_to_a_moved_repository_is_sent_once_and_not_taken() {
        let (merge, requests) = asked(
            |request, origin| moved_github(request, origin, by_number),
            async |forge| {
                forge
                    .merge_change("old/repo#5", HEAD, MergeMethod::Squash, None)
                    .await
            },
        );
        assert_eq!(merge.moved.as_deref(), Some(&place()));
        assert_eq!(
            requests,
            [
                "PUT /repos/old/repo/pulls/5/merge",
                "GET /repos/old/repo",
                "GET /repositories/7"
            ]
        );

        let (comment, requests) = asked(
            |request, origin| moved_github(request, origin, by_number),
            async |forge| forge.post_comment("old/repo#5", "text").await,
        );
        assert_eq!(comment.moved.as_deref(), Some(&place()));
        let writes: Vec<&String> = requests
            .iter()
            .filter(|request| !request.starts_with("GET"))
            .collect();
        assert_eq!(writes, ["POST /repos/old/repo/issues/5/comments"]);

        let (created, requests) = asked(
            |request, origin| moved_github(request, origin, by_number),
            async |forge| forge.create_issue("old/repo", "Title", "text", &[]).await,
        );
        assert_eq!(created.moved.as_deref(), Some(&place()));
        assert_eq!(requests[0], "POST /repos/old/repo/issues");
    }

    /// The issue is there when it is read, and moved when it is written.
    #[test]
    fn a_body_write_that_meets_the_move_is_not_unknown() {
        let (failure, requests) = asked(
            |request, origin| {
                if request.method == "GET" && request.path == "/repos/old/repo/issues/5" {
                    return answer(200, &issue(), None);
                }
                moved_github(request, origin, by_number)
            },
            async |forge| forge.write_epic_body("old/repo#5", "before", "after").await,
        );
        assert_eq!(failure.moved.as_deref(), Some(&place()), "{failure}");
        let writes = requests
            .iter()
            .filter(|request| !request.starts_with("GET"))
            .count();
        assert_eq!(writes, 1, "{requests:?}");
    }

    /// A body write that was taken before the move keeps its unknown outcome.
    #[test]
    fn a_move_met_only_by_the_read_back_leaves_the_write_unknown() {
        let mut written = false;
        let (failure, requests) = asked(
            move |request, origin| {
                if request.path == "/repos/old/repo/issues/5" && !written {
                    if request.method != "GET" {
                        written = true;
                    }
                    return answer(200, &issue(), None);
                }
                moved_github(request, origin, by_number)
            },
            async |forge| forge.write_epic_body("old/repo#5", "before", "after").await,
        );
        assert_eq!(failure.kind, FailureKind::Other, "{failure}");
        assert!(
            requests.iter().any(|request| !request.starts_with("GET")),
            "{requests:?}"
        );
    }

    #[test]
    fn an_address_elsewhere_or_none_is_a_move_to_an_unknown_place() {
        let addresses: [fn(&str, &str) -> Option<String>; 4] = [
            |_, rest| Some(format!("https://elsewhere.example/repositories/7{rest}")),
            |origin, rest| Some(format!("{origin}/repos/new/repo{rest}")),
            |origin, rest| Some(format!("{origin}/repositories/x{rest}")),
            |_, _| None,
        ];
        for address in addresses {
            let (failure, requests) = asked(
                move |request, origin| moved_github(request, origin, address),
                async |forge| forge.read_issue("old/repo#5").await,
            );
            assert_eq!(
                failure.moved.as_deref(),
                Some(&Moved {
                    from: "old/repo".to_owned(),
                    id: None,
                    to: None
                })
            );
            assert!(failure.to_string().contains("unknown"), "{failure}");
            assert_eq!(
                requests,
                ["GET /repos/old/repo/issues/5", "GET /repos/old/repo"]
            );
        }
    }

    /// An issue transferred to repository 9 redirects as a moved repository's
    /// does, but its old repository answers under its name, or went to another
    /// place (#10130).
    #[test]
    fn a_transferred_issue_is_elsewhere_and_no_move() {
        let transferred = |own_moved: bool| {
            move |request: &StubRequest, origin: &str| {
                if request.path == "/repos/old/repo" && !own_moved {
                    return answer(200, &json!({"id": 7, "full_name": "old/repo"}), None);
                }
                moved_github(request, origin, |origin, rest| {
                    let id = if rest.is_empty() { 7 } else { 9 };
                    Some(format!("{origin}/repositories/{id}{rest}"))
                })
            }
        };
        for own_moved in [false, true] {
            let (failure, requests) = asked(transferred(own_moved), async |forge| {
                forge.read_issue("old/repo#5").await
            });
            assert_eq!(failure.kind, FailureKind::Elsewhere, "{failure}");
            assert_eq!(failure.moved, None);
            let said = failure.to_string();
            assert!(said.contains("(repository 9)"), "{said}");
            assert!(!said.contains("loop-relocate"), "{said}");
            assert_eq!(
                requests,
                ["GET /repos/old/repo/issues/5", "GET /repos/old/repo"]
            );
        }
        // No write is taken there, and none has an unknown outcome.
        let (failure, requests) = asked(transferred(false), async |forge| {
            forge.post_comment("old/repo#5", "text").await
        });
        assert_eq!(failure.kind, FailureKind::Elsewhere, "{failure}");
        assert_eq!(failure.moved, None);
        let writes = requests.iter().filter(|one| !one.starts_with("GET"));
        assert_eq!(writes.count(), 1, "{requests:?}");
        let (failure, _) = asked(transferred(false), async |forge| {
            forge.remove_child("old/repo#5", "old/repo#6").await
        });
        assert_eq!(failure.kind, FailureKind::Elsewhere, "{failure}");
    }

    /// While the repository itself can't be read, a redirect is no proof.
    #[test]
    fn a_redirect_beside_an_outage_is_no_move() {
        let (failure, _) = asked(
            |request, origin| {
                if request.path == "/repos/old/repo" {
                    return answer(502, &json!({"message": "later"}), None);
                }
                moved_github(request, origin, by_number)
            },
            async |forge| forge.read_issue("old/repo#5").await,
        );
        assert_eq!(failure.kind, FailureKind::Other, "{failure}");
        assert_eq!(failure.moved, None);
    }

    #[test]
    fn an_outage_and_a_temporary_redirect_are_no_move() {
        for status in [302, 307, 502] {
            let (failure, _) = asked(
                move |_, _| answer(status, &json!({"message": "later"}), None),
                async |forge| forge.read_issue("old/repo#5").await,
            );
            assert_eq!(failure.kind, FailureKind::Other, "{status}");
        }
        // The repository answers under its own name: a write's 307 is no move.
        let (failure, _) = asked(
            |request, _| match request.method.as_str() {
                "GET" => answer(200, &json!({"id": 7, "full_name": "old/repo"}), None),
                _ => answer(307, &json!({"message": "later"}), None),
            },
            async |forge| forge.remove_child("old/repo#5", "old/repo#6").await,
        );
        assert_ne!(failure.kind, FailureKind::Moved);
    }

    fn issue() -> Value {
        let mut issue: Value =
            serde_json::from_str(include_str!("../../../fixtures/github_issue.json"))
                .expect("issue fixture");
        issue["number"] = json!(5);
        issue["body"] = json!("before");
        issue["state"] = json!("open");
        issue["url"] = json!("https://api.github.com/repos/old/repo/issues/5");
        issue["html_url"] = json!("https://github.com/old/repo/issues/5");
        issue["updated_at"] = json!("2026-12-29T00:00:00Z");
        issue
    }
}
