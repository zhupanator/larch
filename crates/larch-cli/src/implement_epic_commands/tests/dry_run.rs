//! The owner's brief and a scripted reformat of a drafted fixture epic: two
//! repos, a diamond, a `merge_after`, two reformats, a chore and a person step.
#[cfg(test)]
mod dry_run_tests {
    use super::super::{FakeWorkspace, World, block_on, lines, names};
    use crate::implement_epic_commands::{
        DraftArgs, StepArgs,
        scripted::{reformat_make, reformat_settle},
        steps,
    };
    use larch_core::implement_epic::{
        forge::{AccessTier, ForgeKind},
        table::StepState,
    };

    struct Fixture {
        world: World,
        kind: ForgeKind,
    }

    impl Fixture {
        fn issue(project: &str, number: u32) -> String {
            format!("{project}#{number}")
        }

        fn setup(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            let forge = &world.forge;
            for project in [n.app, n.lib] {
                forge.add_project(project);
                forge.set_tier(project, "run-bot", AccessTier::Write);
            }
            let epic_title = if kind == ForgeKind::GitHub {
                "[EPIC] Ship it"
            } else {
                "Ship it"
            };
            let plan = "Plan.\n\n| Step | Issue | What |\n|---|---|---|\n| s1 | - | Base |\n\n## Exit\n- all closed\n";
            forge.add_issue(n.epic, epic_title, plan);
            let fixture = Self { world, kind };
            let bodies = [
                (n.lib, 2, "Base"),
                (n.app, 3, "Left"),
                (n.lib, 4, "Right"),
                (n.app, 5, "Join"),
                (n.app, 6, "Format app\n```reformat\nmake fmt\n```\n"),
                (n.lib, 7, "Format lib, no block"),
                (
                    n.app,
                    8,
                    "<!-- implement-epic:chore -->\n```chore\ndelete-branch REPO old\n```\n",
                ),
                (n.app, 9, "Sign the release"),
            ];
            for (project, number, body) in bodies {
                let reference = Self::issue(project, number);
                fixture.world.forge.add_issue(
                    &reference,
                    &format!("Issue {number}"),
                    &body.replace("REPO", n.app),
                );
                fixture
                    .world
                    .forge
                    .state()
                    .issues
                    .get_mut(&reference)
                    .expect("issue")
                    .parent = Some(n.epic.to_owned());
            }
            fixture.world.forge.state().branches.insert(
                format!("{}:old", n.app),
                larch_core::implement_epic::forge::Branch {
                    head: "a11ce".repeat(8),
                    protected: false,
                    default: false,
                },
            );
            fixture
        }

        fn draft(&self) -> String {
            let n = names(self.kind);
            let header = larch_core::implement_epic::table::STATE_COLUMNS.join("\t");
            let row = |step: &str, kind: &str, issue: String, blocked: &str, after: &str| {
                format!(
                    "{step}\t{kind}\t{issue}\t{blocked}\t{after}\ttodo\t-\t-\t-\t0\t0\t0\t0\t0\t-"
                )
            };
            [
                header,
                row("s1", "issue", Self::issue(n.lib, 2), "-", "-"),
                row("s2", "issue", Self::issue(n.app, 3), "s1", "-"),
                row("s3", "issue", Self::issue(n.lib, 4), "s1", "s2"),
                row("s4", "issue", Self::issue(n.app, 5), "s2,s3", "-"),
                row("r1", "reformat", Self::issue(n.app, 6), "-", "-"),
                row("r2", "reformat", Self::issue(n.lib, 7), "-", "-"),
                row("c1", "chore", Self::issue(n.app, 8), "-", "-"),
                row("p1", "person", Self::issue(n.app, 9), "-", "-"),
            ]
            .join("\n")
                + "\n"
        }

        fn op(&self, operation: &str, step: &str) -> Vec<String> {
            lines(steps::step(&StepArgs {
                run: self.world.run.dir.clone(),
                operation: operation.to_owned(),
                step: step.to_owned(),
                argument: None,
                answer: None,
            }))
        }

        fn next(&self) -> Vec<String> {
            lines(steps::next(&self.world.run))
        }
    }

    fn brief_args(
        fixture: &Fixture,
        role: &str,
        template: &std::path::Path,
        why: Option<&str>,
    ) -> crate::implement_epic_commands::BriefArgs {
        crate::implement_epic_commands::BriefArgs {
            run: fixture.world.run.dir.clone(),
            step: "s1".to_owned(),
            work: None,
            role: role.to_owned(),
            template: template.to_path_buf(),
            why: why.map(str::to_owned),
            number: Some(2),
            context_file: None,
            findings_file: None,
            values: vec!["prs=a/lib#11".to_owned()],
            size: None,
            reviewer: None,
        }
    }

