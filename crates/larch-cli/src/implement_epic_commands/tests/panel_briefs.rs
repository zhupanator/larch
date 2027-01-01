//! Protocol 2's reviewers' and fixer's briefs (#9192): `brief --role
//! review|discuss|check --reviewer <cli>` and `brief --role fixer` filled from
//! `references/v2/`, every placeholder resolved, the note line left out with
//! no note, the paths rule under a limit a recheck proved, and protocol 1's
//! briefs unchanged. Golden files of each filled brief on both fake forges live in
//! `tests/fixtures/implement-epic/v2-briefs/`; `LARCH_WRITE_V2_BRIEFS=1
//! cargo test -p larch-cli --lib brief` in the checkout writes them again.
#[cfg(test)]
mod panel_brief_tests {
    use super::super::{World, expanded, lines, names, without_digest, writes_golden_briefs};
    use crate::implement_epic_commands::{BriefArgs, SharedNoteArgs, shared_note, steps};
    use larch_core::implement_epic::{
        agreement::RECHECK_FILE,
        brief::{self, REFORMAT_FIX, REFORMAT_PANEL},
        forge::{ChangeState, ForgeKind},
        inputs::{Inputs, PrInput},
        reformat::{Recheck, Verdict, instructions, parse_block},
        table::{StateTable, Step, StepKind, StepState, list},
    };
    use larch_test_support::FakeChange;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    const ROOT: &str = "/plugins/larch/59.0.0";
    const LOWER: &str = "1111111111111111111111111111111111111111";
    const UPPER: &str = "2222222222222222222222222222222222222222";
    const BLOCK: &str = "```reformat\nmake fmt\n```\n";
    const FINDINGS: &str =
        "heads: x\n## 1. blocking: a\nsrc/a.rs:3\nwrong\nFix 1a: do b\nsettled: accepted\n";

    fn references(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../skills/implement-epic/references")
            .join(name)
    }

    /// A world of `protocol` with step `s1` in review on a merged PR and an
    /// open one stacked on it, its note `note`.
    fn world(kind: ForgeKind, protocol: u8, note: &str) -> World {
        let n = names(kind);
        let world = World::new(kind, n.epic);
        world
            .run
            .write("protocol", &format!("{protocol}\n"))
            .expect("protocol");
        let issue = format!("{}#5", n.app);
        world.forge.add_project(n.app);
        world.forge.add_issue(&issue, "Do it", "Make X.");
        let (lower, upper) = (
            format!("{}{}10", n.app, n.change),
            format!("{}{}11", n.app, n.change),
        );
        world.forge.add_change(&lower, "s1-lower", LOWER);
        world.forge.add_change(&upper, "s1-upper", UPPER);
        {
            let mut state = world.forge.state();
            state.changes.get_mut(&lower).expect("lower").state = ChangeState::Merged;
            state.changes.get_mut(&upper).expect("upper").base = "s1-lower".to_owned();
        }
        let mut step = Step::new("s1", StepKind::Issue, Some(&issue));
        step.state = StepState::Review;
        step.mr = vec![lower, upper];
        step.head = vec![LOWER.to_owned(), UPPER.to_owned()];
        step.note = note.to_owned();
        world
            .run
            .save_table(&StateTable::new(vec![step]))
            .expect("table");
        world
    }

    /// A reviewer's file of a review with one finding.
    const REVIEWED: &str = "heads: a\n## 1. blocking: a\n";

    fn dir(world: &World) -> PathBuf {
        world.run.step_dir("s1").expect("step dir")
    }

    fn put(world: &World, name: &str, text: &str) {
        fs::write(dir(world).join(name), text).expect(name);
    }

    /// A world whose step has every file the four briefs need: a review's
    /// reservation, a thread, a check's reservation, and a fixer's findings,
    /// decisions and context reading.
    fn ready(kind: ForgeKind, note: &str) -> World {
        let world = world(kind, 2, note);
        put(&world, "round-1", "");
        put(&world, "discuss-1-1.md", "## 1. a\nfix 1a (codex-1): b\n");
        put(&world, "findings-1.md", FINDINGS);
        put(&world, "decisions-1.md", "");
        put(&world, "round-2", "");
        put(
            &world,
            "log.md",
            "- 2026-01-02T00:00:00Z note: context fixer 150000 2: s1 own\n",
        );
        world
    }

