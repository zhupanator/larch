//! The scheduler under protocol 2 (#9162) on both fake forges: a run from its
//! first draft to done with an `:agreed` pair and a skill step in two
//! projects, where `land` refuses a blocker moved back between `next` and
//! `land`; and what a drain counts. Then
//! `Parallel:` pacing (#9163): `draft`'s faults and warning, the saved lines
//! `start-run` writes and `next` reads, and a whole paced run.
#[cfg(test)]
mod scheduler_v2_tests {
    use super::super::{FakeWorkspace, World, block_on, check, lines, names};
    use crate::implement_epic_commands::{
        BriefArgs, DraftArgs, Outcome, ParallelArgs, SetArgs, StartRunArgs, StepArgs, StepOnlyArgs,
        WaitingAddArgs,
        checkpoint::{finish_epic, start_run},
        landing::{land, record_landing},
        pacing::parallel,
        steps::{self, HANDBACK_RECORDED},
    };
    use larch_core::implement_epic::{
        ci::Conclusion,
        draft::{PARALLEL_TSV, malformed_parallel, parallel_twice, render_parallel},
        forge::{ChangeState, ForgeKind},
        landing::{Change, FileChange, lock_line},
        ops::add,
        table::{STATE_COLUMNS, StepKind, StepState},
    };
    use larch_test_support::{BodyEdit, FakePipeline};
    use std::fmt::Write as _;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// A full commit SHA of one repeated digit: protocol 2 lands only full
    /// SHAs.
    fn sha(digit: char) -> String {
        std::iter::repeat_n(digit, 40).collect()
    }

    fn issue(kind: ForgeKind, project: &str, number: u32) -> String {
        let n = names(kind);
        let project = if project == "lib" { n.lib } else { n.app };
        format!("{project}#{number}")
    }

    fn pr(kind: ForgeKind, project: &str, number: u32) -> String {
        let n = names(kind);
        let project = if project == "lib" { n.lib } else { n.app };
        format!("{project}{}{number}", n.change)
    }

    /// A run of `protocol` drafted from `(step, kind, issue, blocked_by,
    /// note)` rows, each issue a child of the epic.
    fn world(kind: ForgeKind, rows: &[(&str, &str, String, &str, &str)]) -> World {
        let (world, drafted) = drafted(kind, "Plan.\n", rows);
        lines(drafted);
        world
    }

    /// A run of `protocol` whose epic's body is `body`, and its `draft` of
    /// the rows `world` takes.
    fn drafted(
        kind: ForgeKind,
        body: &str,
        rows: &[(&str, &str, String, &str, &str)],
    ) -> (World, Result<Outcome, String>) {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world.forge.add_project(n.app);
        world.forge.add_project(n.lib);
        world.forge.add_issue(n.epic, "[EPIC] Ship it", body);
        let mut text = STATE_COLUMNS.join("\t") + "\n";
        for (step, step_kind, reference, blocked, note) in rows {
            if reference != "-" {
                let body = if *step_kind == "reformat" {
                    "Format\n```reformat\nmake fmt\n```\n"
                } else {
                    "A leaf.\n"
                };
                world
                    .forge
                    .add_issue(reference, &format!("Leaf {step}"), body);
                world
                    .forge
                    .state()
                    .issues
                    .get_mut(reference)
                    .expect("child")
                    .parent = Some(n.epic.to_owned());
            }
            let _ = writeln!(
                text,
                "{step}\t{step_kind}\t{reference}\t{blocked}\t-\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t{note}"
            );
        }
        let file = world.run.dir.join("draft.tsv");
        std::fs::write(&file, text).expect("draft");
        let drafted = steps::draft(&DraftArgs {
            run: world.run.dir.clone(),
            file,
            blockers: None,
            no_skill_steps: false,
        });
        (world, drafted)
    }

    /// The scheduler's lines but those of the default branch's owed checks,
    /// which have tests of their own.
    fn next(world: &World) -> Vec<String> {
        let mut said = lines(steps::next(&world.run));
        said.retain(|line| !line.starts_with("post-merge "));
        said
    }

