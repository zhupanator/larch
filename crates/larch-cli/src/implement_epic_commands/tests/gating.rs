//! The protocol-2 CI wait (#9146) on both fake forges: the gating CI, CI
//! started once, patient reads, and full SHAs; protocol 1 kept as it was.
#[cfg(test)]
mod gating_tests {
    use super::super::{FakeWorkspace, World, block_on, check, names, rechecked};
    use crate::implement_epic_commands::{
        CiWaitArgs,
        gating::{How, gated_wait, gated_wait_after},
        land_check::land_check,
        landing::{CiResult, CiStopKind, ci_wait_for, ci_wait_verb, land, land_given, patient},
        scripted::{reformat_make, reformat_settle},
    };
    use larch_core::implement_epic::{
        agreement::RECHECK_FILE,
        ci::{Check, CheckState, CiVerdict, Conclusion, Optional, RequiredCheck, require},
        ci_absence::Evidence,
        forge::{AccessTier, Branch, ChangeState, Failure, FailureKind, ForgeKind, Mergeability},
        landing::{Change, FileChange},
        reformat::{self, Recheck},
        settings::limits,
        table::{StateTable, Step, StepKind, StepState, project_of},
    };
    use larch_test_support::{CallHook, FakePipeline, FakeRunForge, FakeStart};
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicI64, Ordering},
    };

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const MERGE: &str = "feedfacefeedfacefeedfacefeedfacefeedface";
    const TIP: &str = "1111111111111111111111111111111111111111";
    const START: i64 = 1_000_000;

    /// A world with one open PR at `HEAD`; returns it and its project.
    fn world(kind: ForgeKind) -> (World, String, String) {
        let names = names(kind);
        let world = World::new(kind, names.epic);
        let project = names.lib.to_owned();
        let pr = format!("{project}{}7", names.change);
        world.forge.add_project(&project);
        world.forge.add_change(&pr, "feature", HEAD);
        (world, pr, project)
    }

    fn wait(
        world: &World,
        pr: &str,
        head: &str,
        start: bool,
    ) -> (Result<CiResult, String>, Vec<String>) {
        let mut notes = Vec::new();
        let result = block_on(gated_wait(
            world.dyn_forge(),
            &world.pace,
            pr,
            head,
            start,
            &mut notes,
        ))
        .map_err(String::from);
        (result, notes)
    }

    fn waited(world: &World) -> i64 {
        world.pace.now() - START
    }

    fn starts(world: &World) -> usize {
        world
            .forge
            .state()
            .calls
            .iter()
            .filter(|call| call.starts_with("start-ci "))
            .count()
    }

    fn merged_results(world: &World, pr: &str, project: &str, parents: Option<[&str; 2]>) {
        world.forge.set_head_pipeline(
            pr,
            "50",
            FakePipeline {
                change: pr.to_owned(),
                project: project.to_owned(),
                sha: Some(MERGE.to_owned()),
                git_ref: "refs/merge-requests/7/merge".to_owned(),
                seconds: Some(42),
                ..FakePipeline::default()
            },
        );
        if let Some(parents) = parents {
            world.forge.state().parents.insert(
                format!("{project}@{MERGE}"),
                parents.iter().map(|sha| (*sha).to_owned()).collect(),
            );
        }
        world.forge.script_checks(
            project,
            MERGE,
            vec![vec![check("build", Conclusion::Failure)]],
        );
    }

    fn configure(world: &World, project: &str) {
        world.forge.state().contents.insert(
            format!("{project}:{HEAD}:.gitlab-ci.yml"),
            b"test: {}".to_vec(),
        );
    }

    fn timed_out(result: Result<CiResult, String>) -> String {
        let error = result.expect_err("the wait runs to its limit");
        assert!(error.contains("did not finish within 7200 s"), "{error}");
        error
    }

    #[test]
    fn a_merged_results_pipeline_is_the_heads_only_by_its_second_parent() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        merged_results(&world, &pr, &project, Some([TIP, HEAD]));
        let (result, _) = wait(&world, &pr, HEAD, false);
        let result = result.expect("red");
        assert_eq!(result.verdict, CiVerdict::Red);
        assert_eq!(
            result.lines[0],
            format!("red failed https://forge.test/{project}/-/pipelines/50 42")
        );

        // A commit whose first parent is the head is not the head's.
        let (world, pr, project) = self::world(ForgeKind::GitLab);
        merged_results(&world, &pr, &project, Some([HEAD, TIP]));
        timed_out(wait(&world, &pr, HEAD, true).0);
        assert_eq!(starts(&world), 0, "NotYet never starts a pipeline");

        // An unreadable commit (a 404) is not yet the head's: no `none`.
        let (world, pr, project) = self::world(ForgeKind::GitLab);
        world
            .forge
            .state()
            .requires_checks
            .insert(project.clone(), false);
        merged_results(&world, &pr, &project, None);
        timed_out(wait(&world, &pr, HEAD, true).0);
        assert_eq!(waited(&world), 7_200);
    }

    #[test]
    fn a_head_pipeline_with_no_sha_waits_until_its_read_succeeds() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        world.forge.set_head_pipeline(
            &pr,
            "60",
            FakePipeline {
                change: pr.clone(),
                project: project.clone(),
                read_sha: Some(HEAD.to_owned()),
                git_ref: "feature".to_owned(),
                ..FakePipeline::default()
            },
        );
        world
            .forge
            .state()
            .fail_times
            .insert("pipeline".to_owned(), 2);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("build", Conclusion::Success)]],
        );
        let (result, notes) = wait(&world, &pr, HEAD, false);
        let result = result.expect("green");
        assert_eq!(
            result.lines,
            [format!(
                "green success https://forge.test/{project}/-/pipelines/60 -"
            )]
        );
        assert_eq!(waited(&world), 60, "two polls saw NotYet");
        assert!(
            notes.is_empty(),
            "a failed pipeline read is NotYet: {notes:?}"
        );
    }

    #[test]
    fn a_retargeted_stack_starts_its_pipeline_once_at_120_seconds() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        configure(&world, &project);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("build", Conclusion::Success)]],
        );
        let (result, _) = wait(&world, &pr, HEAD, true);
        let result = result.expect("green");
        assert_eq!(result.verdict, CiVerdict::Green);
        assert_eq!(starts(&world), 1);
        let started = result.lines.last().expect("started line");
        assert!(
            started.starts_with("started ")
                && started.contains(&format!("https://forge.test/{project}/-/pipelines/")),
            "{:?}",
            result.lines
        );
        assert_eq!(
            waited(&world),
            150,
            "started at 120 s, green at the next poll"
        );

        // Without --start the wait never starts one.
        let (world, pr, project) = self::world(ForgeKind::GitLab);
        configure(&world, &project);
        timed_out(wait(&world, &pr, HEAD, false).0);
        assert_eq!(starts(&world), 0);
    }

    #[test]
    fn a_lost_start_answer_is_adopted_and_refusals_fail() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        configure(&world, &project);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("build", Conclusion::Success)]],
        );
        world.forge.state().starts.insert(
            pr.clone(),
            [FakeStart::Lost {
                created: START + 120,
            }]
            .into(),
        );
        let (result, notes) = wait(&world, &pr, HEAD, true);
        let result = result.expect("green");
        assert_eq!(starts(&world), 1, "the pipeline found is not started twice");
        assert!(
            result
                .lines
                .last()
                .is_some_and(|line| line.starts_with("started "))
        );
        assert!(
            notes[0].starts_with(&format!("POST {pr} pipeline failed (1 of 5)")),
            "{notes:?}"
        );

        let (world, pr, project) = self::world(ForgeKind::GitLab);
        configure(&world, &project);
        world
            .forge
            .state()
            .starts
            .insert(pr.clone(), vec![FakeStart::Fail; 5].into());
        let error = wait(&world, &pr, HEAD, true).0.expect_err("five 502s");
        assert_eq!(
            error,
            format!("starting CI on {pr} failed 5 times: failed: start_ci returned 502")
        );
        assert_eq!(starts(&world), 5);

        let (world, pr, project) = self::world(ForgeKind::GitLab);
        configure(&world, &project);
        world.forge.state().starts.insert(
            pr.clone(),
            [FakeStart::Refused(
                "No stages / jobs for this pipeline.".to_owned(),
            )]
            .into(),
        );
        let error = wait(&world, &pr, HEAD, true).0.expect_err("a 400");
        assert!(
            error.ends_with("No stages / jobs for this pipeline."),
            "{error}"
        );
        assert_eq!(starts(&world), 1);
        assert_eq!(waited(&world), 120, "a refusal fails at once");
    }

    #[test]
    fn no_configuration_is_none_and_another_projects_waits_on() {
        let (world, pr, _) = world(ForgeKind::GitLab);
        let (result, _) = wait(&world, &pr, HEAD, true);
        assert_eq!(result.expect("none").lines, ["none - - -"]);
        assert_eq!(waited(&world), 60);
        assert_eq!(starts(&world), 0);

        let (world, pr, project) = self::world(ForgeKind::GitLab);
        world
            .forge
            .state()
            .ci_config_paths
            .insert(project, "other/group@ci.yml".to_owned());
        timed_out(wait(&world, &pr, HEAD, false).0);
    }

    #[test]
    fn github_gates_on_the_heads_checks_and_cannot_start() {
        let (world, pr, project) = world(ForgeKind::GitHub);
        world.forge.state().requires_checks.insert(project, false);
        let (result, notes) = wait(&world, &pr, HEAD, true);
        assert_eq!(result.expect("none").lines, ["none - - -"]);
        assert_eq!(waited(&world), 60);
        assert!(notes.is_empty(), "{notes:?}");

        let (world, pr, _) = self::world(ForgeKind::GitHub);
        let (result, notes) = wait(&world, &pr, HEAD, true);
        timed_out(result);
        assert_eq!(
            notes,
            [format!(
                "github has no call that starts {pr}'s CI: waiting as without --start"
            )],
            "the typed refusal is noted once"
        );
        assert_eq!(starts(&world), 0);

        let (world, pr, project) = self::world(ForgeKind::GitHub);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("build", Conclusion::Success)]],
        );
        let (result, _) = wait(&world, &pr, HEAD, true);
        assert_eq!(
            result.expect("green").lines,
            [format!("green success https://forge.test/{pr} 60")]
        );
    }

    fn patient_reads(kind: ForgeKind) {
        let (world, pr, project) = world(kind);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("build", Conclusion::Success)]],
        );
        if kind == ForgeKind::GitLab {
            world.forge.set_head_pipeline(
                &pr,
                "70",
                FakePipeline {
                    change: pr.clone(),
                    project,
                    sha: Some(HEAD.to_owned()),
                    git_ref: "feature".to_owned(),
                    seconds: Some(9),
                    ..FakePipeline::default()
                },
            );
        }
        world
            .forge
            .state()
            .fail_times
            .insert("read_change".to_owned(), 2);
        let (result, notes) = wait(&world, &pr, HEAD, false);
        assert_eq!(result.expect("green").verdict, CiVerdict::Green);
        assert_eq!(
            notes,
            [1, 2].map(|try_| format!(
                "GET {pr} failed, asked again in 30s ({try_} of 5): failed: read_change returned 502"
            ))
        );
        assert_eq!(waited(&world), 60, "each pause counts against the limit");

        let (world, pr, _) = self::world(kind);
        world
            .forge
            .state()
            .fail_times
            .insert("gating_ci".to_owned(), 5);
        let error = wait(&world, &pr, HEAD, false).0.expect_err("five in a row");
        assert_eq!(error, "failed: gating_ci returned 502");
        assert_eq!(waited(&world), 120);
    }

    #[test]
    fn failed_reads_are_asked_again_on_github() {
        patient_reads(ForgeKind::GitHub);
    }

    #[test]
    fn failed_reads_are_asked_again_on_gitlab() {
        patient_reads(ForgeKind::GitLab);
    }

    #[test]
    fn a_pause_is_cut_to_what_is_left_of_the_limit() {
        let (world, _, _) = world(ForgeKind::GitLab);
        let mut notes = Vec::new();
        let error = block_on(patient(&world.pace, START + 45, "x", &mut notes, || {
            Box::pin(std::future::ready(Err::<(), _>(Failure::new(
                FailureKind::Denied,
                "403",
            ))))
        }))
        .expect_err("no time left");
        assert_eq!(error, "denied: 403");
        assert_eq!(waited(&world), 45, "30 s, then the 15 s left");
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(
            notes[1].contains("asked again in 15s (2 of 5)"),
            "{notes:?}"
        );
        let error = block_on(patient(&world.pace, START + 7_200, "x", &mut notes, || {
            Box::pin(std::future::ready(Err::<(), _>(Failure::new(
                FailureKind::NotFound,
                "gone",
            ))))
        }))
        .expect_err("not found");
        assert_eq!(error, "not found: gone");
        assert_eq!(waited(&world), 45, "not-found is never asked again");
    }

    #[test]
    fn heads_are_full_shas_under_protocol_two() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        world.forge.set_head_pipeline(
            &pr,
            "80",
            FakePipeline {
                change: pr.clone(),
                project: project.clone(),
                sha: Some(HEAD.to_owned()),
                git_ref: "feature".to_owned(),
                ..FakePipeline::default()
            },
        );
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("build", Conclusion::Success)]],
        );
        assert_eq!(
            wait(&world, &pr, &HEAD[..12], false)
                .0
                .expect_err("abbreviated"),
            format!(
                "{} is an abbreviated SHA, a prefix of {pr}'s head {HEAD}: give the full SHA of the commit reviewed",
                &HEAD[..12]
            )
        );
        assert_eq!(
            wait(&world, &pr, "xyz", false).0.expect_err("refused"),
            "`xyz` is no full SHA: give the 40 hexadecimal digits of the commit"
        );
        let (result, _) = wait(&world, &pr, &HEAD.to_ascii_uppercase(), false);
        assert_eq!(result.expect("green").verdict, CiVerdict::Green);

        // A merged change has no open head to compare: a prefix is still refused.
        let before = world.pace.now();
        world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("change")
            .state = ChangeState::Merged;
        assert_eq!(
            wait(&world, &pr, &HEAD[..12], false)
                .0
                .expect_err("abbreviated"),
            format!(
                "{} is an abbreviated SHA, a prefix of {pr}'s head {HEAD}: give the full SHA of the commit reviewed",
                &HEAD[..12]
            )
        );
        assert_eq!(
            wait(&world, &pr, "abc", false).0.expect_err("refused"),
            "`abc` is no full SHA: give the 40 hexadecimal digits of the commit"
        );
        assert_eq!(world.pace.now(), before, "a short head is refused at once");
    }

    #[test]
    fn a_merged_change_at_another_head_is_never_started() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        configure(&world, &project);
        if let Some(change) = world.forge.state().changes.get_mut(&pr) {
            change.state = ChangeState::Merged;
            TIP.clone_into(&mut change.head);
        }
        timed_out(wait(&world, &pr, HEAD, true).0);
        assert_eq!(starts(&world), 0, "a merged change is never started");
    }

    #[test]
    fn a_fork_pipelines_infrastructure_failure_is_retried_in_the_fork() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        let fork = format!("fork/{project}");
        world.forge.set_head_pipeline(
            &pr,
            "90",
            FakePipeline {
                change: pr.clone(),
                project: fork.clone(),
                sha: Some(HEAD.to_owned()),
                git_ref: "feature".to_owned(),
                ..FakePipeline::default()
            },
        );
        let mut infra = check("build", Conclusion::Failure);
        infra.infra = Some("runner_system_failure".to_owned());
        world.forge.script_checks(
            &fork,
            HEAD,
            vec![vec![infra], vec![check("build", Conclusion::Success)]],
        );
        let (result, _) = wait(&world, &pr, HEAD, false);
        assert_eq!(result.expect("green").verdict, CiVerdict::Green);
        let retries: Vec<String> = world
            .forge
            .state()
            .calls
            .iter()
            .filter(|call| call.starts_with("retry "))
            .cloned()
            .collect();
        assert_eq!(retries, [format!("retry {fork} build-1")]);
    }

    /// A GitHub world whose head's one job failed on infrastructure on
    /// `failed` polls, then passed; its retry held back `held` times.
    fn held_retries(held: usize, failed: usize) -> (World, String) {
        let (world, pr, project) = world(ForgeKind::GitHub);
        for _ in 0..held {
            world.forge.script_refusal(
                "retry_job",
                FailureKind::StillRunning,
                "/repos/o/r/actions/jobs/1/rerun returned 403: The workflow run containing this job is already running",
            );
        }
        let mut infra = check("build", Conclusion::Failure);
        infra.infra = Some("runner_system_failure".to_owned());
        let mut snapshots = vec![vec![infra]; failed];
        snapshots.push(vec![check("build", Conclusion::Success)]);
        world.forge.script_checks(&project, HEAD, snapshots);
        (world, pr)
    }

    fn retry_calls(world: &World) -> usize {
        let calls = &world.forge.state().calls;
        calls
            .iter()
            .filter(|call| call.starts_with("retry "))
            .count()
    }

    /// #9413: a retry held back while the job's run is still going is asked
    /// again at the next poll and spends no retry, under both protocols.
    #[test]
    fn a_retry_held_while_its_run_is_going_is_asked_again_and_turns_green() {
        let held = usize::try_from(limits::CI_INFRA_RETRIES).expect("retries");
        for protocol in [1, 2] {
            let (world, pr) = held_retries(held, held + 1);
            let mut notes = Vec::new();
            let result = if protocol == 2 {
                block_on(gated_wait(
                    world.dyn_forge(),
                    &world.pace,
                    &pr,
                    HEAD,
                    false,
                    &mut notes,
                ))
            } else {
                block_on(ci_wait_for(
                    world.dyn_forge(),
                    &world.pace,
                    1,
                    &pr,
                    HEAD,
                    false,
                ))
            };
            let result = result.expect("green");
            assert_eq!(result.verdict, CiVerdict::Green, "protocol {protocol}");
            assert_eq!(retry_calls(&world), held + 1, "protocol {protocol}");
            if protocol == 2 {
                assert_eq!(notes.len(), held, "{notes:?}");
                assert!(
                    notes[0].starts_with("retry of build-1 ci/build held until its run finishes"),
                    "{notes:?}"
                );
            }
        }
    }

    /// #9756: a gate that failed only with an infrastructure failure does not
    /// stop the retry. The failed job alone is rerun, and the gate with it.
    #[test]
    fn a_gate_beside_an_infrastructure_failure_is_rerun_with_it_and_turns_green() {
        for protocol in [1, 2] {
            let (world, pr, project) = world(ForgeKind::GitHub);
            let mut root = check("deny", Conclusion::Failure);
            root.infra = Some("action-image".to_owned());
            let mut gate = check("gate", Conclusion::Failure);
            gate.infra = Some(larch_core::implement_epic::ci::NEEDS_FAILED.to_owned());
            world.forge.script_checks(
                &project,
                HEAD,
                vec![
                    vec![root, gate],
                    vec![
                        check("deny", Conclusion::Success),
                        check("gate", Conclusion::Success),
                    ],
                ],
            );
            let result = block_on(ci_wait_for(
                world.dyn_forge(),
                &world.pace,
                protocol,
                &pr,
                HEAD,
                false,
            ))
            .expect("green");
            assert_eq!(result.verdict, CiVerdict::Green, "protocol {protocol}");
            let calls = world.forge.state().calls.clone();
            let retried: Vec<&String> = calls
                .iter()
                .filter(|call| call.starts_with("retry "))
                .collect();
            assert_eq!(retried.len(), 1, "{retried:?}");
            assert!(retried[0].contains("deny-1"), "{retried:?}");
        }
    }

    /// Any other refused retry still ends either wait with the forge's error.
    #[test]
    fn a_retry_refused_otherwise_still_fails_the_wait() {
        for protocol in [1, 2] {
            let (world, pr) = held_retries(0, 1);
            world
                .forge
                .script_refusal("retry_job", FailureKind::Denied, "no");
            let result = block_on(ci_wait_for(
                world.dyn_forge(),
                &world.pace,
                protocol,
                &pr,
                HEAD,
                false,
            ));
            assert_eq!(
                result.err().as_deref(),
                Some("denied: no"),
                "protocol {protocol}"
            );
            assert_eq!(retry_calls(&world), 1, "protocol {protocol}");
        }
    }

    /// #9413: a retry held for the whole wait never turns the wait red: it
    /// ends at the 2 h limit under both protocols.
    #[test]
    fn a_retry_held_for_the_whole_wait_ends_at_the_limit_not_red() {
        let polls = limits::CI_LIMIT_SECONDS / limits::CI_POLL_SECONDS;
        let held = usize::try_from(polls).expect("polls") + 10;
        for protocol in [1, 2] {
            let (world, pr, project) = world(ForgeKind::GitHub);
            for _ in 0..held {
                world.forge.script_refusal(
                    "retry_job",
                    FailureKind::StillRunning,
                    "/repos/o/r/actions/jobs/1/rerun returned 403: The workflow run containing this job is already running",
                );
            }
            let mut infra = check("build", Conclusion::Failure);
            infra.infra = Some("runner_system_failure".to_owned());
            world.forge.script_checks(&project, HEAD, vec![vec![infra]]);
            let result = block_on(ci_wait_for(
                world.dyn_forge(),
                &world.pace,
                protocol,
                &pr,
                HEAD,
                false,
            ));
            let error = result.expect_err("the limit, not a verdict");
            assert!(
                error.contains("did not finish within 7200 s"),
                "protocol {protocol}: {error}"
            );
            assert!(retry_calls(&world) < held, "protocol {protocol}");
        }
    }

    /// The checks, a file that the PR changes, the verdict's lines, and what was read.
    type Case<'a> = (&'a [Check], &'a str, &'a [&'a str], &'a [&'a str]);

    /// A verdict asks the forge for no more than its text can depend on.
    #[test]
    fn a_verdict_reads_only_what_its_text_needs() {
        let green = |seconds: i64| {
            let mut green = check("build", Conclusion::Success);
            green.completed = green.started.map(|started| started + seconds);
            green
        };
        let red = check("build", Conclusion::Failure);
        let mut infra = red.clone();
        infra.infra = Some("no-runner".to_owned());
        let mut other = infra.clone();
        other.name = "other".to_owned();
        let on_red = "failed build-1 ci/build failure https://ci/build";
        let on_infra = "failed build-1 ci/build no-runner https://ci/build";
        let on_other = "failed build-1 ci/other no-runner https://ci/build";
        let cases: [Case<'_>; 8] = [
            (&[green(10)], "a", &["green success PR 10"], &[]),
            (&[green(120)], "a", &["green success PR 120"], &[]),
            (
                &[green(121)],
                "a",
                &["green success PR 121"],
                &["base_durations"],
            ),
            (
                &[green(131)],
                "a",
                &[
                    "green success PR 131",
                    "slow build-1 ci/build 131 10 https://ci/build",
                ],
                &["base_durations"],
            ),
            (
                std::slice::from_ref(&red),
                "a",
                &["red failed PR 60", on_red],
                &[],
            ),
            (
                std::slice::from_ref(&infra),
                "a",
                &["red failed PR 60", on_infra, "infra PR"],
                &["diff"],
            ),
            (
                std::slice::from_ref(&infra),
                ".gitmodules",
                &["red failed PR 60", on_infra],
                &["diff"],
            ),
            (
                &[red.clone(), other],
                "a",
                &["red failed PR 60", on_red, on_other],
                &[],
            ),
        ];
        for protocol in [1, 2] {
            for (checks, changed, lines, reads) in &cases {
                let (world, pr, project) = world(ForgeKind::GitHub);
                let base = BTreeMap::from([("ci/build".to_owned(), 10)]);
                world.forge.state().durations.insert(project.clone(), base);
                let diff = Change::from([((*changed).to_owned(), FileChange::default())]);
                world.forge.state().diffs.insert(HEAD.to_owned(), diff);
                let (sent, asked) = std::sync::mpsc::channel();
                for operation in ["base_durations", "diff"] {
                    let sent = sent.clone();
                    let hook = CallHook(Box::new(move || sent.send(operation).expect("told")));
                    let mut state = world.forge.state();
                    state.before.insert(operation.to_owned(), hook);
                }
                world
                    .forge
                    .script_checks(&project, HEAD, vec![checks.to_vec()]);
                let result = block_on(ci_wait_for(
                    world.dyn_forge(),
                    &world.pace,
                    protocol,
                    &pr,
                    HEAD,
                    false,
                ))
                .expect("a verdict");
                let change = block_on(world.dyn_forge().read_change(&pr)).expect("the PR");
                let said: Vec<_> = result
                    .lines
                    .iter()
                    .map(|line| line.replace(&change.url, "PR"))
                    .collect();
                assert_eq!(said, *lines, "protocol {protocol}");
                assert_eq!(asked.try_iter().collect::<Vec<_>>(), *reads, "{lines:?}");
            }
        }
    }

    #[test]
    fn protocol_one_waits_as_version_58_did() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        world
            .forge
            .state()
            .requires_checks
            .insert(project.clone(), false);
        merged_results(&world, &pr, &project, Some([TIP, HEAD]));
        let result = block_on(ci_wait_for(
            world.dyn_forge(),
            &world.pace,
            1,
            &pr,
            HEAD,
            false,
        ));
        assert_eq!(
            result.expect("none").lines,
            ["none - - -"],
            "protocol 1 reads pipelines by SHA and never sees a merged-results one"
        );

        let (world, pr, project) = self::world(ForgeKind::GitLab);
        world.forge.add_change(&pr, "feature", "abcdef1");
        world.forge.script_checks(
            &project,
            "abcdef1",
            vec![vec![check("build", Conclusion::Success)]],
        );
        let result = block_on(ci_wait_for(
            world.dyn_forge(),
            &world.pace,
            1,
            &pr,
            "abcdef1",
            false,
        ));
        assert_eq!(result.expect("a short SHA").verdict, CiVerdict::Green);

        for (start, option) in [(true, "--start"), (false, "--ended")] {
            let refused = ci_wait_verb(&CiWaitArgs {
                run: world.run.dir.clone(),
                pr: pr.clone(),
                head: "abcdef1".to_owned(),
                start,
                ended: !start,
                step: None,
            });
            assert_eq!(
                refused.err(),
                Some(format!(
                    "{option} needs a protocol-2 run; this run is protocol 1"
                ))
            );
        }
    }

    fn wait_ended(world: &World, pr: &str) -> CiResult {
        let how = How {
            start: false,
            ended: true,
        };
        block_on(gated_wait_after(
            world.dyn_forge(),
            &world.pace,
            (pr, HEAD),
            how,
            None,
            &mut Vec::new(),
        ))
        .expect("a verdict")
    }

    /// #10044, as at PR #10037: a job fails while two others run, and they
    /// fail 87 s and 155 s later. The wait ends at the first failure and names
    /// the two; with `ended` it goes on until both have failed.
    #[test]
    fn a_red_names_the_jobs_that_still_run_or_waits_for_them() {
        let job = |name: &str, state: CheckState| Check {
            state,
            required: false,
            ..check(name, Conclusion::Success)
        };
        let failure = CheckState::Done(Conclusion::Failure);
        let running = CheckState::Running;
        let look = |shard_4, shard_3| {
            vec![
                job("policy", failure),
                job("shard-4", shard_4),
                job("shard-3", shard_3),
            ]
        };
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let early = || {
                let (world, pr, project) = world(kind);
                if kind == ForgeKind::GitLab {
                    let pipeline = FakePipeline {
                        change: pr.clone(),
                        project: project.clone(),
                        sha: Some(HEAD.to_owned()),
                        git_ref: "feature".to_owned(),
                        ..FakePipeline::default()
                    };
                    world.forge.set_head_pipeline(&pr, "50", pipeline);
                }
                (world, pr, project)
            };
            let snapshots = vec![
                look(running, running),
                look(failure, running),
                look(failure, failure),
            ];
            let failed =
                |name: &str| format!("failed {name}-1 ci/{name} failure https://ci/{name}");
            let still = |name: &str| format!("running {name}-1 ci/{name} https://ci/{name}");

            let (world, pr, project) = early();
            world.forge.script_checks(&project, HEAD, snapshots.clone());
            let result = wait(&world, &pr, HEAD, false).0.expect("red");
            assert_eq!(result.verdict, CiVerdict::Red, "{kind:?}");
            assert_eq!(
                result.lines[1..],
                [failed("policy"), still("shard-4"), still("shard-3")],
                "{kind:?}"
            );
            assert_eq!(
                waited(&world),
                0,
                "{kind:?}: no wait past the first failure"
            );

            let (world, pr, project) = early();
            world.forge.script_checks(&project, HEAD, snapshots);
            let whole = [failed("policy"), failed("shard-4"), failed("shard-3")];
            assert_eq!(wait_ended(&world, &pr).lines[1..], whole, "{kind:?}");
            assert_eq!(waited(&world), 60, "{kind:?}");

            // Several that have ended: named at once, either way.
            let (world, pr, project) = early();
            world
                .forge
                .script_checks(&project, HEAD, vec![look(failure, failure)]);
            let result = wait(&world, &pr, HEAD, false).0.expect("red");
            assert_eq!(result.lines[1..], whole, "{kind:?}");
            assert_eq!(wait_ended(&world, &pr).lines[1..], whole, "{kind:?}");
            assert_eq!(waited(&world), 0, "{kind:?}");

            // One that never ends: the red is given at the limit, not lost.
            let (world, pr, project) = early();
            world
                .forge
                .script_checks(&project, HEAD, vec![look(failure, running)]);
            assert_eq!(
                wait_ended(&world, &pr).lines[1..],
                [failed("policy"), failed("shard-4"), still("shard-3")],
                "{kind:?}"
            );
            assert_eq!(waited(&world), 7_200, "{kind:?}");
        }
    }

    /// #10044: an optional check the wait no longer waits for still runs at the
    /// red, so the red names it. It holds no `ended` wait past its time.
    #[test]
    fn a_red_names_a_stuck_optional_check_it_was_judged_without() {
        let (world, pr, project) = world(ForgeKind::GitHub);
        let mut polls = vec![vec![running("build"), stuck(Optional::Proven)]; 25];
        polls.push(vec![
            check("build", Conclusion::Failure),
            stuck(Optional::Proven),
        ]);
        world.forge.script_checks(&project, HEAD, polls);
        let red = [
            "failed build-1 ci/build failure https://ci/build",
            "running scan-1 ci/scan https://ci/scan",
        ];
        let result = wait(&world, &pr, HEAD, false).0.expect("red");
        assert_eq!(result.lines[1..], red);
        assert_eq!(result.waived.len(), 1);
        let before = waited(&world);
        assert_eq!(wait_ended(&world, &pr).lines[1..], red);
        assert_eq!(waited(&world) - before, limits::CI_OPTIONAL_SECONDS);
    }

    /// #10044: the `ended` wait after a red retries no job, so a job gets its
    /// infrastructure retries once.
    #[test]
    fn an_ended_wait_spends_no_retry_again() {
        let (world, pr, project) = world(ForgeKind::GitHub);
        let mut infra = check("build", Conclusion::Failure);
        infra.infra = Some("runner_system_failure".to_owned());
        let other = Check {
            required: false,
            ..running("shard")
        };
        world
            .forge
            .script_checks(&project, HEAD, vec![vec![infra, other]]);
        let retries = usize::try_from(limits::CI_INFRA_RETRIES).expect("retries");
        for ended in [false, true] {
            let result = if ended {
                wait_ended(&world, &pr)
            } else {
                wait(&world, &pr, HEAD, false).0.expect("red")
            };
            assert_eq!(result.verdict, CiVerdict::Red, "ended {ended}");
            assert_eq!(retry_calls(&world), retries, "ended {ended}");
        }
    }

    /// #10044: a required gate missing at the first red may run later and never
    /// end. The `ended` wait gives the red at its limit, the gate named.
    #[test]
    fn an_ended_wait_gives_its_red_at_the_limit_though_a_required_gate_runs() {
        let (world, pr, project) = world(ForgeKind::GitHub);
        let failed = check("build", Conclusion::Failure);
        let mut first = vec![failed.clone()];
        let rule = RequiredCheck {
            context: "gate".to_owned(),
            app: None,
        };
        require(&mut first, &[rule]);
        assert_eq!(first.len(), 2, "the gate is missing");
        world
            .forge
            .script_checks(&project, HEAD, vec![first, vec![failed, running("gate")]]);
        let result = wait(&world, &pr, HEAD, false).0.expect("red");
        assert_eq!(result.verdict, CiVerdict::Red);
        assert_eq!(waited(&world), 0);
        assert!(running("gate").required);
        assert_eq!(
            wait_ended(&world, &pr).lines[1..],
            [
                "failed build-1 ci/build failure https://ci/build",
                "running gate-1 ci/gate https://ci/gate",
            ]
        );
        assert_eq!(waited(&world), 7_200);
    }

    /// Script the PR's mergeability reads: each read takes one, the last repeats.
    fn reads(world: &World, pr: &str, statuses: &[Mergeability]) {
        world.forge.state().statuses.insert(
            pr.to_owned(),
            statuses
                .iter()
                .map(|status| (status.clone(), false))
                .collect(),
        );
    }

    fn running(name: &str) -> larch_core::implement_epic::ci::Check {
        let mut check = check(name, Conclusion::Success);
        check.state = CheckState::Running;
        check.completed = None;
        check
    }

    /// A head pipeline at `HEAD` on GitLab; GitHub reads the head's checks.
    fn head_pipeline(world: &World, kind: ForgeKind, pr: &str, project: &str) {
        if kind == ForgeKind::GitLab {
            world.forge.set_head_pipeline(
                pr,
                "95",
                FakePipeline {
                    change: pr.to_owned(),
                    project: project.to_owned(),
                    sha: Some(HEAD.to_owned()),
                    git_ref: "feature".to_owned(),
                    ..FakePipeline::default()
                },
            );
        }
    }

    fn a_conflict_with_no_checks_ends_the_wait(kind: ForgeKind) {
        let (world, pr, project) = world(kind);
        configure(&world, &project);
        reads(&world, &pr, &[Mergeability::Conflict]);
        let (result, notes) = wait(&world, &pr, HEAD, true);
        let result = result.expect("conflict");
        assert_eq!(result.verdict, CiVerdict::Conflict);
        assert_eq!(result.lines, [format!("conflict https://forge.test/{pr}")]);
        assert_eq!(waited(&world), 30, "two polls, well before 7200 s");
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(starts(&world), 0);
    }

    fn a_conflict_while_a_check_runs_waits_on_the_check(kind: ForgeKind) {
        let (world, pr, project) = world(kind);
        reads(&world, &pr, &[Mergeability::Conflict]);
        head_pipeline(&world, kind, &pr, &project);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![
                vec![running("build")],
                vec![running("build")],
                vec![running("build")],
                vec![check("build", Conclusion::Failure)],
            ],
        );
        let (result, _) = wait(&world, &pr, HEAD, false);
        assert_eq!(result.expect("red").verdict, CiVerdict::Red);
        assert_eq!(waited(&world), 90, "decided on the check");
    }

    #[test]
    fn a_conflict_with_a_missing_required_check_beside_green_ones_ends_conflict() {
        let missing = |mut checks: Vec<larch_core::implement_epic::ci::Check>| {
            let rule = RequiredCheck {
                context: "ci".to_owned(),
                app: None,
            };
            require(&mut checks, &[rule]);
            checks
        };
        let scan = || check("scan", Conclusion::Success);
        for (beside, verdict, seconds) in [
            (vec![scan()], CiVerdict::Conflict, 30),
            // The check that still runs is waited for first.
            (vec![running("scan")], CiVerdict::Conflict, 60),
            // One left out as optional no longer counts.
            (
                vec![scan(), stuck(Optional::Ordinary)],
                CiVerdict::Conflict,
                limits::CI_OPTIONAL_SECONDS + 30,
            ),
            (vec![check("scan", Conclusion::Failure)], CiVerdict::Red, 0),
        ] {
            let (world, pr, project) = world(ForgeKind::GitHub);
            reads(&world, &pr, &[Mergeability::Conflict]);
            let mut polls = vec![missing(beside.clone())];
            if beside.len() == 1 && beside[0].state == CheckState::Running {
                polls.push(missing(beside));
                polls.push(missing(vec![scan()]));
            }
            world.forge.script_checks(&project, HEAD, polls);
            let (result, _) = wait(&world, &pr, HEAD, false);
            assert_eq!(result.expect("settled").verdict, verdict);
            assert_eq!(waited(&world), seconds);
        }
    }

    /// #10074: the checks ended before the target moved, so they are green at
    /// a head that can't merge any more.
    fn a_conflict_beside_green_checks_ends_conflict(kind: ForgeKind) {
        for (statuses, verdict, seconds) in [
            (vec![Mergeability::Conflict], CiVerdict::Conflict, 30),
            (
                vec![Mergeability::Pending, Mergeability::Conflict],
                CiVerdict::Conflict,
                60,
            ),
            (vec![Mergeability::Pending], CiVerdict::Green, 30),
            (
                vec![Mergeability::Conflict, Mergeability::Clean],
                CiVerdict::Green,
                30,
            ),
            (vec![Mergeability::Clean], CiVerdict::Green, 0),
        ] {
            let (world, pr, project) = world(kind);
            reads(&world, &pr, &statuses);
            head_pipeline(&world, kind, &pr, &project);
            let green = vec![check("build", Conclusion::Success)];
            world.forge.script_checks(&project, HEAD, vec![green]);
            let (result, _) = wait(&world, &pr, HEAD, false);
            let result = result.expect("settled");
            assert_eq!(result.verdict, verdict, "{statuses:?}");
            assert_eq!(waited(&world), seconds, "{statuses:?}");
            if verdict == CiVerdict::Conflict {
                assert_eq!(result.lines, [format!("conflict https://forge.test/{pr}")]);
            }
        }
    }

    /// Have each read of the change take 2 s of the fake clock.
    fn slow_reads(world: &World) {
        fn arm(forge: &std::sync::Arc<FakeRunForge>, clock: &std::sync::Arc<AtomicI64>) {
            let (again, ticking) = (forge.clone(), clock.clone());
            let hook = CallHook(Box::new(move || {
                ticking.fetch_add(2, Ordering::SeqCst);
                arm(&again, &ticking);
            }));
            let mut state = forge.state();
            state.before.insert("read_change".to_owned(), hook);
        }
        arm(&world.forge, &world.pace.clock());
    }

    /// #10074: a pending merge status is asked once more whatever time the
    /// reads take, and at whichever poll it turns pending.
    #[test]
    fn a_newly_pending_merge_status_is_asked_once_more() {
        use Mergeability::{Clean, Conflict, Pending};
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (statuses, green_at, verdict, polls) in [
                (vec![Pending, Conflict], 1, CiVerdict::Conflict, 3),
                (vec![Pending], 1, CiVerdict::Green, 2),
                (vec![Clean, Pending, Conflict], 2, CiVerdict::Conflict, 4),
                (vec![Clean, Pending, Clean], 2, CiVerdict::Green, 3),
                // A clean read between two pending ones.
                (
                    vec![Pending, Clean, Pending, Conflict],
                    3,
                    CiVerdict::Conflict,
                    5,
                ),
                // Pending before the checks passed: asked again already.
                (vec![Pending], 2, CiVerdict::Green, 2),
            ] {
                let (world, pr, project) = world(kind);
                reads(&world, &pr, &statuses);
                slow_reads(&world);
                head_pipeline(&world, kind, &pr, &project);
                let mut checks = vec![vec![running("build")]; green_at - 1];
                checks.push(vec![check("build", Conclusion::Success)]);
                world.forge.script_checks(&project, HEAD, checks);
                let (result, _) = wait(&world, &pr, HEAD, false);
                let result = result.expect("settled");
                assert_eq!(result.verdict, verdict, "{kind:?} {statuses:?}");
                let sleeps = waited(&world) / 30;
                assert_eq!(sleeps, polls - 1, "{kind:?} {statuses:?}");
            }
        }
    }

    /// #10074: a conflict first read as the wait finds that no CI comes, or
    /// beside an absence an earlier wait showed, is no `none`.
    #[test]
    fn a_conflict_as_the_wait_finds_no_ci_ends_conflict() {
        use Mergeability::{Clean, Conflict, Pending};
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let settled = |statuses: &[Mergeability], prior: Option<&Evidence>| {
                let (world, pr, project) = world(kind);
                world.forge.state().requires_checks.insert(project, false);
                reads(&world, &pr, statuses);
                let result = block_on(gated_wait_after(
                    world.dyn_forge(),
                    &world.pace,
                    (&pr, HEAD),
                    How::default(),
                    prior,
                    &mut Vec::new(),
                ))
                .expect("settled");
                (result.verdict, waited(&world), result.absence)
            };
            let (verdict, seconds, absence) = settled(&[Clean], None);
            assert_eq!((verdict, seconds), (CiVerdict::None, 60), "{kind:?}");
            for (statuses, verdict, seconds) in [
                (vec![Clean, Clean, Conflict], CiVerdict::Conflict, 90),
                (
                    vec![Clean, Clean, Pending, Conflict],
                    CiVerdict::Conflict,
                    120,
                ),
                (vec![Clean, Clean, Conflict, Clean], CiVerdict::None, 90),
            ] {
                let (ended, waited, _) = settled(&statuses, None);
                assert_eq!((ended, waited), (verdict, seconds), "{kind:?} {statuses:?}");
            }
            // GitLab keeps no such evidence.
            assert_eq!(absence.is_some(), kind == ForgeKind::GitHub);
            if let Some(prior) = &absence {
                for (statuses, verdict, seconds) in [
                    (vec![Clean], CiVerdict::None, 0),
                    (vec![Conflict], CiVerdict::Conflict, 30),
                    (vec![Pending, Conflict], CiVerdict::Conflict, 60),
                ] {
                    let (ended, waited, _) = settled(&statuses, Some(prior));
                    assert_eq!((ended, waited), (verdict, seconds), "{statuses:?}");
                }
            }
        }
    }

    #[test]
    fn a_github_conflict_beside_green_checks_ends_conflict() {
        a_conflict_beside_green_checks_ends_conflict(ForgeKind::GitHub);
    }

    #[test]
    fn a_gitlab_conflict_beside_a_green_pipeline_ends_conflict() {
        a_conflict_beside_green_checks_ends_conflict(ForgeKind::GitLab);
    }

    #[test]
    fn a_github_conflict_with_no_checks_ends_conflict() {
        a_conflict_with_no_checks_ends_the_wait(ForgeKind::GitHub);
    }

    #[test]
    fn a_gitlab_conflict_with_no_pipeline_ends_conflict() {
        a_conflict_with_no_checks_ends_the_wait(ForgeKind::GitLab);
    }

    #[test]
    fn a_github_conflict_while_a_check_runs_waits_on_it() {
        a_conflict_while_a_check_runs_waits_on_the_check(ForgeKind::GitHub);
    }

    #[test]
    fn a_gitlab_conflict_while_a_pipeline_runs_waits_on_it() {
        a_conflict_while_a_check_runs_waits_on_the_check(ForgeKind::GitLab);
    }

    #[test]
    fn one_conflicting_read_then_clean_and_green_is_green() {
        let (world, pr, project) = world(ForgeKind::GitHub);
        reads(&world, &pr, &[Mergeability::Conflict, Mergeability::Clean]);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![], vec![check("build", Conclusion::Success)]],
        );
        let (result, _) = wait(&world, &pr, HEAD, false);
        assert_eq!(result.expect("green").verdict, CiVerdict::Green);
        assert_eq!(waited(&world), 30);

        // A clean read between two conflicting ones starts the count again.
        let (world, pr, project) = self::world(ForgeKind::GitHub);
        reads(
            &world,
            &pr,
            &[
                Mergeability::Conflict,
                Mergeability::Clean,
                Mergeability::Conflict,
                Mergeability::Clean,
            ],
        );
        world.forge.script_checks(
            &project,
            HEAD,
            vec![
                vec![],
                vec![],
                vec![],
                vec![check("build", Conclusion::Success)],
            ],
        );
        let (result, _) = wait(&world, &pr, HEAD, false);
        assert_eq!(result.expect("green").verdict, CiVerdict::Green);
        assert_eq!(waited(&world), 90);
    }

    #[test]
    fn protocol_one_waits_out_a_conflict_as_before() {
        let (world, pr, _) = world(ForgeKind::GitHub);
        reads(&world, &pr, &[Mergeability::Conflict]);
        let result = block_on(ci_wait_for(
            world.dyn_forge(),
            &world.pace,
            1,
            &pr,
            HEAD,
            false,
        ));
        timed_out(result.map_err(String::from));
        assert_eq!(waited(&world), 7_200);
    }

    #[test]
    fn a_downstream_note_is_said_once_and_named_at_the_limit() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        merged_results(&world, &pr, &project, Some([TIP, HEAD]));
        let note = "bridge deploy (8) waits";
        world
            .forge
            .state()
            .pipelines
            .get_mut("50")
            .expect("pipeline")
            .notes = vec![note.to_owned()];
        world
            .forge
            .script_checks(&project, MERGE, vec![vec![running("deploy")]]);
        let (result, notes) = wait(&world, &pr, HEAD, false);
        let error = timed_out(result);
        assert!(error.ends_with(note), "{error}");
        assert_eq!(notes, [note]);
    }

    fn stuck(optional: Optional) -> larch_core::implement_epic::ci::Check {
        larch_core::implement_epic::ci::Check {
            optional,
            ..running("scan")
        }
    }

    #[test]
    fn a_stuck_optional_check_holds_the_wait_for_ten_minutes_only() {
        for optional in [Optional::Ordinary, Optional::Proven] {
            let (world, pr, project) = world(ForgeKind::GitHub);
            let checks = vec![check("build", Conclusion::Success), stuck(optional)];
            world.forge.script_checks(&project, HEAD, vec![checks]);
            let (result, notes) = wait(&world, &pr, HEAD, false);
            let result = result.expect("green");
            assert_eq!(result.verdict, CiVerdict::Green);
            assert_eq!(waited(&world), limits::CI_OPTIONAL_SECONDS);
            assert_eq!(notes.len(), 1, "{notes:?}");
            assert!(notes[0].contains("scan is still pending after 600 s"));
            assert_eq!(result.waived.len(), 1);
        }
        // One whose requirement is unknown, or that is required, holds it.
        let (world, pr, project) = self::world(ForgeKind::GitHub);
        let checks = vec![check("build", Conclusion::Success), stuck(Optional::No)];
        world.forge.script_checks(&project, HEAD, vec![checks]);
        timed_out(wait(&world, &pr, HEAD, false).0);

        // One that fails after its time is a failure still.
        let (world, pr, project) = self::world(ForgeKind::GitHub);
        let build = running("build");
        let mut polls = vec![vec![build.clone(), stuck(Optional::Proven)]; 25];
        polls.push(vec![build, check("scan", Conclusion::Failure)]);
        polls.push(vec![
            check("build", Conclusion::Success),
            check("scan", Conclusion::Failure),
        ]);
        world.forge.script_checks(&project, HEAD, polls);
        let (result, _) = wait(&world, &pr, HEAD, false);
        assert_eq!(result.expect("red").verdict, CiVerdict::Red);
    }

    #[test]
    fn a_required_check_nobody_gave_is_waited_for_and_named_at_the_limit() {
        for observed in [vec![], vec![check("build", Conclusion::Success)]] {
            let (world, pr, project) = world(ForgeKind::GitHub);
            let rule = RequiredCheck {
                context: "ci".to_owned(),
                app: Some(7),
            };
            let mut checks = observed;
            require(&mut checks, &[rule]);
            world.forge.script_checks(&project, HEAD, vec![checks]);
            let error = timed_out(wait(&world, &pr, HEAD, false).0);
            assert!(
                error.contains("required check ci (app 7) has no result"),
                "{error}"
            );
        }
    }

    #[test]
    fn an_ordinary_landing_goes_past_a_stuck_optional_check() {
        for (optional, lands) in [(Optional::Ordinary, true), (Optional::No, false)] {
            let (world, pr) = owners(ForgeKind::GitHub, StepState::Review, &[]);
            let project = project_of(&pr).expect("project");
            let checks = vec![check("build", Conclusion::Success), stuck(optional)];
            world.forge.script_checks(project, HEAD, vec![checks]);
            let landed = owner_lands(&world, &[&pr], &[HEAD]);
            let merged = landed
                .as_ref()
                .is_ok_and(|lines| lines.last().is_some_and(|line| line == "merged s1"));
            assert_eq!(merged, lands, "{landed:?}");
        }
    }

    /// A protocol-2 run whose step `s1` is a reformat step, its PR open at
    /// `HEAD`.
    fn reformat(kind: ForgeKind) -> (World, String, String) {
        let (world, pr, project) = world(kind);
        world.run.write("protocol", "2\n").expect("protocol");
        let issue = format!("{project}#2");
        world
            .forge
            .add_issue(&issue, "Format", "```reformat\nmake fmt\n```\n");
        world.forge.set_tier(&project, "run-bot", AccessTier::Write);
        world.forge.add_change(&pr, "2-reformat", HEAD);
        let mut step = Step::new("s1", StepKind::Reformat, Some(&issue));
        step.state = StepState::Doing;
        step.mr = vec![pr.clone()];
        step.head = vec![HEAD.to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        (world, pr, project)
    }

    /// The last lines of `reformat-do` and `reformat-check`, each in a world
    /// `set` prepared.
    fn reformatted(kind: ForgeKind, set: impl Fn(&World, &str, &str)) -> [String; 2] {
        [true, false].map(|make| {
            let (world, pr, project) = reformat(kind);
            set(&world, &pr, &project);
            let workspace = FakeWorkspace::default();
            let (forge, pace, run) = (world.dyn_forge(), &world.pace, &world.run);
            let lines = if make {
                block_on(reformat_make(forge, pace, run, &workspace, "s1"))
            } else {
                rechecked(&world, &workspace, "s1")
            };
            assert_eq!(starts(&world), 0, "a reformat starts no CI");
            lines.expect("lines").last().expect("verdict").clone()
        })
    }

    /// #9765: what exempts paths from review is written by the recheck that
    /// found them, once a head, and never from a verdict a caller gives.
    #[test]
    fn only_the_recheck_writes_what_it_found() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr, _) = reformat(kind);
            let kept = world.run.step_dir("s1").expect("dir").join(RECHECK_FILE);
            let recheck = || {
                let workspace = FakeWorkspace {
                    differs: vec!["src/a.rs".to_owned()],
                    ..FakeWorkspace::default()
                };
                rechecked(&world, &workspace, "s1").expect("recheck")
            };
            let given = format!("mr {pr} 2-reformat {HEAD}\ndiffers {pr} {HEAD} src/a.rs");
            let forge = world.dyn_forge();
            let settled = block_on(reformat_settle(forge, &world.run, "s1", &given));
            assert!(
                settled
                    .expect("settled")
                    .contains(&"fallback s1 check differs in src/a.rs".to_owned())
            );
            assert!(!kept.exists(), "a caller's verdict exempts nothing");
            let commands = [reformat::parse_command("make fmt").expect("command")];
            let line = |head: &str| {
                let recheck = Recheck {
                    step: "s1".to_owned(),
                    pr: pr.clone(),
                    head: head.to_owned(),
                    target: "main".to_owned(),
                    base: "ba5e000".to_owned(),
                    commands: reformat::instructions(&commands),
                    rest: "rest".to_owned(),
                    paths: vec!["src/a.rs".to_owned()],
                };
                format!("{}\n", recheck.line())
            };
            for _ in 0..2 {
                assert_eq!(
                    recheck().last(),
                    Some(&format!("differs {pr} {HEAD} src/a.rs"))
                );
                let text = std::fs::read_to_string(&kept).expect("kept");
                assert_eq!(text, line(HEAD));
            }
            let mut state = world.forge.state();
            state.changes.get_mut(&pr).expect("change").head = TIP.to_owned();
            drop(state);
            recheck();
            assert_eq!(
                std::fs::read_to_string(&kept).expect("kept"),
                line(HEAD) + &line(TIP)
            );
        }
    }

    #[test]
    fn both_reformat_waits_finish_on_a_merged_results_pipeline() {
        let verdicts = reformatted(ForgeKind::GitLab, |world, pr, project| {
            merged_results(world, pr, project, Some([TIP, HEAD]));
            world.forge.script_checks(
                project,
                MERGE,
                vec![
                    vec![running("build")],
                    vec![check("build", Conclusion::Success)],
                ],
            );
        });
        assert!(verdicts[0].starts_with("agreed "), "{verdicts:?}");
        assert!(verdicts[1].starts_with("match "), "{verdicts:?}");
    }

    #[test]
    fn a_reformat_wait_that_ends_short_says_why() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let with = |state: CheckState| {
                reformatted(kind, |world, pr, project| {
                    head_pipeline(world, kind, pr, project);
                    let mut check = check("build", Conclusion::Failure);
                    check.state = state;
                    world.forge.script_checks(project, HEAD, vec![vec![check]]);
                })
            };
            let red = with(CheckState::Done(Conclusion::Failure));
            assert_eq!(red, ["full red CI", "full red CI"]);
            let manual = with(CheckState::WaitingApproval);
            assert_eq!(manual, ["full manual CI", "full manual CI"]);
            for verdict in with(CheckState::Running) {
                assert!(
                    verdict.starts_with("full CI timeout: ") && !verdict.contains("moved head"),
                    "{verdict}"
                );
            }
            let unread = reformatted(kind, |world, _, _| {
                let failures = &mut world.forge.state().fail_times;
                failures.insert("gating_ci".to_owned(), 5);
            });
            for verdict in unread {
                assert!(verdict.starts_with("full failed CI read: "), "{verdict}");
            }
        }
    }

    #[test]
    fn a_change_read_with_no_head_is_asked_again_never_called_moved() {
        // The head is gone from the wait's second read on.
        let headless = |world: &World, pr: &str| {
            let (forge, pr) = (world.forge.clone(), pr.to_owned());
            let hook = CallHook(Box::new(move || {
                let mut state = forge.state();
                state.changes.get_mut(&pr).expect("change").head = String::new();
            }));
            let mut state = world.forge.state();
            state.before.insert("gating_ci".to_owned(), hook);
        };
        for verdict in reformatted(ForgeKind::GitLab, |world, pr, _| headless(world, pr)) {
            assert!(
                verdict.starts_with("full CI timeout: ") && verdict.ends_with("read with no head"),
                "{verdict}"
            );
        }
    }

    /// Take the change's head away for each gate's read of it, and give it
    /// back for the wait's own.
    fn headless_gates(forge: &std::sync::Arc<FakeRunForge>, pr: &str) {
        let hook = |head: &'static str, again: bool| {
            let (forge, pr) = (forge.clone(), pr.to_owned());
            CallHook(Box::new(move || {
                forge.state().changes.get_mut(&pr).expect("change").head = head.to_owned();
                if again {
                    headless_gates(&forge, &pr);
                }
            }))
        };
        let mut state = forge.state();
        state.before.insert("gating_ci".to_owned(), hook("", false));
        let back = hook(HEAD, true);
        state.before.insert("read_change".to_owned(), back);
    }

    #[test]
    fn a_gate_read_with_no_head_is_no_absent_ci() {
        for start in [true, false] {
            let (world, pr, _) = world(ForgeKind::GitLab);
            headless_gates(&world.forge, &pr);
            let (result, notes) = wait(&world, &pr, HEAD, start);
            let error = timed_out(result);
            assert!(error.ends_with("read with no head"), "{error}");
            assert_eq!(notes, [format!("{pr} was read with no head")]);
            assert_eq!(starts(&world), 0);
        }
    }

    /// #10081: the change shows a push some time after its branch took it.
    #[test]
    fn a_head_the_change_shows_late_is_waited_for() {
        for (kind, protocol) in [
            (ForgeKind::GitHub, 1),
            (ForgeKind::GitHub, 2),
            (ForgeKind::GitLab, 1),
            (ForgeKind::GitLab, 2),
        ] {
            let late = |tip: &str, reads: usize| {
                let (world, pr, project) = world(kind);
                let mut state = world.forge.state();
                let tip = Branch {
                    head: tip.to_owned(),
                    protected: false,
                    default: false,
                };
                state.branches.insert(format!("{project}:feature"), tip);
                state
                    .late_heads
                    .insert(pr.clone(), vec![MERGE.to_owned(); reads]);
                drop(state);
                let green = vec![check("ci", Conclusion::Success)];
                world.forge.script_checks(&project, HEAD, vec![green]);
                let pipeline = FakePipeline {
                    change: pr.clone(),
                    project,
                    sha: Some(HEAD.to_owned()),
                    git_ref: "feature".to_owned(),
                    ..FakePipeline::default()
                };
                world.forge.set_head_pipeline(&pr, "60", pipeline);
                let forge = world.dyn_forge();
                let result = block_on(ci_wait_for(forge, &world.pace, protocol, &pr, HEAD, false));
                (result, waited(&world))
            };
            let (result, seconds) = late(HEAD, 4);
            assert_eq!(result.expect("green").verdict, CiVerdict::Green);
            assert_eq!(seconds, 120, "{kind:?} {protocol}");
            // Its usual limit holds.
            let (result, _) = late(HEAD, 1000);
            timed_out(result.map_err(String::from));
            // The branch itself is at another commit.
            let (result, seconds) = late(MERGE, 1000);
            assert_eq!(result.expect_err("moved").kind, CiStopKind::MovedHead);
            assert_eq!(seconds, 0, "{kind:?} {protocol}");
        }
    }

    /// Give the change its head pipeline as it is read once more after `reads`
    /// reads.
    fn registers_after(
        forge: &std::sync::Arc<FakeRunForge>,
        reads: u32,
        (pr, pipeline): (String, FakePipeline),
    ) {
        let next = forge.clone();
        let hook = CallHook(Box::new(move || {
            if reads == 0 {
                next.set_head_pipeline(&pr, "60", pipeline);
            } else {
                registers_after(&next, reads - 1, (pr, pipeline));
            }
        }));
        let mut state = forge.state();
        state.before.insert("read_change".to_owned(), hook);
    }

    /// #10081: the time CI has to come starts once the change shows the head.
    #[test]
    fn ci_that_registers_after_a_late_head_is_shown_is_waited_for() {
        for (kind, protocol) in [
            (ForgeKind::GitHub, 1),
            (ForgeKind::GitHub, 2),
            (ForgeKind::GitLab, 1),
            (ForgeKind::GitLab, 2),
        ] {
            let (world, pr, project) = world(kind);
            let tip = Branch {
                head: HEAD.to_owned(),
                protected: false,
                default: false,
            };
            let mut state = world.forge.state();
            state.branches.insert(format!("{project}:feature"), tip);
            let late = vec![MERGE.to_owned(); 20];
            state.late_heads.insert(pr.clone(), late);
            drop(state);
            // Protocol 1 reads the checks of a head shown late too.
            let unread = if protocol == 1 { 20 } else { 0 };
            let mut checks = vec![Vec::new(); unread + 1];
            checks.push(vec![check("ci", Conclusion::Success)]);
            world.forge.script_checks(&project, HEAD, checks);
            if (kind, protocol) == (ForgeKind::GitLab, 2) {
                let pipeline = FakePipeline {
                    change: pr.clone(),
                    project,
                    sha: Some(HEAD.to_owned()),
                    git_ref: "feature".to_owned(),
                    ..FakePipeline::default()
                };
                registers_after(&world.forge, 20, (pr.clone(), pipeline));
            }
            let forge = world.dyn_forge();
            let result = block_on(ci_wait_for(forge, &world.pace, protocol, &pr, HEAD, false));
            assert_eq!(result.expect("green").verdict, CiVerdict::Green);
            assert_eq!(waited(&world), 630, "{kind:?} {protocol}");
        }
    }

    #[test]
    fn a_wait_tells_a_moved_head_from_every_other_stop() {
        for protocol in [1, 2] {
            let kind = |set: &dyn Fn(&World, &str)| {
                let (world, pr, _) = world(ForgeKind::GitHub);
                set(&world, &pr);
                block_on(ci_wait_for(
                    world.dyn_forge(),
                    &world.pace,
                    protocol,
                    &pr,
                    HEAD,
                    false,
                ))
                .expect_err("no verdict")
                .kind
            };
            let moved = kind(&|world, pr| world.forge.add_change(pr, "feature", MERGE));
            assert_eq!(moved, CiStopKind::MovedHead, "protocol {protocol}");
            let closed = kind(&|world, pr| {
                let mut state = world.forge.state();
                state.changes.get_mut(pr).expect("change").state = ChangeState::Closed;
            });
            assert_eq!(closed, CiStopKind::Closed, "protocol {protocol}");
            assert_eq!(
                kind(&|_, _| ()),
                CiStopKind::TimedOut,
                "protocol {protocol}"
            );
        }
    }

    #[test]
    fn a_landing_whose_ci_wait_meets_a_conflict_ends_conflict() {
        let (world, pr, project) = world(ForgeKind::GitHub);
        world.run.write("protocol", "2\n").expect("protocol");
        world.forge.add_issue(&format!("{project}#2"), "Do it", "");
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
        step.state = StepState::Agreed;
        step.mr = vec![pr.clone()];
        step.head = vec![HEAD.to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        super::super::reviewed_at(&world.run.step_dir("s1").expect("dir"), HEAD);
        // The landing reads the PR clean three times (its target, a merge
        // already made, its pass), then its CI wait reads a conflict.
        reads(
            &world,
            &pr,
            &[
                Mergeability::Clean,
                Mergeability::Clean,
                Mergeability::Clean,
                Mergeability::Conflict,
            ],
        );
        let lines = block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            "s1",
        ))
        .expect("land");
        assert_eq!(
            lines.last().map(String::as_str),
            Some(format!("conflict {pr} the forge reports a conflict during the CI wait").as_str()),
            "{lines:?}"
        );
    }

    #[test]
    fn a_protocol_two_landing_starts_the_ci_a_retargeted_head_lacks() {
        let (world, pr, project) = world(ForgeKind::GitLab);
        world.run.write("protocol", "2\n").expect("protocol");
        configure(&world, &project);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("build", Conclusion::Success)]],
        );
        world.forge.add_issue(&format!("{project}#2"), "Do it", "");
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
        step.state = StepState::Agreed;
        step.mr = vec![pr];
        step.head = vec![HEAD.to_owned()];
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        super::super::reviewed_at(&world.run.step_dir("s1").expect("dir"), HEAD);
        let lines = block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            "s1",
        ))
        .expect("land");
        assert_eq!(
            lines.last().map(String::as_str),
            Some("merged s1"),
            "{lines:?}"
        );
        assert_eq!(starts(&world), 1);
    }

    /// Reserve round 1 of `s1` for `prs`, each named for the step's issue.
    fn reserve(world: &World, prs: &[&str]) {
        let dir = world.run.step_dir("s1").expect("dir");
        let line = format!("2026-01-01T00:00:00Z\t{}\n", prs.join(","));
        std::fs::write(dir.join("round-1"), line).expect("round 1");
        let table = world.run.table().expect("table");
        let issue = table.steps[0].issue.clone().expect("issue");
        let mut state = world.forge.state();
        for pr in prs {
            let change = state.changes.get_mut(*pr).expect("pr");
            "2-feature".clone_into(&mut change.branch);
            change.description = format!("part of {issue}");
        }
        drop(state);
    }

    /// A protocol-2 world whose step `s1` is in `state` with no PR recorded,
    /// one that round 1 reserved, reviewed at `HEAD`, CI green.
    fn owners(kind: ForgeKind, state: StepState, merge_after: &[&str]) -> (World, String) {
        let (world, pr, project) = world(kind);
        world.run.write("protocol", "2\n").expect("protocol");
        configure(&world, &project);
        world.forge.script_checks(
            &project,
            HEAD,
            vec![vec![check("build", Conclusion::Success)]],
        );
        world.forge.add_issue(&format!("{project}#2"), "Do it", "");
        world
            .forge
            .add_issue(&format!("{project}#3"), "Do it first", "");
        let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
        step.state = state;
        step.merge_after = merge_after.iter().map(|item| (*item).to_owned()).collect();
        let mut other = Step::new("s2", StepKind::Issue, Some(&format!("{project}#3")));
        other.state = StepState::Review;
        world
            .run
            .save_table(&StateTable::new(vec![step, other]))
            .expect("table");
        super::super::reviewed_at(&world.run.step_dir("s1").expect("dir"), HEAD);
        reserve(&world, &[&pr]);
        (world, pr)
    }

    fn owner_lands(world: &World, prs: &[&str], heads: &[&str]) -> Result<Vec<String>, String> {
        let owned = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect();
        block_on(land_given(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            "s1",
            Some((owned(prs), owned(heads))),
        ))
    }

    #[test]
    fn an_owner_lands_a_review_step_and_writes_no_table() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = owners(kind, StepState::Review, &[]);
            let before = world.run.read("state.tsv");
            let lines = owner_lands(&world, &[&pr], &[HEAD]).expect("land");
            assert_eq!(
                lines.last().map(String::as_str),
                Some("merged s1"),
                "{lines:?}"
            );
            assert_eq!(world.run.read("state.tsv"), before);
            let log = std::fs::read_to_string(world.run.dir.join("steps/s1/log.md")).expect("log");
            let project = pr
                .rsplit_once(['#', '!'])
                .map_or("", |(project, _)| project);
            for note in [
                format!(" note: landing: asks for the lock of {project} as owner, asked "),
                format!(" note: landing: takes the lock of {project} as owner, asked "),
                format!(" merged: {pr} "),
            ] {
                assert!(log.contains(&note), "{note}\n{log}");
            }
        }
    }

    #[test]
    fn an_owners_arguments_are_refused_before_anything_is_locked() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = owners(kind, StepState::Todo, &[]);
            assert!(owner_lands(&world, &[&pr], &[HEAD]).is_err(), "todo");
            let (world, pr) = owners(kind, StepState::Review, &[]);
            assert_eq!(
                block_on(land(
                    world.dyn_forge(),
                    &world.pace,
                    &world.run,
                    &FakeWorkspace::default(),
                    "s1",
                )),
                Err("s1 is review, not agreed".to_owned()),
                "no PRs given and not agreed"
            );
            assert!(owner_lands(&world, &[&pr], &[]).is_err(), "no heads");
            assert!(owner_lands(&world, &[&pr], &["abc"]).is_err(), "short head");
            let other = format!("{}{}4", names(kind).app, names(kind).change);
            world.forge.add_project(names(kind).app);
            world.forge.add_change(&other, "other", HEAD);
            reserve(&world, &[&pr, &other]);
            let refused = owner_lands(&world, &[&pr, &other], &[HEAD, HEAD])
                .expect_err("two projects not yet merged");
            assert!(
                refused.ends_with("are not all PRs of one project"),
                "{refused}"
            );
            let mut table = world.run.table().expect("table");
            let row = table.get_mut("s1").expect("s1");
            row.mr = vec![pr.clone()];
            row.head = vec![HEAD.to_owned()];
            world.run.save_table(&table).expect("table");
            let other = format!("{}8", &pr[..pr.len() - 1]);
            assert!(
                owner_lands(&world, &[&other], &[HEAD]).is_err(),
                "PRs that differ from the state's"
            );
            assert!(
                !world
                    .run
                    .step_dir("s1")
                    .expect("dir")
                    .join("landing.lock")
                    .exists(),
                "nothing locked"
            );
        }
    }

    /// #10081: a step with no PR recorded lands no sibling's, whose issue may
    /// be the same, and with `--check` neither. An agreed one takes no PR that
    /// the state does not list.
    #[test]
    fn a_step_with_no_pr_recorded_lands_only_its_own() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = owners(kind, StepState::Review, &[]);
            let refused = || {
                let landed = owner_lands(&world, &[&pr], &[HEAD]);
                let checked = block_on(land_check(
                    world.dyn_forge(),
                    &world.pace,
                    &world.run,
                    "s1",
                    std::slice::from_ref(&pr),
                    &[HEAD.to_owned()],
                ));
                assert_eq!(landed, checked);
                landed.expect_err("refused")
            };
            let mut table = world.run.table().expect("table");
            let sibling = table.get_mut("s2").expect("s2");
            sibling.mr = vec![pr.clone()];
            sibling.head = vec![HEAD.to_owned()];
            world.run.save_table(&table).expect("table");
            let why = refused();
            assert!(why.contains("it is step s2's"), "{why}");
            let sibling = table.get_mut("s2").expect("s2");
            sibling.mr.clear();
            sibling.head.clear();
            table.get_mut("s1").expect("s1").state = StepState::Agreed;
            world.run.save_table(&table).expect("table");
            assert_eq!(refused(), format!("the step's PRs are -, not {pr}"));
        }
    }

    /// A step migrated from version 58 whose PRs are in two projects, the
    /// first merged (#9407): its owner gives both, the landing locks the open
    /// PR's project, skips the merged PR and merges the open one.
    #[test]
    fn a_migrated_step_lands_its_open_pr_of_two_projects() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = owners(kind, StepState::Review, &[]);
            let names = names(kind);
            let merged = format!("{}{}6", names.app, names.change);
            world.forge.add_project(names.app);
            world.forge.add_change(&merged, "earlier", TIP);
            {
                let mut state = world.forge.state();
                let change = state.changes.get_mut(&merged).expect("merged");
                change.state = ChangeState::Merged;
                change.merge_commit = Some(MERGE.to_owned());
                drop(state);
            }
            let mut table = world.run.table().expect("table");
            let row = table.get_mut("s1").expect("s1");
            row.mr = vec![merged.clone(), pr.clone()];
            row.head = vec![TIP.to_owned(), HEAD.to_owned()];
            world.run.save_table(&table).expect("table");
            super::super::reviewed_at(
                &world.run.step_dir("s1").expect("dir"),
                &format!("{TIP},{HEAD}"),
            );
            let lines = owner_lands(&world, &[&merged, &pr], &[TIP, HEAD]).expect("land");
            assert_eq!(
                lines.last().map(String::as_str),
                Some("merged s1"),
                "{kind:?} {lines:?}"
            );
            assert!(
                lines.contains(&format!("head {merged} {TIP} {MERGE}")),
                "{kind:?} {lines:?}"
            );
            let state = world.forge.state();
            assert_eq!(state.changes[&pr].state, ChangeState::Merged, "{kind:?}");
            assert!(
                !state
                    .calls
                    .iter()
                    .any(|call| call.starts_with("merge ") && call.contains(&merged)),
                "{kind:?} {:?}",
                state.calls
            );
            drop(state);
            let log = std::fs::read_to_string(world.run.dir.join("steps/s1/log.md")).expect("log");
            let lib = names.lib;
            assert!(
                log.contains(&format!(
                    " note: landing: takes the lock of {lib} as owner, asked "
                )),
                "{kind:?}\n{log}"
            );
        }
    }

    #[test]
    fn an_unmet_agreed_merge_after_blocks_at_the_start() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let (world, pr) = owners(kind, StepState::Review, &["s2:agreed"]);
            let lines = owner_lands(&world, &[&pr], &[HEAD]).expect("land");
            assert_eq!(
                lines.last().map(String::as_str),
                Some("blocked merge_after s2:agreed"),
                "{lines:?}"
            );
        }
    }
}
