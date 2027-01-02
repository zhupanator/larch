//! `lift-carry` (#9202) in scratch repositories, on both fake forges, each PR a
//! fork PR read through its target's head ref. What `git` makes of each merge and
//! range is recorded in `test_data/git-answers/lift_carry.json`.
#[cfg(test)]
pub(super) mod lift_carry_tests {
    use super::super::{
        World, block_on,
        evidence_gate::evidence_gate_tests::reviewed_clean,
        in_turn, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names,
        phases::phases_tests,
    };
    use crate::implement_epic_commands::{
        Run, Verb, WaitingAddArgs, authorizing,
        lift_carry::{Bare, LiftCarryArgs, lift_carry},
        programs::set_test_programs,
        steps::waiting_add,
    };
    use clap::Parser;
    use larch_core::implement_epic::{
        forge::ForgeKind,
        identity::{ObjectSource, Target},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::{RecordedGit, RunFolder, git, prepared, recorded_merge};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };

    const GROUP: &str = "lift_carry";

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    #[derive(Parser)]
    struct CarryCli {
        #[command(flatten)]
        args: LiftCarryArgs,
    }

    fn commit(root: &Path, files: &[(&str, &str)], message: &str) -> String {
        for (name, text) in files {
            fs::write(root.join(name), text).expect("write");
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", message]);
        git(root, &["rev-parse", "HEAD"])
    }

    /// A work repository and the target project's bare repository the
    /// forge serves.
    pub(in super::super) struct Repos {
        _dir: RunFolder,
        pub(in super::super) work: PathBuf,
        pub(in super::super) served: PathBuf,
        /// The PR's commit, the head the lift was given at.
        pub(in super::super) from: String,
    }

    const LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";

    /// `main` with `f` and `g`; the PR branch `topic` edits `f`'s first line;
    /// `main` then edits `g`.
    pub(in super::super) fn repos() -> Repos {
        set_test_programs(Arc::new(RecordedGit::new(GROUP)));
        let (dir, from) = prepared("repos", build);
        Repos {
            work: dir.path().join("work"),
            served: dir.path().join("served.git"),
            _dir: dir,
            from,
        }
    }

    /// Fill `root` for [`repos`]: the PR's commit.
    fn build(root: &Path) -> String {
        let work = root.join("work");
        let served = root.join("served.git");
        fs::create_dir(&work).expect("work");
        git(&work, &["init", "-q", "-b", "main"]);
        commit(&work, &[("f", LINES), ("g", LINES)], "base");
        git(&work, &["checkout", "-q", "-b", "topic"]);
        let from = commit(&work, &[("f", &LINES.replace("one", "ONE"))], "pr");
        git(&work, &["checkout", "-q", "main"]);
        commit(&work, &[("g", &LINES.replace("eight", "EIGHT"))], "target");
        git(&work, &["checkout", "-q", "topic"]);
        git(root, &["init", "-q", "--bare", "served.git"]);
        git(
            &served,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        from
    }

    fn head_ref(kind: ForgeKind) -> &'static str {
        match kind {
            ForgeKind::GitHub => "refs/pull/5/head",
            ForgeKind::GitLab => "refs/merge-requests/5/head",
        }
    }

    /// Push `main` and the PR's head `head` (to its target's head ref, as a
    /// fork PR's head is there), and serve the target on the forge.
    fn serve(world: &World, kind: ForgeKind, repos: &Repos, head: &str) -> String {
        let served = repos.served.display().to_string();
        git(
            &repos.work,
            &["push", "-q", "-f", &served, "main:refs/heads/main"],
        );
        git(
            &repos.work,
            &[
                "push",
                "-q",
                "-f",
                &served,
                &format!("{head}:{}", head_ref(kind)),
            ],
        );
        let n = names(kind);
        let pr = format!("{}{}5", n.app, n.change);
        world.forge.add_project(n.app);
        world
            .forge
            .state()
            .settings
            .get_mut(n.app)
            .expect("project")
            .clone_url = served;
        world.forge.add_change(&pr, "topic", head);
        world
            .forge
            .state()
            .changes
            .get_mut(&pr)
            .expect("change")
            .source_project = Some("fork/app".to_owned());
        pr
    }

    fn carry(run: &Path, pr: &str, from: &str, to: &str) -> Vec<String> {
        lines(carried(run, pr, from, to))
    }

    fn carried(run: &Path, pr: &str, from: &str, to: &str) -> Verb {
        let cli = CarryCli::try_parse_from([
            "lift-carry",
            "--run",
            &run.display().to_string(),
            "--step",
            "s1",
            "--pr",
            pr,
            "--from",
            from,
            "--to",
            to,
        ])
        .expect("arguments");
        lift_carry(&cli.args)
    }

    fn record(run: &Path) -> String {
        fs::read_to_string(run.join("steps/s1/carry-1.txt")).unwrap_or_default()
    }

    /// Merge `main` into `topic` and give the merge.
    pub(in super::super) fn merge_main(work: &Path) -> String {
        git(work, &["merge", "-q", "--no-edit", "main"]);
        git(work, &["rev-parse", "HEAD"])
    }

    fn after_check(run: &Path, to: &str, blocking: bool, exhausted: bool) {
        let dir = run.join("steps/s1");
        fs::create_dir_all(&dir).expect("step");
        fs::write(dir.join("after-3.md"), "after: 2\n").expect("after");
        let mut findings = format!("heads: {to}\nafter: 2\nsettled: 1\nlater: -\n");
        if blocking {
            findings.push_str("## 1. blocking: a conflict with main\nraised by: codex\nstill\n");
        }
        fs::write(dir.join("findings-3.md"), findings).expect("findings");
        if exhausted {
            fs::write(dir.join("exhausted-3.md"), "exhausted: 2\n").expect("exhausted");
        }
    }

    /// Acceptance 5 and 6: a clean merge of the target carries, on both
    /// forges, for a fork PR, with the record written.
    #[test]
    fn a_clean_merge_of_the_target_carries() {
        for kind in KINDS {
            let world = World::new(kind, names(kind).epic);
            let repos = repos();
            let to = merge_main(&repos.work);
            let pr = serve(&world, kind, &repos, &to);
            let line = format!("carry {pr} {} {to}: carried", repos.from);
            assert_eq!(
                carry(&world.run.dir, &pr, &repos.from, &to),
                std::slice::from_ref(&line)
            );
            let written = record(&world.run.dir);
            assert!(written.starts_with(&format!("{line}\n")), "{written}");
            assert!(written.contains(" = "), "{written}");
        }
    }

    /// Acceptance 5: a merge whose second parent is not in the target's
    /// history does not carry.
    #[test]
    fn a_merge_of_another_branch_does_not_carry() {
        for kind in KINDS {
            let world = World::new(kind, names(kind).epic);
            let repos = repos();
            // A merge the target never had, of commits it has: the PR's
            // own commits stay as they were.
            git(&repos.work, &["checkout", "-q", "-b", "side", "main~1"]);
            git(
                &repos.work,
                &["merge", "-q", "--no-ff", "-s", "ours", "--no-edit", "main"],
            );
            git(&repos.work, &["checkout", "-q", "topic"]);
            git(
                &repos.work,
                &["merge", "-q", "--no-ff", "--no-edit", "side"],
            );
            let to = git(&repos.work, &["rev-parse", "HEAD"]);
            let pr = serve(&world, kind, &repos, &to);
            let printed = carry(&world.run.dir, &pr, &repos.from, &to);
            assert!(printed[0].contains(": not carried: "), "{printed:?}");
            assert!(
                printed[0].contains("not in the target's history"),
                "{printed:?}"
            );
            assert!(record(&world.run.dir).starts_with(&printed[0]));
        }
    }

    /// Acceptance 5: a merge whose tree edits a path its merge left
    /// unconflicted does not carry.
    #[test]
    fn an_edit_outside_the_conflicted_paths_does_not_carry() {
        for kind in KINDS {
            let world = World::new(kind, names(kind).epic);
            let repos = repos();
            git(&repos.work, &["merge", "-q", "--no-commit", "main"]);
            fs::write(repos.work.join("g"), "slipped in\n").expect("edit");
            git(&repos.work, &["add", "-A"]);
            git(&repos.work, &["commit", "-q", "--no-edit"]);
            let to = git(&repos.work, &["rev-parse", "HEAD"]);
            let pr = serve(&world, kind, &repos, &to);
            let printed = carry(&world.run.dir, &pr, &repos.from, &to);
            assert!(
                printed[0].ends_with(&format!(
                    ": not carried: the merge {to} changes g, which its merge left unconflicted"
                )),
                "{printed:?}"
            );
            assert!(record(&world.run.dir).starts_with(&printed[0]));
        }
    }

    /// #10403: the folder of a conflict is no other change, but a file beside it is.
    #[test]
    fn a_conflict_in_a_subfolder_carries_unless_another_file_changes() {
        for (kind, beside) in in_turn([None, Some("src/b.rs"), Some("src/new.rs")]) {
            let world = World::new(kind, names(kind).epic);
            let mut repos = repos();
            let work = &repos.work;
            let sources = |first: &str| LINES.replace("one", first);
            fs::create_dir(work.join("src")).expect("folder");
            let both = [("src/a.rs", LINES), ("src/b.rs", LINES)];
            git(work, &["checkout", "-q", "main"]);
            commit(work, &both, "sources");
            git(work, &["checkout", "-q", "topic"]);
            merge_main(work);
            repos.from = commit(work, &[("src/a.rs", &sources("ONE"))], "pr source");
            git(work, &["checkout", "-q", "main"]);
            commit(work, &[("src/a.rs", &sources("uno"))], "clash");
            git(work, &["checkout", "-q", "topic"]);
            let merged = recorded_merge(GROUP, work, &["merge", "-q", "--no-edit", "main"]);
            assert!(!merged, "no conflict");
            fs::write(work.join("src/a.rs"), sources("ONE\nuno")).expect("resolve");
            if let Some(beside) = beside {
                fs::write(work.join(beside), "slipped in\n").expect("edit");
            }
            git(work, &["add", "-A"]);
            git(work, &["commit", "-q", "--no-edit"]);
            let to = git(work, &["rev-parse", "HEAD"]);
            let pr = serve(&world, kind, &repos, &to);
            after_check(&world.run.dir, &to, false, false);
            let printed = carry(&world.run.dir, &pr, &repos.from, &to);
            let want = beside.map_or_else(
                || ": carried".to_owned(),
                |beside| {
                    format!(
                        ": not carried: the merge {to} changes {beside}, which its merge left unconflicted"
                    )
                },
            );
            assert!(printed[0].ends_with(&want), "{printed:?}");
        }
    }

    /// Rule 1 with 9 or more PR commits, where `git range-diff` pads every
    /// pair line: a commit added on top of a clean merge of the target does
    /// not carry, even with a clean check after agreement at the new head.
    #[test]
    fn an_added_commit_does_not_carry_past_nine_pr_commits() {
        for kind in KINDS {
            let world = World::new(kind, names(kind).epic);
            let mut repos = repos();
            for i in 2..=9 {
                commit(
                    &repos.work,
                    &[(&format!("h{i}"), LINES)],
                    &format!("pr {i}"),
                );
            }
            repos.from = git(&repos.work, &["rev-parse", "HEAD"]);
            merge_main(&repos.work);
            let to = commit(&repos.work, &[("h10", LINES)], "extra");
            let pr = serve(&world, kind, &repos, &to);
            after_check(&world.run.dir, &to, false, false);
            let printed = carry(&world.run.dir, &pr, &repos.from, &to);
            assert!(
                printed[0].contains(": not carried: the PR's own commits changed"),
                "{printed:?}"
            );
            let written = record(&world.run.dir);
            assert!(written.contains(" > 10:  "), "{written}");
        }
    }

    /// A conflict on `f` resolved with both lines: its resolution changes
    /// the agreed change, so only the check after agreement can carry it.
    fn conflicted(kind: ForgeKind) -> (World, Repos, String, String) {
        let world = World::new(kind, names(kind).epic);
        let repos = repos();
        git(&repos.work, &["checkout", "-q", "main"]);
        commit(&repos.work, &[("f", &LINES.replace("one", "uno"))], "clash");
        git(&repos.work, &["checkout", "-q", "topic"]);
        let merged = recorded_merge(GROUP, &repos.work, &["merge", "-q", "--no-edit", "main"]);
        assert!(!merged, "no conflict");
        fs::write(repos.work.join("f"), LINES.replace("one", "ONE\nuno")).expect("resolve");
        git(&repos.work, &["add", "-A"]);
        git(&repos.work, &["commit", "-q", "--no-edit"]);
        let to = git(&repos.work, &["rev-parse", "HEAD"]);
        let pr = serve(&world, kind, &repos, &to);
        (world, repos, to, pr)
    }

    /// Acceptance 5: a missing, blocking or exhausted check after agreement
    /// does not carry; a clean one does.
    #[test]
    fn a_conflict_round_carries_only_on_a_clean_check() {
        for (kind, (blocking, exhausted, written)) in in_turn([
            (None, false, "no check after agreement completed at"),
            (Some(true), false, "left a blocking finding open"),
            (Some(false), true, "the check after agreement was not made"),
            (Some(false), false, ""),
        ]) {
            let (world, repos, to, pr) = conflicted(kind);
            if let Some(blocking) = blocking {
                after_check(&world.run.dir, &to, blocking, exhausted);
            }
            let printed = carry(&world.run.dir, &pr, &repos.from, &to);
            if written.is_empty() {
                assert!(printed[0].ends_with(": carried"), "{printed:?}");
            } else {
                assert!(
                    printed[0].contains(": not carried: "),
                    "{written}: {printed:?}"
                );
                assert!(printed[0].contains(written), "{written}: {printed:?}");
            }
        }
    }

    /// #10476: a review of protocol 3 writes none of those files. Its own record says what
    /// its reviewers read, and that nothing serious is open.
    #[test]
    fn under_protocol_three_the_record_of_the_review_carries_a_lift() {
        for (kind, is_read) in in_turn([true, false]) {
            let (world, repos, to, pr) = conflicted(kind);
            let dir = world.run.step_dir("s1").expect("dir");
            fs::create_dir_all(&dir).expect("folder");
            phases_tests::larch_runs(3);
            fs::write(world.run.path("protocol"), "3\n").expect("protocol");
            // Nobody knows yet what a review that hasn't ended comes to, and nothing is
            // kept that would say no later.
            let why = carried(&world.run.dir, &pr, &repos.from, &to).expect_err("no review");
            assert!(why.to_string().contains("nobody has reviewed it"), "{why}");
            assert!(!dir.join("carry-1.txt").exists());
            let read = if is_read { &to } else { &repos.from };
            reviewed_clean(&world, "s1", &[(&pr, read)]);
            let printed = carry(&world.run.dir, &pr, &repos.from, &to);
            if is_read {
                assert!(printed[0].ends_with(": carried"), "{printed:?}");
            } else {
                let why = format!(": not carried: no reviewer of the step has read {to}");
                assert!(printed[0].ends_with(&why), "{printed:?}");
            }
        }
    }

    /// A review of protocol 3 can read the same head in a later round, so its "no" isn't
    /// kept for it.
    #[test]
    fn a_later_round_of_the_review_carries_a_lift_that_an_earlier_one_did_not() {
        for kind in KINDS {
            let (world, repos, to, pr) = conflicted(kind);
            reviewed_clean(&world, "s1", &[(&pr, &to)]);
            let from = &repos.from;
            let dir = world.run.step_dir("s1").expect("dir");
            let no = format!("carry {pr} {from} {to}: not carried: no reviewer has read it\n");
            fs::write(dir.join("carry-1.txt"), no).expect("record");
            let step = Step::new("s1", StepKind::Issue, None);
            let forge = world.dyn_forge();
            let now = block_on(authorizing::carried(
                forge, &world.run, &step, &pr, from, &to,
            ));
            assert!(now.is_ok());
            assert!(dir.join("carry-2.txt").exists());
        }
    }

    /// Acceptance 5: a reworded PR commit does not carry, and the fresh
    /// question bound to the new head names the record.
    #[test]
    fn a_reworded_commit_does_not_carry_and_the_new_question_names_it() {
        for kind in KINDS {
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = looped.run(1, &id);
            let repos = repos();
            git(
                &repos.work,
                &["commit", "-q", "--amend", "-m", "pr, reworded"],
            );
            let to = merge_main(&repos.work);
            let pr = serve(&looped.world, kind, &repos, &to);
            // The forge still serves the head the lift was given at.
            let served = repos.served.display().to_string();
            git(
                &repos.work,
                &[
                    "push",
                    "-q",
                    &served,
                    &format!("{}:refs/keep/old", repos.from),
                ],
            );
            let printed = carry(&run, &pr, &repos.from, &to);
            assert!(
                printed[0].contains(": not carried: the PR's own commits changed"),
                "{printed:?}"
            );
            let file = run.join("steps/s1/carry-1.txt");
            let written = fs::read_to_string(&file).expect("record");
            assert!(
                written.starts_with(&format!("{}\n", printed[0])),
                "{written}"
            );
            assert!(written.contains(" ! "), "{written}");
            let mut step = Step::new(
                "s1",
                StepKind::Issue,
                Some(&format!("{}#2", names(kind).app)),
            );
            step.state = StepState::Agreed;
            step.mr = vec![pr.clone()];
            step.head = vec![to.clone()];
            Run::open(&run)
                .expect("run")
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            assert_eq!(
                lines(waiting_add(&WaitingAddArgs {
                    wall: None,
                    run: run.clone(),
                    kind: "question".to_owned(),
                    reference: "-".to_owned(),
                    holds: "s1".to_owned(),
                    why: "Lift it again?".to_owned(),
                    lift: Some(pr.clone()),
                })),
                ["waiting q1 added"]
            );
            let waiting = fs::read_to_string(run.join("waiting.tsv")).expect("waiting");
            let why = printed[0]
                .split_once(": not carried: ")
                .map(|(_, why)| why)
                .expect("why");
            let real = fs::canonicalize(&file).expect("real");
            assert!(
                waiting.contains(&format!(
                    "Lift it again? (lift {pr} at {to}); not carried from {}: {why}; carry: {}",
                    repos.from,
                    real.display()
                )),
                "{waiting}"
            );
        }
    }

    /// A head the target project can't serve prints `not carried` and
    /// writes no record.
    #[test]
    fn an_unreadable_head_writes_no_record() {
        let kind = ForgeKind::GitHub;
        let world = World::new(kind, names(kind).epic);
        let repos = repos();
        let to = merge_main(&repos.work);
        let pr = serve(&world, kind, &repos, &to);
        let gone = "d".repeat(40);
        let printed = carry(&world.run.dir, &pr, &gone, &to);
        assert_eq!(
            printed,
            [format!(
                "carry {pr} {gone} {to}: not carried: a head can't be read from the target project"
            )]
        );
        assert!(!world.run.dir.join("steps/s1/carry-1.txt").exists());

        // #10476: a target project that can't be read says nothing of the head.
        let source = ObjectSource {
            url: repos.served.display().to_string(),
            head_ref: head_ref(kind).to_owned(),
            target: Target::Branch("main".to_owned()),
        };
        let bare = Bare::fetch(&source).expect("a bare clone");
        assert_eq!(bare.find(&gone), Ok(None));
        fs::rename(&repos.served, repos.work.join("away")).expect("moved");
        assert!(bare.find(&gone).is_err());
    }
}