    /// [`ready`] with the step a reformat that fell back with `note`: its one
    /// PR the open one, and a recheck of it that found `src/a.rs`.
    fn fell_back(kind: ForgeKind, note: &str) -> World {
        let world = ready(kind, note);
        let mut table = world.run.table().expect("table");
        let step = table.get_mut("s1").expect("s1");
        step.mr.remove(0);
        step.head.remove(0);
        let recheck = Recheck {
            step: "s1".to_owned(),
            pr: step.mr[0].clone(),
            head: UPPER.to_owned(),
            target: "s1-lower".to_owned(),
            base: LOWER.to_owned(),
            commands: instructions(&parse_block(BLOCK).expect("block")),
            rest: "rest".to_owned(),
            paths: vec!["src/a.rs".to_owned()],
        };
        world.run.save_table(&table).expect("table");
        let base = |change: &mut FakeChange| change.merge_base = Some(LOWER.to_owned());
        base(
            world
                .forge
                .state()
                .changes
                .get_mut(&recheck.pr)
                .expect("pr"),
        );
        block(&world, BLOCK);
        limited_to(&world, "src/a.rs");
        put(&world, RECHECK_FILE, &format!("{}\n", recheck.line()));
        world
    }

    /// The step's issue with `block` in its text.
    fn block(world: &World, block: &str) {
        let issue = world.run.table().expect("table").steps[0].issue.clone();
        let issue = issue.expect("issue");
        let text = format!("Make X.\n\n{block}");
        world.forge.add_issue(&issue, "Do it", &text);
    }

    /// Round 1's record: a review whose diffs held `paths` alone.
    fn limited_to(world: &World, paths: &str) {
        let pr = PrInput {
            reference: world.run.table().expect("table").steps[0].mr[0].clone(),
            merged: false,
            head: UPPER.to_owned(),
            base: LOWER.to_owned(),
            source_project: "p".to_owned(),
            source_branch: "s1-upper".to_owned(),
            target: "s1-lower".to_owned(),
            target_revision: "-".to_owned(),
            merge_commit: "-".to_owned(),
        };
        let inputs = Inputs {
            step: "s1".to_owned(),
            round: 1,
            role: "review".to_owned(),
            paths: list(paths),
            prs: vec![pr],
            ..Inputs::default()
        };
        put(world, &Inputs::file(1), &inputs.text());
    }