    #[test]
    fn a_new_owner_needs_no_reason_and_a_successor_does() {
        const ROOT: &str = "/tmp/x/larch/58.1.0";
        let fixture = Fixture::setup(ForgeKind::GitHub);
        let run = &fixture.world.run;
        run.write("protocol", "2\n").expect("protocol");
        let draft = run.dir.join("draft.tsv");
        std::fs::write(&draft, fixture.draft()).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: run.dir.clone(),
            file: draft,
            blockers: None,
            no_skill_steps: false,
        }));
        let template = run.dir.join("owner.md");
        std::fs::write(
            &template,
            "{{description}}: {{start_line}} {{prs}} round {{round}} next {{next}}\n",
        )
        .expect("template");
        let first = lines(steps::brief_at(
            &brief_args(&fixture, "owner", &template, None),
            Some(ROOT),
        ));
        assert_eq!(first[1], "description s1 own");
        let path = first[0].strip_prefix("brief ").expect("path");
        let text = std::fs::read_to_string(path).expect("brief");
        assert!(
            text.starts_with("s1 own: New step") && text.contains("a/lib#11 round 1 next 1"),
            "{text}"
        );
        assert_eq!(
            run.lists().expect("lists").running,
            ["s1"],
            "an owner holds a slot"
        );
        fixture.op("start", "s1");
        assert!(
            steps::brief_at(&brief_args(&fixture, "owner", &template, None), Some(ROOT)).is_err(),
            "a successor needs why"
        );
        let second = lines(steps::brief_at(
            &brief_args(&fixture, "owner", &template, Some("stale")),
            Some(ROOT),
        ));
        assert_eq!(second[1], "description s1 own 2");
        // Protocol 2's check needs its round reserved first.
        let dir = run.step_dir("s1").expect("step dir");
        std::fs::write(dir.join("round-3"), "").expect("round");
        let mut check = brief_args(&fixture, "checker", &template, None);
        check.reviewer = Some("codex".to_owned());
        let worker = lines(steps::brief_at(&check, Some(ROOT)));
        let text = std::fs::read_to_string(worker[0].strip_prefix("brief ").expect("path"))
            .expect("brief");
        assert!(
            text.contains("round 2 next 3"),
            "a worker's round comes from --number, its next from the reservation: {text}"
        );
        let context = run.dir.join("context.md");
        std::fs::write(&context, "please rebase onto main").expect("context");
        let mut refused = brief_args(&fixture, "owner", &template, Some("other"));
        refused.context_file = Some(context);
        assert!(
            steps::brief_at(&refused, Some(ROOT)).is_err(),
            "a rewrite request is refused"
        );
    }

    #[test]
    fn protocol_two_briefs_carry_the_plugin_root() {
        const ROOT: &str = "/tmp/x/larch/58.1.0";
        let fixture = Fixture::setup(ForgeKind::GitHub);
        let run = &fixture.world.run;
        run.write("protocol", "2\n").expect("protocol");
        let draft = run.dir.join("draft.tsv");
        std::fs::write(&draft, fixture.draft()).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: run.dir.clone(),
            file: draft,
            blockers: None,
            no_skill_steps: false,
        }));
        let template = run.dir.join("owner.md");
        std::fs::write(
            &template,
            "Run `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\" implement-epic log`.\n{{land_line}}\n",
        )
        .expect("template");
        let mut args = brief_args(&fixture, "owner", &template, None);
        args.values.clear();
        for bad in ["/tmp/x\"y", "/tmp/$x"] {
            let refused = steps::brief_at(&args, Some(bad)).expect_err("refused");
            assert!(refused.contains(bad), "{refused}");
        }
        assert!(steps::brief_at(&args, None).is_err(), "no root");
        let printed = lines(steps::brief_at(&args, Some(ROOT)));
        let text = std::fs::read_to_string(printed[0].strip_prefix("brief ").expect("path"))
            .expect("brief");
        assert_eq!(text.matches(ROOT).count(), 1, "{text}");
        let text = super::super::expanded(&text);
        let land = format!(
            "You land this step: `\"{ROOT}/scripts/larch.sh\" implement-epic land --handle <handle> --prs <PRs> --heads <heads>`, the step's PRs in order and each one's agreed head, 40 hex digits."
        );
        assert_eq!(
            text,
            format!("Run `\"{ROOT}/scripts/larch.sh\" implement-epic log`.\n{land}\n")
        );
        assert_eq!(
            larch_core::implement_epic::brief::lint_filled(&text),
            Vec::<String>::new()
        );
    }

    /// Protocol 2's owner lands in any state, naming its PRs and heads
    /// (#9207); protocol 1's driver landing went with it (#9212).
    #[test]
    fn protocol_two_owners_land_in_any_state() {
        for state in [
            StepState::Todo,
            StepState::Doing,
            StepState::Review,
            StepState::Agreed,
        ] {
            let fixture = Fixture::setup(ForgeKind::GitHub);
            let run = &fixture.world.run;
            run.write("protocol", "2\n").expect("protocol");
            let draft = run.dir.join("draft.tsv");
            std::fs::write(&draft, fixture.draft()).expect("draft");
            lines(steps::draft(&DraftArgs {
                run: run.dir.clone(),
                file: draft,
                blockers: None,
                no_skill_steps: false,
            }));
            let mut table = run.table().expect("table");
            table.get_mut("s1").expect("s1").state = state;
            run.save_table(&table).expect("save");
            let template = run.dir.join("owner.md");
            std::fs::write(&template, "{{land_line}}\n").expect("template");
            let why = (state != StepState::Todo).then_some("other");
            let mut args = brief_args(&fixture, "owner", &template, why);
            args.values.clear();
            let printed = lines(steps::brief_at(&args, Some("/tmp/x/larch/58.1.0")));
            let text = std::fs::read_to_string(printed[0].strip_prefix("brief ").expect("path"))
                .expect("brief");
            assert!(
                text.starts_with("You land this step: `")
                    && text.contains("implement-epic land --handle "),
                "{state:?}: {text}"
            );
        }
    }

    #[test]
    fn protocol_two_keeps_the_variable_in_the_values_filled_into_a_brief() {
        let fixture = Fixture::setup(ForgeKind::GitHub);
        let run = &fixture.world.run;
        run.write("protocol", "2\n").expect("protocol");
        let draft = run.dir.join("draft.tsv");
        std::fs::write(&draft, fixture.draft()).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: run.dir.clone(),
            file: draft,
            blockers: None,
            no_skill_steps: false,
        }));
        let template = run.dir.join("fixer.md");
        std::fs::write(
            &template,
            "Run `\"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh\"`.\n{{findings}}{{extra}}\n",
        )
        .expect("template");
        let findings = run.dir.join("findings.md");
        let finding = "owner.md:27 passes `--template ${CLAUDE_PLUGIN_ROOT}/x` unquoted\n";
        std::fs::write(&findings, finding).expect("findings");
        // A protocol-2 fixer starts past the fixer limit, bound by the
        // owner's decisions for its round (#9175).
        let step_dir = run.step_dir("s1").expect("step dir");
        std::fs::write(
            step_dir.join("log.md"),
            "- 2026-01-02T00:00:00Z note: context fixer 150000 1: s1 own\n",
        )
        .expect("log");
        std::fs::write(step_dir.join("findings-2.md"), "").expect("round findings");
        std::fs::write(step_dir.join("decisions-2.md"), "").expect("decisions");
        let mut args = brief_args(&fixture, "fixer", &template, None);
        args.findings_file = Some(findings);
        args.values = vec!["extra=see ${CLAUDE_PLUGIN_ROOT}".to_owned()];
        let printed = lines(steps::brief_at(&args, Some("/tmp/x/larch/58.1.0")));
        let text = std::fs::read_to_string(printed[0].strip_prefix("brief ").expect("path"))
            .expect("brief");
        assert_eq!(
            super::super::expanded(&text),
            format!(
                "Run `\"/tmp/x/larch/58.1.0/scripts/larch.sh\"`.\n{finding}see ${{CLAUDE_PLUGIN_ROOT}}\n"
            )
        );
    }

    #[test]
    fn a_scripted_job_holds_its_step_only_while_it_runs() {
        let fixture = Fixture::setup(ForgeKind::GitLab);
        let run = &fixture.world.run;
        let draft = run.dir.join("draft.tsv");
        std::fs::write(&draft, fixture.draft()).expect("draft");
        lines(steps::draft(&DraftArgs {
            run: run.dir.clone(),
            file: draft,
            blockers: None,
            no_skill_steps: false,
        }));
        let n = names(ForgeKind::GitLab);
        fixture.world.forge.state().settings.remove(n.app);
        let workspace = FakeWorkspace::default();
        let failed = block_on(reformat_make(
            fixture.world.dyn_forge(),
            &fixture.world.pace,
            run,
            &workspace,
            "r1",
        ));
        assert!(failed.is_err(), "the forge error surfaces");
        assert!(
            fixture.next().contains(&"reformat r1".to_owned()),
            "a failed job leaves the step schedulable"
        );
        let lock = run
            .step_dir("r1")
            .expect("dir")
            .join(crate::implement_epic_commands::scripted::SCRIPT_LOCK);
        std::fs::write(&lock, format!("{} r1 of {}\n", std::process::id(), n.epic)).expect("lock");
        assert!(
            !fixture.next().contains(&"reformat r1".to_owned()),
            "a running job is not started twice"
        );
        let held = block_on(reformat_make(
            fixture.world.dyn_forge(),
            &fixture.world.pace,
            run,
            &workspace,
            "r1",
        ))
        .expect("held");
        assert_eq!(held, ["held running"]);
        let settled = block_on(reformat_settle(
            fixture.world.dyn_forge(),
            run,
            "r1",
            "held running",
        ))
        .expect("noop");
        assert_eq!(settled, ["held r1"]);
        assert!(
            lock.exists(),
            "recording a held output keeps the running job's claim"
        );
    }
}