    fn op(world: &World, operation: &str, step: &str) -> Vec<String> {
        lines(steps::step(&StepArgs {
            run: world.run.dir.clone(),
            operation: operation.to_owned(),
            step: step.to_owned(),
            argument: None,
            answer: None,
        }))
    }

    fn set(world: &World, step: &str, field: &str) {
        lines(steps::set(&SetArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
            fields: vec![field.to_owned()],
            force: false,
        }));
    }

    /// Put `step` on the running list, as an agent's brief does.
    fn running(world: &World, step: &str) {
        let mut lists = world.run.lists().expect("lists");
        add(&mut lists.running, step);
        world.run.save_lists(&lists).expect("running");
    }

    /// A PR at `head` with green CI: on GitLab, the merge request's head
    /// pipeline.
    fn change(world: &World, step: &str, pr: &str, head: &str) {
        world.forge.add_change(pr, &format!("{step}-branch"), head);
        world.forge.state().diffs.insert(
            head.to_owned(),
            Change::from([(
                format!("{step}.rs"),
                FileChange {
                    added: vec![step.to_owned()],
                    removed: Vec::new(),
                },
            )]),
        );
        let (project, iid) = pr.rsplit_once(['#', '!']).expect("pr");
        if pr.contains('!') {
            world.forge.set_head_pipeline(
                pr,
                iid,
                FakePipeline {
                    change: pr.to_owned(),
                    project: project.to_owned(),
                    sha: Some(head.to_owned()),
                    git_ref: format!("refs/merge-requests/{iid}/head"),
                    ..FakePipeline::default()
                },
            );
        }
        world.forge.script_checks(
            project,
            head,
            vec![vec![check("test", Conclusion::Success)]],
        );
    }

    /// The owner's agreed hand-back, recorded.
    fn agreed(world: &World, step: &str, pr: &str, head: &str) {
        let dir = world.run.step_dir(step).expect("dir");
        let text = format!(
            "step: {step}\nverdict: agreed\nmr: {pr}\nhead: {head}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy a small change\nreviewers: review 1 codex cursor\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n"
        );
        super::super::reviewed_for(&dir, &text);
        std::fs::write(dir.join("handback.md"), text).expect("handback");
        let recorded = lines(steps::record(&StepOnlyArgs {
            run: world.run.dir.clone(),
            step: step.to_owned(),
        }));
        assert_eq!(recorded.last().map(String::as_str), Some("next agreed"));
    }

    fn land_output(world: &World, step: &str) -> Vec<String> {
        block_on(land(
            world.dyn_forge(),
            &world.pace,
            &world.run,
            &FakeWorkspace::default(),
            step,
        ))
        .expect("land")
    }

    /// Land `step` and record it, as the session does on a `land` line.
    fn land_step(world: &World, step: &str) {
        let output = land_output(world, step);
        let recorded = block_on(record_landing(
            world.dyn_forge(),
            &world.run,
            step,
            &output.join("\n"),
        ))
        .expect("record");
        assert_eq!(recorded[0], format!("step {step} merged"), "{output:?}");
    }

    /// Start, agree, land and close an issue step.
    fn finish(world: &World, step: &str, pr: &str, head: &str) {
        op(world, "start", step);
        running(world, step);
        change(world, step, pr, head);
        agreed(world, step, pr, head);
        assert_eq!(next(world), [format!("land {step}"), "go".to_owned()]);
        land_step(world, step);
        op(world, "close", step);
    }

    /// The skill step `k` merged its app and lib PRs: both merged on the
    /// forge, which protocol 2's `skill-record` reads, and in its hand-back.
    /// Returns the lines `skill-record` prints.
    fn skill_merged(world: &World, kind: ForgeKind) -> Vec<String> {
        let prs = [pr(kind, "app", 40), pr(kind, "lib", 41)];
        let mut expected = Vec::new();
        for pr in &prs {
            world.forge.add_change(pr, "release", &sha('e'));
            world
                .forge
                .state()
                .changes
                .get_mut(pr)
                .expect("change")
                .state = ChangeState::Merged;
            expected.push(format!("mr {pr} merged https://forge.test/{pr}"));
        }
        let dir = world.run.step_dir("k").expect("dir");
        std::fs::write(
            dir.join("handback.md"),
            format!(
                "step: k\nfinished: yes\nmerged: {}\nwaiting: none\nstopped: none\nissues: none\n",
                prs.join(",")
            ),
        )
        .expect("handback");
        expected.push("next close".to_owned());
        expected
    }

    fn state(world: &World, pr: &str) -> ChangeState {
        world.forge.state().changes.get(pr).expect("change").state
    }

    #[test]
    fn a_protocol_two_run_goes_from_its_draft_to_done() {
        for kind in KINDS {
            let world = world(
                kind,
                &[
                    ("s1", "issue", issue(kind, "app", 2), "-", "-"),
                    ("s2", "issue", issue(kind, "app", 3), "s1:agreed", "-"),
                    ("k", "skill", "-".to_owned(), "-", "skill: release"),
                    ("w", "issue", issue(kind, "app", 5), "k", "-"),
                    ("g", "issue", issue(kind, "lib", 6), "k", "-"),
                ],
            );
            assert_eq!(next(&world), ["start s1 issue", "start k skill", "go"]);
            for step in ["s1", "k"] {
                op(&world, "start", step);
                running(&world, step);
            }
            assert_eq!(next(&world), ["wait"]);

            // s2 starts, and lands, once s1 is agreed.
            let (pr1, pr2) = (pr(kind, "app", 11), pr(kind, "app", 12));
            change(&world, "s1", &pr1, &sha('a'));
            agreed(&world, "s1", &pr1, &sha('a'));
            assert!(
                world
                    .run
                    .dir
                    .join("steps/s1")
                    .join(HANDBACK_RECORDED)
                    .exists()
            );
            assert_eq!(next(&world), ["land s1", "start s2 issue", "go"]);
            op(&world, "start", "s2");
            running(&world, "s2");
            change(&world, "s2", &pr2, &sha('b'));
            agreed(&world, "s2", &pr2, &sha('b'));
            assert_eq!(next(&world), ["land s1", "land s2", "go"]);

            // The skill step merged its app PR; its lib PR is open.
            set(
                &world,
                "k",
                &format!("mr={},{}", pr(kind, "app", 40), pr(kind, "lib", 41)),
            );
            set(&world, "k", "head=merged,open");
            assert_eq!(next(&world), ["land s1", "land s2", "start w issue", "go"]);
            // Starting the skill step again forgets what it read.
            op(&world, "start", "k");
            let table = world.run.table().expect("table");
            let k = table.get("k").expect("k");
            assert!(k.head.is_empty(), "{:?}", k.head);
            assert_eq!(k.mr.len(), 2);
            assert_eq!(next(&world), ["land s1", "land s2", "go"]);
            set(&world, "k", "head=merged,open");

            // s1 moves back between `next` and `land`: s2's landing refuses.
            op(&world, "review", "s1");
            assert_eq!(land_output(&world, "s2"), ["blocked blocked_by s1:agreed"]);
            assert_eq!(state(&world, &pr2), ChangeState::Open, "nothing merged");
            assert!(!world.run.dir.join("steps/s2/landing.lock").exists());
            assert_eq!(next(&world), ["review s1", "start w issue", "go"]);
            running(&world, "s1");
            agreed(&world, "s1", &pr1, &sha('a'));
            assert_eq!(next(&world), ["land s1", "land s2", "start w issue", "go"]);
            land_step(&world, "s1");
            land_step(&world, "s2");
            assert_eq!(state(&world, &pr2), ChangeState::Merged);
            assert_eq!(
                next(&world),
                ["close s1", "close s2", "start w issue", "go"]
            );
            op(&world, "close", "s1");
            op(&world, "close", "s2");

            // w works in the app project, which the skill step finished; g
            // waits for the whole skill step.
            finish(&world, "w", &pr(kind, "app", 13), &sha('c'));
            assert_eq!(next(&world), ["wait"]);
            let expected = skill_merged(&world, kind);
            assert_eq!(
                lines(steps::skill_record(&StepOnlyArgs {
                    run: world.run.dir.clone(),
                    step: "k".to_owned(),
                })),
                expected
            );
            assert_eq!(next(&world), ["close k", "start g issue", "go"]);
            op(&world, "close", "k");
            op(&world, "start", "g");
            running(&world, "g");
            let pr_g = pr(kind, "lib", 14);
            change(&world, "g", &pr_g, &sha('d'));
            agreed(&world, "g", &pr_g, &sha('d'));
            land_step(&world, "g");
            assert_eq!(next(&world), ["close g", "go"]);
            op(&world, "close", "g");
            assert_eq!(next(&world), ["done"], "{kind:?}");
        }
    }

    fn brief(world: &World, step: &str) -> Vec<String> {
        let template = world.run.dir.join("owner.md");
        std::fs::write(&template, "Own {{step}}.\n").expect("template");
        lines(steps::brief_at(
            &BriefArgs {
                run: world.run.dir.clone(),
                step: step.to_owned(),
                work: None,
                role: "owner".to_owned(),
                template,
                why: Some("more".to_owned()),
                number: None,
                context_file: None,
                findings_file: None,
                values: Vec::new(),
                size: None,
                reviewer: None,
            },
            Some("/tmp/larch"),
        ))
    }

    #[test]
    fn a_drain_counts_only_work_that_must_hand_back() {
        for kind in KINDS {
            let world = world(
                kind,
                &[
                    ("a", "issue", issue(kind, "app", 2), "-", "-"),
                    ("b", "issue", issue(kind, "app", 3), "-", "-"),
                    ("c", "reformat", issue(kind, "app", 4), "-", "-"),
                ],
            );
            for step in ["a", "b", "c"] {
                op(&world, "start", step);
                running(&world, step);
            }
            let approval = pr(kind, "app", 9);
            lines(steps::waiting_add(&WaitingAddArgs {
                wall: None,
                run: world.run.dir.clone(),
                kind: "approval".to_owned(),
                reference: approval,
                holds: "b".to_owned(),
                why: "review".to_owned(),
                lift: None,
            }));
            world.run.write("draining", "t\t1\n").expect("draining");
            let lock = world.run.step_dir("c").expect("dir").join("script.lock");
            let epic = names(kind).epic;
            std::fs::write(&lock, lock_line(999_999_999, "c", epic)).expect("dead");
            let drain = |world: &World| next(world).last().cloned().expect("verdict");
            assert_eq!(drain(&world), "drain 1");
            std::fs::write(&lock, lock_line(std::process::id(), "c", epic)).expect("alive");
            assert_eq!(drain(&world), "drain 2");

            // a's hand-back is recorded and the session keeps its slot: a
            // waits for no hand-back until its successor's brief.
            let pr_a = pr(kind, "app", 11);
            let head_a = sha('a');
            change(&world, "a", &pr_a, &head_a);
            let dir = world.run.step_dir("a").expect("dir");
            std::fs::write(
                dir.join("handback.md"),
                format!(
                    "step: a\nverdict: more\nmr: {pr_a}\nhead: {head_a}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: -\nother: -\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: first review\nleft: none\n"
                ),
            )
            .expect("handback");
            lines(steps::record(&StepOnlyArgs {
                run: world.run.dir.clone(),
                step: "a".to_owned(),
            }));
            running(&world, "a");
            assert_eq!(drain(&world), "drain 1");
            brief(&world, "a");
            assert!(!dir.join(HANDBACK_RECORDED).exists());
            assert_eq!(drain(&world), "drain 2");
        }
    }

    // ---- Pacing (#9163) -----------------------------------------------------

    /// The epic's `Parallel:` line capping its app project at `n`.
    fn cap_app(kind: ForgeKind, n: usize) -> String {
        format!("Plan.\n\n- **Parallel:** `{}` {n}.\n", names(kind).app)
    }

    /// The app project's issue steps `doing`, `review` or `agreed`.
    fn paced_app(world: &World, kind: ForgeKind) -> usize {
        let app = format!("{}#", names(kind).app);
        let table = world.run.table().expect("table");
        table
            .steps
            .iter()
            .filter(|step| {
                step.kind == StepKind::Issue
                    && step
                        .issue
                        .as_deref()
                        .is_some_and(|issue| issue.starts_with(&app))
                    && matches!(
                        step.state,
                        StepState::Doing | StepState::Review | StepState::Agreed
                    )
            })
            .count()
    }

    fn drafted_lines(drafted: Result<Outcome, String>) -> (u8, Vec<String>) {
        let outcome = drafted.expect("draft");
        (outcome.code, outcome.lines)
    }

    #[test]
    fn draft_checks_parallel_lines() {
        for kind in KINDS {
            let n = names(kind);
            let rows = [("a", "issue", issue(kind, "app", 2), "-", "-")];
            let body = format!(
                "Plan.\nParallel: {app} 1\n- Parallel: {app} 2\nParallel: {app} 1*2\n",
                app = n.app
            );
            let (world, out) = drafted(kind, &body, &rows);
            assert_eq!(
                drafted_lines(out),
                (
                    1,
                    vec![
                        format!("fault {} given twice", n.app),
                        format!(
                            "fault {}",
                            malformed_parallel(&format!("Parallel: {} 1*2", n.app))
                        ),
                    ]
                )
            );
            assert!(!world.run.exists(PARALLEL_TSV));
            drop(world);

            let body = format!("Plan.\nParallel: {} 1\n", n.lib);
            let (world, out) = drafted(kind, &body, &rows);
            assert_eq!(
                drafted_lines(out),
                (
                    0,
                    vec![
                        format!(
                            "warning parallel: {} is the project of no issue or reformat step of the draft, so its line caps nothing until a step has an issue there",
                            n.lib
                        ),
                        "longest-chain 1 of 1: a".to_owned(),
                        "can-start 1".to_owned(),
                        "layers 1".to_owned(),
                        "draft 1 1".to_owned(),
                    ]
                )
            );
            assert_eq!(world.run.read(PARALLEL_TSV), format!("{}\t1\n", n.lib));
        }
    }

    #[test]
    fn start_run_saves_the_lines_and_next_reads_them_mid_run() {
        for kind in KINDS {
            let n = names(kind);
            let rows = [
                ("w1", "issue", issue(kind, "app", 2), "-", "-"),
                ("w2", "issue", issue(kind, "app", 3), "-", "-"),
                ("w3", "issue", issue(kind, "app", 4), "-", "-"),
            ];
            let world = world(kind, &rows);
            assert_eq!(
                next(&world),
                ["start w1 issue", "start w2 issue", "start w3 issue", "go"]
            );

            // The body is edited mid-run; the next session's start saves it.
            let edited = format!(
                "Plan.\nParallel: {app} 3\n* Parallel: {app} 1\nParallel: {lib} 1*2\n",
                app = n.app,
                lib = n.lib
            );
            world
                .forge
                .state()
                .issues
                .get_mut(n.epic)
                .expect("epic")
                .body = edited;
            world.claude_session("5c1e2d3f");
            let started = lines(start_run(&StartRunArgs {
                scratch: world.scratch().join("second"),
                epic: n.epic.to_owned(),
                session: 2,
                protocol: 2,
                transcript: None,
                session_id: None,
                loop_dir: None,
                limit: None,
            }));
            let dir = std::path::PathBuf::from(started[0].strip_prefix("run ").expect("run"));
            let saved = std::fs::read_to_string(dir.join(PARALLEL_TSV)).expect("saved");
            assert_eq!(
                saved,
                format!(
                    "{app}\t3\n{app}\t1\nParallel: {lib} 1*2\n",
                    app = n.app,
                    lib = n.lib
                )
            );

            // `next` caps at the smaller number and never stops on a line.
            world.run.write(PARALLEL_TSV, &saved).expect("saved");
            assert_eq!(next(&world), ["start w1 issue", "go"]);
            assert_eq!(
                steps::parallel_caps(&world.run).1,
                [
                    format!("next: warning: {}", parallel_twice(n.app)),
                    format!(
                        "next: warning: {}",
                        malformed_parallel(&format!("Parallel: {} 1*2", n.lib))
                    ),
                ]
            );
            let malformed = format!("Parallel: {} 1*2", n.app);
            world
                .run
                .write(PARALLEL_TSV, &format!("{malformed}\n"))
                .expect("malformed");
            assert_eq!(
                next(&world),
                ["start w1 issue", "start w2 issue", "start w3 issue", "go"]
            );
            assert_eq!(
                steps::parallel_caps(&world.run).1,
                [format!("next: warning: {}", malformed_parallel(&malformed))]
            );
        }
    }

    /// Bug 2 of #10081: a changed limit holds for the next pass and for the
    /// next session, stops nothing, and a write at the same time stays.
    #[test]
    fn a_limit_changed_mid_run_holds_from_the_next_pass() {
        for kind in KINDS {
            let n = names(kind);
            let rows = [
                ("w1", "issue", issue(kind, "app", 2), "-", "-"),
                ("w2", "issue", issue(kind, "app", 3), "-", "-"),
                ("w3", "issue", issue(kind, "app", 4), "-", "-"),
                ("w4", "issue", issue(kind, "app", 5), "-", "-"),
            ];
            let (world, out) = drafted(kind, &cap_app(kind, 2), &rows);
            lines(out);
            let change = |to: usize| {
                lines(parallel(&ParallelArgs {
                    run: world.run.dir.clone(),
                    project: n.app.to_owned(),
                    n: to,
                }))
            };
            let body = || world.forge.state().issues[n.epic].body.clone();
            assert_eq!(next(&world), ["start w1 issue", "start w2 issue", "go"]);
            for step in ["w1", "w2"] {
                op(&world, "start", step);
                running(&world, step);
            }

            // Lowered below what is under way, while another writer adds a
            // line to the description.
            world
                .forge
                .state()
                .body_edits
                .push_back(BodyEdit::Append("a checkpoint's line\n".to_owned()));
            assert_eq!(change(1), [format!("parallel\twritten\t{}\t1", n.app)]);
            assert_eq!(
                body(),
                format!("Plan.\n\n- Parallel: {} 1\na checkpoint's line\n", n.app)
            );
            assert_eq!(render_parallel(&body()), world.run.read(PARALLEL_TSV));
            assert_eq!(paced_app(&world, kind), 2);
            assert_eq!(next(&world), ["wait"]);

            // Raised: room for one more. The same again writes nothing, and
            // saves the run's lines where they were lost.
            change(3);
            assert_eq!(next(&world), ["start w3 issue", "go"]);
            world.run.write(PARALLEL_TSV, "").expect("lost");
            assert_eq!(change(3), [format!("parallel\tthere\t{}\t3", n.app)]);
            assert_eq!(next(&world), ["start w3 issue", "go"]);

            let before = body();
            let refused = parallel(&ParallelArgs {
                run: world.run.dir.clone(),
                project: n.app.to_owned(),
                n: 0,
            });
            assert_eq!(
                refused,
                Err(malformed_parallel(&format!("Parallel: {} 0", n.app)))
            );
            assert_eq!(body(), before);
        }
    }

    /// `draft --blockers` on the world of `rows`, whose state file it takes
    /// again.
    fn draft_again(world: &World, blockers: &str) -> (u8, Vec<String>) {
        let file = world.run.dir.join("blockers.tsv");
        std::fs::write(&file, blockers).expect("blockers");
        let mut out = steps::draft(&DraftArgs {
            run: world.run.dir.clone(),
            file: world.run.dir.join("draft.tsv"),
            blockers: Some(file),
            no_skill_steps: false,
        })
        .expect("draft");
        out.lines.retain(|line| !line.starts_with("warning "));
        (out.code, out.lines)
    }

    /// #10466: the draft's figures, and its blockers' sources and links.
    #[test]
    fn a_draft_prints_its_figures_and_keeps_stated_and_linked_blockers() {
        for kind in KINDS {
            let names: Vec<String> = (1..=17).map(|n| format!("s{n}")).collect();
            let blocked: Vec<&str> = (1..=17)
                .map(|n| match n {
                    2..=10 => names[n - 2].as_str(),
                    12 | 13 => "s11",
                    14 => "s12,s13",
                    _ => "-",
                })
                .collect();
            let rows: Vec<_> = (0..17)
                .map(|n| {
                    let number = u32::try_from(n).expect("small") + 2;
                    let issue = issue(kind, "app", number);
                    (names[n].as_str(), "issue", issue, blocked[n], "-")
                })
                .collect();
            let (world, out) = drafted(kind, "Plan.\n", &rows);
            lines(out);
            let (code, said) = draft_again(
                &world,
                "s2\ts1\tstated\t-\ns3\ts2\tinferred\tits type\ns15\ts1\tdropped\tno shared code\n",
            );
            assert_eq!(code, 0, "{said:?}");
            assert_eq!(
                said[..3],
                [
                    "longest-chain 10 of 17: s1 > s2 > s3 > s4 > s5 > s6 > s7 > s8 > s9 > s10",
                    "can-start 5",
                    "layers 5 3 2 1 1 1 1 1 1 1",
                ]
            );
            assert!(said[3].starts_with("hint "), "{said:?}");
            assert_eq!(
                said[4],
                "changed s15 needs nothing of s1, and doesn't wait for it to start: no shared code"
            );
            assert_eq!(said[5], "no-reason s2 waits for s1 (stated)");
            assert!(!said.iter().any(|line| line.contains("s3 waits for s2")));
            assert!(said.last().expect("last").starts_with("draft 17 "));
            let log = world.run.read("log.md");
            assert!(
                log.contains("note: plan: changed s15 needs nothing of s1"),
                "{log}"
            );
            assert_eq!(log.matches("plan: can-start 5").count(), 1, "{log}");

            // A link that the draft lost, and a stated blocker it lost.
            let on = issue(kind, "app", 16);
            let from = issue(kind, "app", 2);
            let mut state = world.forge.state();
            state.issues.get_mut(&on).expect("s15").blocked_by = vec![from.clone()];
            drop(state);
            let (code, said) = draft_again(&world, "s16\ts1\tstated\t-\n");
            assert_eq!(code, 1);
            assert_eq!(
                said,
                [
                    "fault blockers: step `s16`: its blocked_by must keep `s1`".to_owned(),
                    format!(
                        "fault step `s15`: {on} is blocked by {from} on the forge, so its blocked_by names `s1`"
                    ),
                ]
            );

            // A draft that turns a link round: s2 waits for s1, not s1 for s2.
            let next = issue(kind, "app", 3);
            let mut state = world.forge.state();
            state.issues.get_mut(&on).expect("s15").blocked_by.clear();
            state.issues.get_mut(&from).expect("s1").blocked_by = vec![next.clone()];
            drop(state);
            assert_eq!(
                draft_again(&world, "").1,
                [format!(
                    "fault step `s1`: {from} is blocked by {next} on the forge, so its blocked_by names `s2`"
                )]
            );
        }
    }

    /// #10466: an issue split around the one that blocks it keeps the link.
    #[test]
    fn a_draft_takes_an_issue_split_around_its_blocker() {
        for kind in KINDS {
            let (one, two) = (issue(kind, "app", 2), issue(kind, "app", 3));
            for (wait, rows) in [("a", ""), ("a:agreed", "b2\ta:agreed\tstated\tits form\n")] {
                let world = world(
                    kind,
                    &[
                        ("b1", "issue", two.clone(), "-", "-"),
                        ("a", "issue", one.clone(), "b1", "-"),
                        ("b2", "issue", two.clone(), wait, "-"),
                    ],
                );
                let mut state = world.forge.state();
                state.issues.get_mut(&two).expect("two").blocked_by = vec![one.clone()];
                drop(state);
                let (code, said) = draft_again(&world, rows);
                assert_eq!(code, 0, "{said:?}");
            }
        }
    }

    /// #10466: `merge_after` holds no start.
    #[test]
    fn an_order_holds_the_merge_and_never_the_start() {
        for kind in KINDS {
            let rows = [
                ("a", "issue", issue(kind, "app", 2), "-", "-"),
                ("b", "issue", issue(kind, "app", 3), "-", "-"),
                ("c", "issue", issue(kind, "app", 4), "a", "-"),
            ];
            let world = world(kind, &rows);
            set(&world, "b", "merge_after=a");
            assert_eq!(next(&world), ["start a issue", "start b issue", "go"]);
        }
    }

    /// #10466: what a `Parallel:` line alone holds back is noted when it
    /// changes, and its time ends the epic's summary.
    #[test]
    fn the_time_a_parallel_line_held_steps_back_is_in_the_summary() {
        for kind in KINDS {
            let n = names(kind);
            let rows = [
                ("w1", "issue", issue(kind, "app", 2), "-", "-"),
                ("w2", "issue", issue(kind, "app", 3), "-", "-"),
                ("w3", "issue", issue(kind, "app", 4), "w2", "-"),
            ];
            let (world, out) = drafted(kind, &cap_app(kind, 1), &rows);
            lines(out);
            next(&world);
            next(&world);
            let held = format!("note: parallel {} holds w2", n.app);
            let log = world.run.read("log.md");
            assert_eq!(log.matches(&held).count(), 1, "{log}");
            let done = |count: usize| {
                let mut table = world.run.table().expect("table");
                for step in table.steps.iter_mut().take(count) {
                    step.state = StepState::Done;
                }
                world.run.save_table(&table).expect("save");
            };
            done(1);
            next(&world);
            let log = world.run.read("log.md");
            assert!(
                log.contains(&format!("parallel {} holds none", n.app)),
                "{log}"
            );

            // Two hours of it, then every step done.
            let at = |time: &str, holds: &str| {
                let text = format!("parallel {} holds {holds}", n.app);
                larch_core::implement_epic::timeline::line(time, "note", &text) + "\n"
            };
            let log = at("2026-01-01T00:00:00Z", "w2") + &at("2026-01-01T02:05:00Z", "none");
            world.run.write("log.md", &log).expect("log");
            done(3);
            for number in 2..=4 {
                let reference = issue(kind, "app", number);
                let mut state = world.forge.state();
                state.issues.get_mut(&reference).expect("child").open = false;
            }
            let out =
                block_on(finish_epic(world.dyn_forge(), &world.run, "Shipped.")).expect("finish");
            assert_eq!(out.code, 0, "{:?}", out.lines);
            let line = format!(
                "The line `Parallel: {}` held ready steps back for 2 h 5 min.",
                n.app
            );
            let summary = world.run.read("summary.md");
            assert!(summary.contains(&line), "{summary}");
        }
    }

    #[test]
    fn a_paced_run_keeps_one_app_step_under_way_but_a_lent_one() {
        for kind in KINDS {
            let rows = [
                ("a", "issue", issue(kind, "app", 2), "-", "-"),
                ("b", "issue", issue(kind, "app", 3), "a", "-"),
                ("c", "issue", issue(kind, "app", 4), "-", "-"),
                ("u", "issue", issue(kind, "app", 5), "-", "-"),
            ];
            let (world, out) = drafted(kind, &cap_app(kind, 1), &rows);
            lines(out);
            set(&world, "b", "merge_after=c");
            let step = |world: &World, expected: &[&str], under: usize| {
                assert_eq!(next(world), expected, "{kind:?}");
                assert_eq!(paced_app(world, kind), under, "{kind:?} {expected:?}");
            };

            step(&world, &["start a issue", "go"], 0);
            finish(&world, "a", &pr(kind, "app", 11), &sha('a'));
            step(&world, &["start b issue", "go"], 0);
            op(&world, "start", "b");
            running(&world, "b");
            step(&world, &["wait"], 1);
            change(&world, "b", &pr(kind, "app", 12), &sha('b'));
            agreed(&world, "b", &pr(kind, "app", 12), &sha('b'));

            // b waits on c to land: c starts on b's place, u doesn't.
            step(&world, &["start c issue", "go"], 1);
            op(&world, "start", "c");
            running(&world, "c");
            step(&world, &["wait"], 2);
            change(&world, "c", &pr(kind, "app", 13), &sha('c'));
            agreed(&world, "c", &pr(kind, "app", 13), &sha('c'));
            step(&world, &["land c", "go"], 2);
            land_step(&world, "c");
            step(&world, &["land b", "close c", "go"], 1);
            op(&world, "close", "c");
            land_step(&world, "b");
            step(&world, &["close b", "start u issue", "go"], 0);
            op(&world, "close", "b");
            finish(&world, "u", &pr(kind, "app", 14), &sha('d'));
            step(&world, &["done"], 0);
        }
    }
}