    struct Call<'a> {
        role: &'a str,
        template: &'a str,
        number: Option<u32>,
        reviewer: Option<&'a str>,
        context: Option<&'a str>,
        values: Vec<String>,
    }

    impl<'a> Call<'a> {
        fn new(role: &'a str, template: &'a str, reviewer: Option<&'a str>) -> Self {
            Self {
                role,
                template,
                number: Some(1),
                reviewer,
                context: None,
                values: Vec::new(),
            }
        }
    }

    /// `brief` as called, its output lines, and the filled brief with the
    /// scratch directory written `<scratch>`.
    fn brief(world: &World, call: &Call<'_>) -> Result<(Vec<String>, String), String> {
        let context = call.context.map(|text| {
            let path = world.scratch().join("context.md");
            fs::write(&path, text).expect("context");
            path
        });
        let outcome = steps::brief_at(
            &BriefArgs {
                run: world.run.dir.clone(),
                step: "s1".to_owned(),
                work: None,
                role: call.role.to_owned(),
                template: references(call.template),
                why: (call.role == "owner").then(|| "other".to_owned()),
                number: call.number,
                context_file: context,
                findings_file: None,
                values: call.values.clone(),
                size: None,
                reviewer: call.reviewer.map(str::to_owned),
            },
            Some(ROOT),
        )?;
        let lines = lines(Ok(outcome));
        let path = lines[0].strip_prefix("brief ").expect("path");
        let text = fs::read_to_string(path).expect("brief");
        let scratch = world.scratch().display().to_string();
        Ok((lines, without_digest(&text.replace(&scratch, "<scratch>"))))
    }

    fn kind_name(kind: ForgeKind) -> &'static str {
        match kind {
            ForgeKind::GitHub => "github",
            ForgeKind::GitLab => "gitlab",
        }
    }

    // Acceptance 1 and 4: each brief filled whole, against its golden file.
    fn golden(kind: ForgeKind) {
        // GitHub's step carries a note and the owner's context; GitLab's a
        // `reformat paths:` note with its recheck, so both forms are frozen.
        let (world, context) = match kind {
            ForgeKind::GitHub => (
                ready(kind, "commits kept"),
                Some("main moved.\nThe job lint is slow.\n"),
            ),
            ForgeKind::GitLab => (fell_back(kind, "reformat paths: src/a.rs"), None),
        };
        put(&world, "findings-1-codex.md", REVIEWED);
        let golden_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/implement-epic/v2-briefs")
            .join(kind_name(kind));
        let step_dir = dir(&world);
        for (role, template, reviewer, file, description) in [
            (
                "review",
                "v2/review.md",
                Some("codex"),
                "brief-review-codex-1.md",
                "s1 review codex",
            ),
            (
                "discuss",
                "v2/discuss.md",
                Some("cursor"),
                "brief-discuss-cursor-1-1.md",
                "s1 discuss cursor",
            ),
            (
                "check",
                "v2/check.md",
                Some("opus"),
                "brief-check-opus-2.md",
                "s1 check opus",
            ),
            ("fixer", "v2/fix.md", None, "brief-fix-1.md", "s1 fix"),
        ] {
            let mut call = Call::new(role, template, reviewer);
            call.context = context;
            let (lines, text) = brief(&world, &call).expect(role);
            let path = step_dir.join(file).display().to_string();
            let mut want_lines = vec![
                format!("brief {path}"),
                format!("description {description}"),
            ];
            // Only the fixer is an Agent call; a reviewer CLI's brief goes to
            // `review-cli --brief`, with no model or prompt line.
            if reviewer.is_none() {
                want_lines.push("model opus".to_owned());
                want_lines.push(format!("prompt {}", brief::prompt_line(&path)));
                want_lines.push("agent-type larch:epic-fixer".to_owned());
                want_lines.push("effort medium".to_owned());
            }
            assert_eq!(lines, want_lines, "{role}");
            assert!(!text.contains("{{"), "{role}: {text}");
            assert!(!text.contains("${CLAUDE_PLUGIN_ROOT}"), "{role}: {text}");
            assert_eq!(brief::lint_filled(&text), Vec::<String>::new(), "{role}");
            let golden = golden_dir.join(format!("{}.md", role.trim_end_matches("er")));
            if writes_golden_briefs() {
                fs::create_dir_all(&golden_dir).expect("golden dir");
                fs::write(&golden, &text).expect("golden");
            }
            let want = fs::read_to_string(&golden).expect("golden file");
            assert_eq!(text, want, "{}", golden.display());
        }
    }

    #[test]
    fn each_brief_fills_whole_as_its_golden_file_on_github() {
        golden(ForgeKind::GitHub);
    }

    #[test]
    fn each_brief_fills_whole_as_its_golden_file_on_gitlab() {
        golden(ForgeKind::GitLab);
    }

    /// The briefs of a reviewer, a voter, a checker, a fixer and the owner of
    /// `s1` in a run of 30 steps with notes in #9913's pattern: each whole in
    /// its row, or with what they repeat moved into shared notes.
    fn briefs_of_thirty(kind: ForgeKind, own: &str, shared: bool) -> Vec<String> {
        let all = "Read both rule files in full. ".repeat(20);
        let most = "The operator says so. ".repeat(12);
        let world = fell_back(kind, &format!("{own} ; {all}{most}Item 1"));
        let mut table = world.run.table().expect("table");
        for index in 2..=30 {
            let mut step = Step::new(&format!("s{index}"), StepKind::Issue, None);
            step.issue = Some(format!("{}#{}", names(kind).app, 100 + index));
            step.note = if index <= 18 {
                format!("{all}{most}Item {index}")
            } else {
                all.trim_end().to_owned()
            };
            table.steps.push(step);
        }
        world.run.save_table(&table).expect("table");
        if shared {
            shared_note::shared_note(&SharedNoteArgs {
                run: world.run.dir.clone(),
                gather: true,
                ..SharedNoteArgs::default()
            })
            .expect("gathered");
        }
        let kept = fs::read_to_string(world.run.dir.join("state.tsv")).expect("state");
        let copies = if shared { 1 } else { 30 };
        assert_eq!(kept.matches(all.trim_end()).count(), copies, "{kept}");
        let mut owner = Call::new("owner", "owner.md", None);
        owner.number = None;
        [
            Call::new("review", "v2/review.md", Some("codex")),
            Call::new("discuss", "v2/discuss.md", Some("cursor")),
            Call::new("check", "v2/check.md", Some("opus")),
            Call::new("fixer", "v2/fix.md", None),
            owner,
        ]
        .iter()
        .map(|call| {
            let text = brief(&world, call).expect(call.role).1;
            for part in ["Item 1", most.trim_end(), all.trim_end()] {
                assert!(text.contains(part), "{}: {text}", call.role);
            }
            text
        })
        .collect()
    }

    /// #10051, acceptance 1: each role's brief is the same to the byte from
    /// whole notes and from shared ones.
    #[test]
    fn briefs_are_the_same_from_shared_notes() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for own in ["commits kept", "reformat paths: src/a.rs"] {
                let whole = briefs_of_thirty(kind, own, false);
                assert_eq!(briefs_of_thirty(kind, own, true), whole, "{kind:?} {own}");
            }
        }
    }

    // Acceptance 1, 2 and 5: the note line, the PR lines and the paths rule.
    #[test]
    fn the_note_pr_and_reformat_lines_follow_the_step() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let n = names(kind);
            let world = ready(kind, "");
            for (role, template, reviewer) in [
                ("review", "v2/review.md", Some("codex")),
                ("discuss", "v2/discuss.md", Some("codex")),
                ("check", "v2/check.md", Some("codex")),
                ("fixer", "v2/fix.md", None),
            ] {
                let (_, text) = brief(&world, &Call::new(role, template, reviewer)).expect(role);
                assert!(!text.contains("The step's note"), "{kind:?} {role}: {text}");
                assert!(!text.contains("**Reformat**"), "{kind:?} {role}: {text}");
                // Only the fixer's names a head: a reviewer's is staged (#10115).
                let head = if role == "fixer" {
                    UPPER
                } else {
                    "its head in `heads`"
                };
                assert_eq!(text.contains(UPPER), role == "fixer", "{role}: {text}");
                assert!(
                    text.contains(&format!(
                        "- {}{}10: branch `s1-lower` into `main` at -, merged\n- {}{}11: branch `s1-upper` into `s1-lower` at {head}\n",
                        n.app, n.change, n.app, n.change
                    )),
                    "{kind:?} {role}: {text}"
                );
                assert!(
                    text.contains(&format!("(<https://forge.test/{}#5>)", n.app)),
                    "{kind:?} {role}: {text}"
                );
            }
            // `--set prs` names the PRs while the state lists none.
            let mut call = Call::new("review", "v2/review.md", Some("codex"));
            call.values = vec![format!("prs={}{}11", n.app, n.change)];
            let (_, text) = brief(&world, &call).expect("set prs");
            assert!(
                !text.contains(&format!("{}{}10", n.app, n.change)),
                "{kind:?}: {text}"
            );
        }
    }

    /// #9789: the paths rule needs a note that can stand for it and the
    /// recheck that found the paths; every other fallback, an older one's
    /// `reformat:` note too, has an ordinary issue's brief.
    #[test]
    fn only_a_recheck_that_found_paths_gives_the_paths_rule() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (note, recorded, limited) in [
                ("reformat paths: src/a.rs", true, true),
                ("reformat: check differs in src/a.rs", true, true),
                ("reformat: check differs in src/a.rs", false, false),
                ("reformat paths: src/a.rs", false, false),
                ("reformat failed: conflict or red at landing", true, false),
            ] {
                let world = fell_back(kind, note);
                if !recorded {
                    // What an older larch kept shows nothing of the rest.
                    let older = Verdict::Differs {
                        pr: world.run.table().expect("table").steps[0].mr[0].clone(),
                        head: UPPER.to_owned(),
                        paths: vec!["src/a.rs".to_owned()],
                    };
                    put(&world, RECHECK_FILE, &format!("{}\n", older.line()));
                }
                for (role, template, reviewer, rule) in [
                    (
                        "review",
                        "v2/review.md",
                        Some("codex"),
                        Some(REFORMAT_PANEL),
                    ),
                    ("check", "v2/check.md", Some("codex"), Some(REFORMAT_PANEL)),
                    ("fixer", "v2/fix.md", None, Some(REFORMAT_FIX)),
                    ("discuss", "v2/discuss.md", Some("codex"), None),
                ] {
                    let call = Call::new(role, template, reviewer);
                    let (_, text) = brief(&world, &call).expect(role);
                    let noted = format!("**The step's note**: {note}");
                    assert!(text.contains(&noted), "{kind:?} {role}: {text}");
                    match rule.filter(|_| limited) {
                        Some(rule) => {
                            let rule = format!("{rule} The paths: `src/a.rs`.");
                            assert!(text.contains(&rule), "{kind:?} {role}: {text}");
                        }
                        None => assert!(!text.contains("**Reformat**"), "{note} {role}: {text}"),
                    }
                }
            }
        }
    }

    /// #9789: once the limit no longer holds, a fixer has an ordinary
    /// issue's brief: an edit past the recheck, another block, target or merge
    /// base, or a round with no review of those paths alone. A reviewer's text needs
    /// no head, since `review-cli --paths` proves the one it stages.
    #[test]
    fn a_limit_that_ended_gives_a_fixer_no_paths_rule() {
        type Edit = fn(&World);
        fn change(world: &World, edit: fn(&mut FakeChange)) {
            let pr = world.run.table().expect("table").steps[0].mr[0].clone();
            edit(world.forge.state().changes.get_mut(&pr).expect("pr"));
        }
        let conflict = "heads: x\n## 1. blocking: a conflict with main\nwhy\nFix: merge\n";
        let cases: [(&str, Edit, bool, bool); 10] = [
            ("as it was", |_| {}, true, true),
            (
                "a moved head",
                |world| change(world, |change| change.head = LOWER.to_owned()),
                false,
                true,
            ),
            (
                "another target",
                |world| change(world, |change| change.base = "main".to_owned()),
                false,
                false,
            ),
            (
                "another merge base",
                |world| change(world, |change| change.merge_base = Some(UPPER.to_owned())),
                false,
                false,
            ),
            (
                "another block",
                |world| block(world, &BLOCK.replace("fmt", "format")),
                false,
                false,
            ),
            (
                "a refused block",
                |world| block(world, "```reformat\nrm -rf x\n```\n"),
                false,
                false,
            ),
            ("a full review", |world| limited_to(world, "-"), false, true),
            (
                "a review of other paths",
                |world| limited_to(world, "src/a.rs,src/b.rs"),
                false,
                true,
            ),
            (
                "a review of another PR",
                |world| {
                    let file = dir(world).join(Inputs::file(1));
                    let text = fs::read_to_string(&file).expect("inputs");
                    let mut inputs = Inputs::parse(&text).expect("inputs");
                    inputs.prs[0].reference.push('9');
                    fs::write(&file, inputs.text()).expect("inputs");
                },
                false,
                true,
            ),
            (
                "a red round",
                |world| fs::remove_file(dir(world).join("inputs-1.md")).expect("inputs"),
                false,
                true,
            ),
        ];
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            for (what, edit, fixer, reviewer) in cases {
                let world = fell_back(kind, "reformat paths: src/a.rs");
                edit(&world);
                let rule = |call: &Call<'_>| {
                    let (_, text) = brief(&world, call).expect(what);
                    text.contains("**Reformat**")
                };
                let fix = Call::new("fixer", "v2/fix.md", None);
                let review = Call::new("review", "v2/review.md", Some("codex"));
                assert_eq!((rule(&fix), rule(&review)), (fixer, reviewer), "{what}");
                if what == "a red round" {
                    // Nor does a conflict's list, which no review made.
                    put(&world, "findings-1.md", conflict);
                    assert!(!rule(&fix), "a conflict");
                }
            }
        }
    }

    /// The two refusals of a check's round (#10026), and that `round` and
    /// `round-review` reserve it alike.
    #[test]
    fn a_checks_brief_names_the_round_of_its_findings() {
        let world = ready(ForgeKind::GitHub, "");
        let check = |number: u32| {
            let mut call = Call::new("check", "v2/check.md", Some("codex"));
            call.number = Some(number);
            brief(&world, &call)
        };
        assert_eq!(
            check(2).expect_err("the check's own round"),
            "--number is the round of the findings checked, not the check's own round: there is no findings-2.md, and findings are of round 1"
        );
        check(1).expect("round 2 is reserved");
        fs::remove_file(dir(&world).join("round-2")).expect("unreserve");
        for file in fs::read_dir(dir(&world)).expect("dir").flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name.starts_with("brief-") {
                fs::remove_file(file.path()).expect("brief");
            }
        }
        assert_eq!(
            check(1).expect_err("nothing reserved"),
            "reserve the check's round with round-review before its brief (with round for `checks after`): no round past 1 is reserved"
        );
    }

    #[test]
    fn a_reviewer_clis_brief_needs_its_reviewer_round_and_files() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let world = world(kind, 2, "");
            let refused = |call: &Call<'_>| brief(&world, call).expect_err("refused");
            assert_eq!(
                refused(&Call::new("review", "v2/review.md", None)),
                "a protocol-2 review brief needs --reviewer <cli>"
            );
            assert_eq!(
                refused(&Call::new("review", "v2/review.md", Some("gpt"))),
                "--reviewer `gpt` is none of codex, sonnet, cursor, opus and fable"
            );
            let mut call = Call::new("check", "v2/check.md", Some("codex"));
            call.number = None;
            assert_eq!(
                refused(&call),
                "a protocol-2 check brief needs --number <round>"
            );
            let refused_text = refused(&Call::new("discuss", "v2/discuss.md", Some("codex")));
            assert!(
                refused_text.starts_with("write the thread "),
                "{refused_text}"
            );
            assert_eq!(
                refused(&Call::new("check", "v2/check.md", Some("codex"))),
                "--number is the round of the findings checked, not the check's own round: there is no findings-1.md, and findings are of round none"
            );
            assert_eq!(
                refused(&Call::new("fixer", "v2/fix.md", Some("codex"))),
                "brief --reviewer is protocol 2's, for --role review, discuss or check"
            );
            assert!(
                fs::read_dir(dir(&world))
                    .expect("dir")
                    .filter_map(Result::ok)
                    .all(|entry| !entry.file_name().to_string_lossy().starts_with("brief-")),
                "a refused brief writes nothing"
            );
            // The second discussion round once its thread is written.
            put(&world, "discuss-1-1.md", "## 1. a\n");
            put(&world, "discuss-1-2.md", "## 1. a\n");
            put(&world, "findings-1-codex.md", REVIEWED);
            let (lines, text) = brief(
                &world,
                &Call::new("discuss", "v2/discuss.md", Some("codex")),
            )
            .expect("vote");
            assert!(
                lines[0].ends_with("brief-discuss-codex-1-2.md"),
                "{lines:?}"
            );
            assert!(
                text.contains(
                    "in discussion 2 of the findings of review 1 of 3 (round 1), of step s1"
                ),
                "{text}"
            );
        }
    }

    /// The template has its own quotes, and its `answers:` line no command (#10670).
    #[test]
    fn a_fixers_brief_has_its_paths_as_they_are() {
        let mut world = ready(ForgeKind::GitHub, "");
        let to = world.scratch().join("it's my run");
        fs::rename(&world.run.dir, &to).expect("the run's folder");
        world.run.dir = to;
        let (_, text) = brief(&world, &Call::new("fixer", "v2/fix.md", None)).expect("fixer");
        let (text, dir) = (expanded(&text), "<scratch>/it's my run/steps/s1");
        assert!(text.contains(&format!("--tmpdir \"{dir}\" ")), "{text}");
        let answers = format!("\nanswers: {dir}/candidate-answers-1.md ");
        assert!(text.contains(&answers), "{text}");
    }

    // Acceptance 6: protocol 1's briefs went with it (#9212): a run pinned
    // to 1 is refused any brief, protocol 2's flags or not.
    /// #9990 item 7: after a CI failure took round 1, the prose tells round 2 as
    /// the first review and round 3 as the second, and no bare round.
    #[test]
    fn a_briefs_prose_names_a_round_by_its_kind() {
        let world = ready(ForgeKind::GitHub, "");
        put(
            &world,
            "findings-1.md",
            "heads: a\n## 1. blocking: the job tests failed\nwhy\nFix: x\n",
        );
        let intro = |role: &str, template: &str, reviewer, number| {
            let mut call = Call::new(role, template, reviewer);
            call.number = Some(number);
            let (_, text) = brief(&world, &call).expect(role);
            let line = text.lines().find(|line| line.starts_with("You "));
            line.expect("the introduction").to_owned()
        };
        let codex = Some("codex");
        let review = intro("review", "v2/review.md", codex, 2);
        assert!(
            review.contains("in review 1 of 3 (round 2) of step s1"),
            "{review}"
        );
        let fix = intro("fixer", "v2/fix.md", None, 1);
        assert!(
            fix.starts_with("You fix the findings of CI failure (round 1) of step s1"),
            "{fix}"
        );

        put(&world, "findings-2-codex.md", REVIEWED);
        put(&world, "findings-2.md", FINDINGS);
        put(&world, "discuss-2-1.md", "## 1. a\n");
        put(&world, "round-3", "");
        let vote = intro("discuss", "v2/discuss.md", codex, 2);
        assert!(
            vote.contains("in discussion 1 of the findings of review 1 of 3 (round 2), of step"),
            "{vote}"
        );
        let check = intro("check", "v2/check.md", codex, 2);
        assert!(
            check.starts_with("You check the fixes of review 1 of 3 (round 2) of step s1")
                && check.contains(", in review 2 of 3 (round 3)."),
            "{check}"
        );
    }
}
