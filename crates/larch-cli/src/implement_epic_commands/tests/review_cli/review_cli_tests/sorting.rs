//! The judge of a round's new findings and the command that runs a whole
//! round (#9990), with a fake Claude whose calls are given one by one.
#[cfg(test)]
mod sorting_tests {
    use super::super::{
        SONNET_SESSION, Setup, THREAD, block_on, key_marks, last, listed,
        programs::{Answering, Reply, until_another_waits},
        read, setup, stop_when,
    };
    use crate::implement_epic_commands::{
        Outcome, ReviewCliArgs, ReviewPanelArgs, ReviewedArgs, RoundFetchArgs, SortFindingsArgs,
        Verb,
        account::EpicAccount,
        binding::set_test_forge,
        checks::{self, ChecksArgs},
        finding::sorted::{due_lines, file_judged, file_sorted},
        outstanding::settle,
        review_cli::{
            CallSetup,
            panel::{at_once, in_turn, review_panel},
            sorting::{Admitted, sort_findings},
            test_waits,
        },
        reviewing::reviewed,
        round_files::round_fetch,
        round_inputs,
    };
    use clap::Parser;
    use larch_core::{
        ChildEnvironment,
        implement_epic::{
            cost::cli::USAGE_HEADER,
            forge::{ForgeKind, Moved},
            inputs,
            panel_pins::{Cli, PanelPins},
            settings::cli_limits,
            sorting::{Route, record},
            table::project_of,
        },
        review_engine::{
            call::{CallId, Duty},
            claims::{self, Claim, Group, Inventory, Sorting},
            decision::Decision,
            subject::{
                Assignment, ClaimId, ClaimRef, Commit, Digest, FindingRef, Party, Place, Revision,
                Unit,
            },
        },
    };
    use larch_test_support::{CallHook, FakeRunForge};
    use serde_json::json;
    use std::{
        cell::{Cell, RefCell},
        collections::BTreeMap,
        ffi::OsString,
        fs,
        future::{Future, pending, ready},
        os::unix::fs::{PermissionsExt as _, symlink},
        panic::{AssertUnwindSafe, catch_unwind},
        path::{Path, PathBuf},
        sync::{
            Arc, Condvar, Mutex,
            atomic::{AtomicU32, Ordering},
        },
        time::Duration,
    };

    /// The usage rows' role, CLI, attempt and status, in order.
    fn charged(setup: &Setup) -> Vec<String> {
        read(&setup.dir(), "cli-usage.tsv")
            .lines()
            .skip(1)
            .map(|line| {
                let row: Vec<&str> = line.split('\t').collect();
                format!("{} {} {} {}", row[1], row[3], row[4], row[14])
            })
            .collect()
    }

    impl Setup {
        /// A fake Claude whose call `n`, counted from here, ends as
        /// `steps[n - 1]` says; each call past them fails to start.
        fn claude_steps(&self, steps: &[Step]) {
            let _ = fs::remove_file(self.record.with_extension("claude-args"));
            let steps = steps.to_vec();
            let steps = Mutex::new(steps.into_iter());
            self.claude(move || {
                let step = steps.lock().expect("steps").next();
                async move {
                    match step {
                        Some(step) => step().await,
                        None => Reply::exits(127, "no such step"),
                    }
                }
            });
        }

        /// The command lines of the calls since [`Self::claude_steps`].
        fn claude_calls(&self) -> Vec<String> {
            fs::read_to_string(self.record.with_extension("claude-args"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        fn sorting_args(&self, clone: &Path) -> SortFindingsArgs {
            SortFindingsArgs {
                run: self.run.dir.clone(),
                step: "s1".to_owned(),
                round: 1,
                prs: self.prs.join(","),
                clone: clone.to_path_buf(),
                spent: None,
            }
        }

        fn sort_as(
            &self,
            args: &SortFindingsArgs,
            account: Option<&EpicAccount>,
            stop: impl Future<Output = ()> + Send,
        ) -> Verb {
            self.sort_admitted(args, account, &|_| Ok(()), stop)
        }

        /// [`Self::sort_as`], each call asking `admitted` first.
        fn sort_admitted(
            &self,
            args: &SortFindingsArgs,
            account: Option<&EpicAccount>,
            admitted: &Admitted<'_>,
            stop: impl Future<Output = ()> + Send,
        ) -> Verb {
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", self.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let call = CallSetup {
                runner: &*self.programs,
                pins: &PanelPins::shipped().expect("shipped pins"),
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account,
            };
            block_on(sort_findings(
                self.world.dyn_forge(),
                &self.run,
                args,
                (&call, admitted),
                stop,
            ))
        }

        /// [`Self::sort_as`], its process gone once `launched` is told.
        fn cut_off(&self, args: &SortFindingsArgs, launched: &tokio::sync::Notify) {
            let limits = cli_limits(|_| None).expect("limits");
            let path = format!("{}:/usr/bin:/bin", self.bin.display());
            let environment = [(ChildEnvironment::Path, OsString::from(path))];
            let call = CallSetup {
                runner: &*self.programs,
                pins: &PanelPins::shipped().expect("shipped pins"),
                limits: &limits,
                environment: &environment,
                codex_env_key: false,
                codex_route: larch_core::accounts::AccountRoute::Login,
                account: None,
            };
            block_on(async {
                let forge = self.world.dyn_forge();
                tokio::select! {
                    ended = sort_findings(forge, &self.run, args, (&call, &|_| Ok(())), pending()) => {
                        panic!("the judge's call ended: {:?}", ended.map(|one| one.lines));
                    }
                    () = launched.notified() => {}
                }
            });
        }

        fn sort(&self, clone: &Path) -> Outcome {
            self.sort_as(&self.sorting_args(clone), None, pending())
                .expect("sorted")
        }

        /// Round 1's review by Codex and Sonnet, each with its findings' blocks.
        fn reviewed(&self, clone: &Path, codex: &str, sonnet: &str) {
            for (cli, findings) in [("codex", codex), ("sonnet", sonnet)] {
                let count = findings.matches("## ").count();
                let text = format!("{}\n{findings}findings: {count}", self.heads_line());
                self.answer(&text);
                self.fake_claude(SONNET_SESSION, &text);
                let args = ReviewCliArgs {
                    cli: Some(cli.to_owned()),
                    ..self.args(clone, "review", "1")
                };
                let reviewed = self.outcome(&args);
                assert_eq!(reviewed.code, 0, "{:?}", reviewed.lines);
            }
        }

        /// Codex's one finding and Sonnet's same one: one claim.
        fn one_claim(&self, clone: &Path) {
            let finding = "## 1. wrong\nsrc/a.rs:1\n";
            self.reviewed(clone, finding, finding);
        }

        /// [`Self::one_claim`] of a round given as values: no call of it left
        /// anything in a clone.
        fn prepared_claim(&self) {
            let finding = Some("## 1. blocking: wrong\nsrc/a.rs:1\n");
            self.prepare(&self.prepared(finding, finding), false);
        }

        fn sorting_files(&self) -> Vec<String> {
            let mut names = crate::implement_epic_commands::file_names(&self.dir());
            names.retain(|name| name.starts_with("sort-"));
            names.sort();
            names
        }
    }

    /// How one call of the fake Claude goes.
    type Step = Arc<dyn Fn() -> Answering + Send + Sync>;

    fn step(reply: Reply) -> Step {
        Arc::new(move || Box::pin(ready(reply.clone())))
    }

    /// A step that fails and says nothing.
    fn fails() -> Step {
        step(Reply::exits(1, ""))
    }

    /// `then`, once `first` was done.
    fn after(first: impl Fn() + Send + Sync + 'static, then: Step) -> Step {
        Arc::new(move || {
            first();
            then()
        })
    }

    /// A step of the fake Claude that answers `text`.
    fn answers(text: &str) -> Step {
        let result = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": text, "session_id": SONNET_SESSION,
            "usage": {"input_tokens": 5, "output_tokens": 2}});
        step(Reply::says(format!("{result}\n")))
    }

    /// [`answers`] in the form a reviewer's answer has.
    fn reviews(text: &str) -> Step {
        answers(&format!(
            "<<<IMPLEMENT-EPIC-ANSWER\n{text}\nIMPLEMENT-EPIC-ANSWER>>>"
        ))
    }

    /// #10100: a judge's call cut off after its launch is held, and never made
    /// again until the owner counts it as a failed attempt; then the next one
    /// sorts, and `--spent` has no call left to count.
    #[test]
    fn a_judges_call_cut_off_is_not_made_again_by_itself() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        let launched = Arc::new(tokio::sync::Notify::new());
        setup.claude_steps(&[hangs(&launched), answers(KEPT)]);
        let args = setup.sorting_args(&clone);
        setup.cut_off(&args, &launched);
        assert_eq!(setup.claude_calls().len(), 1);
        for _ in 0..2 {
            let held = setup.sort(&clone);
            assert_eq!(held.code, 7, "{:?}", held.lines);
            assert!(
                last(&held).starts_with("uncertain sort attempt 1 of "),
                "{:?}",
                held.lines
            );
        }
        assert_eq!(setup.claude_calls().len(), 1, "no attempt is paid twice");
        assert_eq!(
            charged(&setup).last().map(String::as_str),
            Some("sort opus 1 lost")
        );
        let mut spent = args;
        spent.spent = Some("sort".to_owned());
        let sorted = setup.sort_as(&spent, None, pending()).expect("sorted");
        assert_eq!(
            sorted.lines,
            [
                "call opus 2 ok",
                "sorted sort-1.md: keep 1 file 0 discard 0"
            ]
        );
        assert_eq!(setup.claude_calls().len(), 2);
        let why = setup
            .sort_as(&spent, None, pending())
            .expect_err("none left");
        assert!(
            why.contains("sort has no uncertain call in round 1"),
            "{why}"
        );
        spent.spent = Some("codex".to_owned());
        setup
            .sort_as(&spent, None, pending())
            .expect_err("not the judge");
    }

    const KEPT: &str = "B001 | KEEP | harm | a.rs:1 is wrong";

    /// #9990 acceptance 11: one blinded call decides every claim, by each reason
    /// there is. A claim two reviewers raised is told once and kept for both,
    /// and what is not kept leaves both files as the triage reads them.
    #[test]
    fn one_blinded_call_routes_every_claim_by_its_reason() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let shared = "shared leak\nsrc/a.rs:1\n";
        setup.reviewed(
            &clone,
            &format!("## 1. {shared}## 2. unmet\nb:2\n## 3. usual\nc:3\n## 4. ancient\nd:4\n"),
            &format!("## 1. mistaken\ne:5\n## 2. {shared}## 3. was so\nf:6\n## 4. small\ng:7\n"),
        );
        let brief = setup.record.with_extension("brief");
        let lines = "B001 | KEEP | harm | a\nB002 | KEEP | requirement | b\nB003 | KEEP | ordinary | c\nB004 | FILE | older | d\nB005 | DISCARD | false | e\nB006 | DISCARD | older | f\nB007 | DISCARD | minor | g";
        let (scratch, copy) = (clone.join(".git/scratch"), brief.clone());
        let read_brief = move || {
            let mut stages = listed(&scratch).into_iter();
            let stage = stages.find(|name| {
                name.starts_with("review-sort-") && scratch.join(name).join("brief.md").exists()
            });
            let brief = scratch.join(stage.expect("a stage")).join("brief.md");
            fs::copy(brief, &copy).expect("brief");
        };
        setup.claude_steps(&[after(read_brief, answers(lines))]);
        let outcome = setup.sort(&clone);
        assert_eq!(
            outcome.lines,
            [
                "call opus 1 ok",
                "file B004 ancient",
                "sorted sort-1.md: keep 3 file 1 discard 3"
            ]
        );
        let calls = setup.claude_calls();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(
            calls[0].contains("--model claude-opus-5-6")
                && calls[0].contains("--effort medium")
                && !calls[0].contains("--resume"),
            "{calls:?}"
        );
        let told = fs::read_to_string(&brief).expect("brief");
        assert_eq!(told.matches("shared leak").count(), 1);
        for hidden in ["codex", "sonnet", "blocking:", "Consumer"] {
            assert!(!told.contains(hidden), "{hidden}");
        }

        let files = round_inputs::trusted(&setup.dir()).expect("files");
        let sorted = record::read(&files, 1).expect("read").expect("claims");
        let ids = |route| {
            sorted
                .routed(route)
                .map(|claim| claim.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Route::Keep), ["B001", "B002", "B003"]);
        assert_eq!(ids(Route::File), ["B004"]);
        assert_eq!(ids(Route::Discard), ["B005", "B006", "B007"]);
        let left = |finder: &str| {
            let text = &files[&format!("findings-1-{finder}.md")];
            let kept = record::retained(&files, 1, finder, text).expect("retained");
            kept.lines()
                .filter(|line| line.starts_with("## "))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            left("codex"),
            [
                "## 1. blocking: shared leak",
                "## 2. blocking: unmet",
                "## 3. blocking: usual"
            ]
        );
        assert_eq!(left("sonnet"), ["## 2. blocking: shared leak"]);
    }

    /// #9990 acceptance 12: a call that did not start and a malformed answer is
    /// a failed call. After the retry and the substitute the claims go on
    /// unfiltered, and the same command again asks no one. The reader's own
    /// tests hold each malformed answer (`a_faulty_answer_on_one_claim_decides_nothing`).
    #[test]
    fn every_failed_judge_leaves_the_claims_unfiltered() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        // The substitute's own step is missing: it does not start.
        setup.claude_steps(&[answers(""), answers("Here it is:\nB001 | KEEP | harm | a")]);
        let outcome = setup.sort(&clone);
        assert_eq!(
            outcome.lines,
            [
                "call opus 1 failed",
                "call opus 2 failed",
                "call sonnet 1 failed",
                "unfiltered sort-1.md: keep 1 file 0 discard 0"
            ]
        );
        let calls = setup.claude_calls();
        assert!(
            calls[2].contains("--model claude-sonnet-5-6") && calls[2].contains("--effort high"),
            "{calls:?}"
        );
        assert_eq!(setup.sort(&clone).lines, [last(&outcome)]);
        assert_eq!(setup.claude_calls().len(), 3);
        assert!(read(&setup.dir(), "sort-1.md").contains(" unfiltered 1\n"));
    }

    /// #9990 acceptance 12: the retry's answer and the substitute's each count,
    /// and every call is charged once.
    #[test]
    fn a_retry_decides_for_a_failed_judge() {
        decided_after(1);
    }

    #[test]
    fn a_substitute_decides_for_a_judge_that_failed_twice() {
        decided_after(2);
    }

    fn decided_after(failures: usize) {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        let mut steps = vec![fails(); failures];
        steps.push(answers(KEPT));
        setup.claude_steps(&steps);
        let outcome = setup.sort(&clone);
        assert_eq!(last(&outcome), "sorted sort-1.md: keep 1 file 0 discard 0");
        assert_eq!(setup.sort(&clone).lines, [last(&outcome)]);
        let all = [
            ["sort opus 1 failed", "sort opus 2 ok", ""],
            [
                "sort opus 1 failed",
                "sort opus 2 failed",
                "sort sonnet 1 ok",
            ],
        ];
        let expected: Vec<&str> = all[failures - 1]
            .into_iter()
            .filter(|row| !row.is_empty())
            .collect();
        assert_eq!(charged(&setup)[2..], expected);
    }

    /// #9990 acceptance 12: a stop before a call and one during it spend none of
    /// the judge's calls, and a stop between two calls keeps the first.
    #[test]
    fn a_stop_spends_no_call_and_repeats_none() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        let args = setup.sorting_args(&clone);
        let begun = setup.world.scratch().join("begun");
        let mark = begun.clone();
        let slow: Step = Arc::new(move || {
            fs::write(&mark, "").expect("begun");
            Box::pin(pending())
        });

        setup.claude_steps(&[]);
        let before = setup.sort_as(&args, None, ready(())).expect("stopped");
        assert_eq!((before.code, last(&before)), (143, "stopped"));
        assert_eq!(setup.claude_calls(), Vec::<String>::new());

        setup.claude_steps(std::slice::from_ref(&slow));
        let during = setup
            .sort_as(&args, None, stop_when(begun.clone()))
            .expect("stopped");
        assert_eq!((during.code, last(&during)), (143, "stopped"));
        assert_eq!(setup.sorting_files(), Vec::<String>::new());

        // The first call ends with no answer, and the stop comes in the second.
        fs::remove_file(&begun).expect("begun");
        setup.claude_steps(&[fails(), slow]);
        let between = setup
            .sort_as(&args, None, stop_when(begun))
            .expect("stopped");
        assert_eq!(between.lines, ["call opus 1 failed", "stopped"]);
        assert_eq!(setup.sorting_files(), ["sort-1-opus-1.md"]);

        setup.claude_steps(&[answers(KEPT)]);
        assert_eq!(
            setup.sort(&clone).lines,
            [
                "call opus 2 ok",
                "sorted sort-1.md: keep 1 file 0 discard 0"
            ]
        );
        assert_eq!(
            charged(&setup)[2..],
            [
                "sort opus 1 stopped",
                "sort opus 1 failed",
                "sort opus 2 stopped",
                "sort opus 2 ok"
            ]
        );
    }

    /// #9990 acceptance 12: wherever the posting ends, the same command again
    /// posts what is missing, each file once, and asks no judge.
    #[test]
    fn an_unposted_record_is_posted_again_with_no_call() {
        posted_again(0);
        posted_again(1);
    }

    #[test]
    fn an_unposted_record_is_posted_again_with_no_call_after_two_posts() {
        posted_again(2);
    }

    fn posted_again(passes: u32) {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        setup.claude_steps(&[fails(), answers(KEPT)]);
        setup.refuse_posts_after(passes);
        let refused = setup.sort(&clone);
        assert_eq!(refused.code, 5, "{passes}: {:?}", refused.lines);
        {
            let mut state = setup.world.forge.state();
            state.before.remove("post_comment");
            state.denied.clear();
        }
        let again = setup.sort(&clone);
        assert_eq!(again.code, 0, "{passes}: {:?}", again.lines);
        assert_eq!(last(&again), "sorted sort-1.md: keep 1 file 0 discard 0");
        assert_eq!(setup.claude_calls().len(), 2, "{passes}");
        for file in ["sort-1-opus-1.md", "sort-1-opus-2.md", "sort-1.md"] {
            assert_eq!(setup.on_pr(&setup.prs[0], file), 1, "{passes} {file}");
        }
    }

    /// #9990 item 10: a login that ended spends no call and gives no answer.
    #[test]
    fn a_judge_not_signed_in_stops_the_sorting() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        let account = setup.world.scratch().join("account");
        fs::create_dir_all(&account).expect("account");
        fs::write(account.join("selection"), "work").expect("selection");
        setup.claude_steps(&[step(Reply::exits(1, "Not logged in"))]);
        let ended = setup
            .sort_as(
                &setup.sorting_args(&clone),
                Some(&EpicAccount::at(account)),
                pending(),
            )
            .expect("ended");
        assert_eq!(ended.code, 1, "{:?}", ended.lines);
        assert!(last(&ended).starts_with("infrastructure: account "));
        assert_eq!(setup.sorting_files(), Vec::<String>::new());
        setup.claude_steps(&[answers(KEPT)]);
        assert_eq!(setup.sort(&clone).lines[0], "call opus 1 ok");
    }

    /// `review-panel` of `role` and `round` with `calls`, each a reviewer, the
    /// clone its own.
    fn round_of(setup: &Setup, role: &str, round: u32, calls: &[(&str, &Path)]) -> ReviewPanelArgs {
        ReviewPanelArgs {
            run: setup.run.dir.clone(),
            step: "s1".to_owned(),
            role: role.to_owned(),
            round,
            prs: setup.prs.join(","),
            call: calls
                .iter()
                .flat_map(|(who, clone)| {
                    [
                        (*who).to_owned(),
                        setup.brief.display().to_string(),
                        clone.display().to_string(),
                    ]
                })
                .collect(),
            findings: None,
            answers: None,
            spent: Vec::new(),
            before: None,
            paths: None,
        }
    }

    /// Run the round with the fake CLIs, `call` in place of a reviewer's.
    fn panel_by(
        setup: &Setup,
        args: &ReviewPanelArgs,
        call: impl Fn(&ReviewCliArgs) -> Verb,
    ) -> Outcome {
        try_panel_by(setup, args, call).expect("a round")
    }

    fn try_panel_by(
        setup: &Setup,
        args: &ReviewPanelArgs,
        call: impl Fn(&ReviewCliArgs) -> Verb,
    ) -> Verb {
        review_panel(
            args,
            |args, dir, parts| in_turn(call, args, dir, parts),
            |sort| setup.sort_as(sort, None, pending()),
        )
    }

    fn run_panel(setup: &Setup, args: &ReviewPanelArgs) -> Verb {
        let pins = PanelPins::shipped().expect("shipped pins");
        try_panel_by(setup, args, |call| setup.outcome_with(call, &pins))
    }

    fn panel(setup: &Setup, args: &ReviewPanelArgs) -> Outcome {
        run_panel(setup, args).expect("a round")
    }

    /// The step's `review` log lines.
    fn review_lines(setup: &Setup) -> Vec<String> {
        let log = read(&setup.dir(), "log.md");
        log.lines()
            .filter_map(|line| line.split_once(" review: "))
            .map(|(_, text)| text.to_owned())
            .collect()
    }

    /// #9990 item 8: one command makes the round's calls and its sorting. A
    /// reviewer is out after its one retry, and the command again makes no call.
    #[test]
    fn a_round_goes_on_without_a_reviewer_that_failed_twice() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        setup.answer(&format!(
            "{}\n## 1. wrong\nsrc/a.rs:1\n## 2. small\nsrc/b.rs:2\nfindings: 2",
            setup.heads_line()
        ));
        setup.claude_steps(&[
            fails(),
            fails(),
            answers("B001 | KEEP | harm | a\nB002 | DISCARD | minor | b"),
        ]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let outcome = panel(&setup, &args);
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        assert_eq!(last(&outcome), "answered 1 ran codex failed sonnet");
        let left: Vec<&String> = outcome
            .lines
            .iter()
            .filter(|line| line.starts_with("## "))
            .collect();
        assert_eq!(left, ["## codex-1: blocking: wrong"]);
        // #9800: the round's one log line, whoever gives it again; another one
        // of the round is corrected where it stands.
        let line = "1 ran codex failed sonnet";
        assert_eq!(review_lines(&setup), [line]);
        setup.log("review", line);
        assert_eq!(review_lines(&setup), [line]);
        let log = read(&setup.dir(), "log.md");
        setup.step_file("log.md", &log.replace(line, "1 ran codex,sonnet failed -"));
        let again = panel(&setup, &args);
        assert_eq!(last(&again), last(&outcome));
        assert_eq!(setup.claude_calls().len(), 3);
        assert_eq!(read(&setup.dir(), "log.md"), log);
    }

    /// #10119: a reviewer whose retry's answer could not be posted and was set
    /// aside is asked again, also when the call that did so was stopped.
    #[test]
    fn a_retrys_answer_set_aside_leaves_its_reviewer_in_the_round() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let clean = format!("{}\nresult: none\nfindings: 0", setup.heads_line());
        setup.claude_steps(&[reviews(&clean)]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let mut call = setup.args(&clones[0], "review", "1");
        call.attempt = Some("2".to_owned());
        call.post = Some(setup.prs[0].clone());
        let [begin, _] = key_marks();
        setup.owed_finding(&call, &format!("the text `{begin}` is matched"));
        let running = setup.world.scratch().join("running");
        let mark = running.clone();
        setup.hook(move |_| {
            fs::write(&mark, "").expect("running");
            pending()
        });
        let stopped = setup
            .outcome_in(&setup.run, &call, stop_when(running))
            .expect("a call");
        assert_eq!(last(&stopped), "stopped", "{:?}", stopped.lines);
        assert!(!setup.dir().join("findings-1-codex.md").exists());
        setup.unhook();
        setup.answer(&clean);
        let outcome = panel(&setup, &args);
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        assert_eq!(last(&outcome), "answered 1 ran codex,sonnet failed -");
    }

    /// #10119: nobody sorts a round, or ends it, while such an answer is owed:
    /// its claims are not those of the answer that takes its place.
    #[test]
    fn a_round_that_owes_an_answer_with_a_key_mark_is_not_sorted() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let mut call = setup.args(&clones[0], "review", "1");
        call.post = Some(setup.prs[0].clone());
        let [begin, _] = key_marks();
        setup.owed_finding(&call, &format!("the text `{begin}` is matched"));
        let args = round_of(&setup, "review", 1, &[("sonnet", &clones[1])]);
        let sorting = setup.sorting_args(&clones[1]);
        for carried in [false, true] {
            if carried {
                let names = ["findings-1-codex.md".to_owned()];
                super::super::write_carried(&setup.dir(), &names).expect("carried");
            }
            let why = run_panel(&setup, &args).expect_err("refused");
            assert!(why.starts_with("round 1 is owed by codex"), "{why}");
            let why = setup
                .sort_as(&sorting, None, pending())
                .expect_err("refused");
            assert!(why.starts_with("findings-1-codex.md is owed"), "{why}");
        }
        assert!(!setup.dir().join("sort-1.md").exists());
    }

    /// #10119: the call that takes the place of such an answer is held as
    /// uncertain when its process is gone, and is not made again by itself.
    #[test]
    fn a_lost_call_after_an_answer_set_aside_is_uncertain() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let clean = format!("{}\nresult: none\nfindings: 0", setup.heads_line());
        setup.claude_steps(&[reviews(&clean)]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let mut call = setup.args(&clones[0], "review", "1");
        call.attempt = Some("2".to_owned());
        call.post = Some(setup.prs[0].clone());
        setup.owed_finding(&call, "x");
        for file in ["findings-1-codex.md", "owed-findings-1-codex.md"] {
            fs::remove_file(setup.dir().join(file)).expect("set aside");
        }
        let usage = read(&setup.dir(), "cli-usage.tsv");
        let row = usage.lines().last().expect("a row");
        let mut cells: Vec<&str> = row.split('\t').collect();
        assert_eq!(cells[14], "ok", "{row}");
        cells[14] = "lost";
        let later = "2099-01-01T00:00:00Z";
        (cells[12], cells[13]) = (later, later);
        let row = cells.join("\t");
        let record = format!("open\n{row}\nassignment 0123456789ab\n");
        setup.step_file(".cli-call-9-1-1", &record);
        let before = charged(&setup).len();
        let held = panel(&setup, &args);
        let line = "uncertain codex attempt 2 of ";
        assert!(
            held.lines.iter().any(|said| said.starts_with(line)),
            "{:?}",
            held.lines
        );
        assert_eq!(
            charged(&setup).len(),
            before + 2,
            "the lost one and sonnet's"
        );
        let done = panel(&setup, &spending(&args, &["codex"]));
        assert_eq!(last(&done), "answered 1 ran sonnet failed codex");
    }

    /// #10119: a judge's answer with a key mark is a failed call, whose file
    /// holds nothing of it and is posted. One that an older larch saved is
    /// refused with the way on.
    #[test]
    fn a_judges_answer_with_a_key_mark_is_a_failed_call() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        let [begin, _] = key_marks();
        let marked = format!("B001 | KEEP | harm | `{begin}` is matched");
        setup.claude_steps(&[answers(&marked), answers(KEPT)]);
        let outcome = setup.sort(&clone);
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        assert_eq!(last(&outcome), "sorted sort-1.md: keep 1 file 0 discard 0");
        let call = read(&setup.dir(), "sort-1-opus-1.md");
        assert!(call.contains("result: failed the answer's line 1 has the BEGIN mark"));
        assert!(!call.contains(&begin), "{call}");
        assert_eq!(setup.on_pr(&setup.prs[0], "sort-1-opus-1.md"), 1);

        let saved = read(&setup.dir(), "sort-1-opus-2.md");
        let (start, _) = saved.split_once("B001 | ").expect("a verdict");
        setup.step_file("sort-1-opus-1.md", &format!("{start}{marked}\n"));
        let args = setup.sorting_args(&clone);
        let why = setup.sort_as(&args, None, pending()).expect_err("refused");
        assert!(why.starts_with("sort-1-opus-1.md's line "), "{why}");
        assert!(why.contains("aside and run this again"), "{why}");
        assert!(!why.contains(&begin), "{why}");
        for file in ["sort-1-opus-1.md", "sort-1-opus-2.md", "sort-1.md"] {
            assert!(file == "sort-1-opus-2.md" || why.contains(file), "{why}");
            let path = setup.dir().join(file);
            fs::rename(&path, setup.dir().join(format!(".aside-{file}"))).expect("aside");
        }
        // Neither that call nor its record could be posted by the older larch.
        let mut state = setup.world.forge.state();
        let comments = &mut state.changes.get_mut(&setup.prs[0]).expect("pr").comments;
        comments.retain(|comment| !comment.body.contains("sort-1"));
        drop(state);
        for file in ["sort-1-opus-1.md", "sort-1-opus-2.md", "sort-1.md"] {
            fs::remove_dir_all(setup.dir().join("posting").join(file)).expect("no record");
        }
        setup.claude_steps(&[answers(KEPT)]);
        let again = setup.sort(&clone);
        assert_eq!(last(&again), "sorted sort-1.md: keep 1 file 0 discard 0");
    }

    /// The landing gate's verdict on the step at its heads now.
    fn gate(setup: &Setup) -> Outcome {
        set_test_forge(Some(setup.world.forge.clone()));
        let verdict = reviewed(&ReviewedArgs {
            run: setup.run.dir.clone(),
            step: "s1".to_owned(),
            prs: setup.prs.to_vec(),
            heads: vec![setup.head("low"), setup.head("up")],
            merged: Vec::new(),
            fetch: false,
        });
        set_test_forge(None);
        verdict.expect("a verdict")
    }

    /// #9990 acceptance 11 and 13: with both reviewers' answers there and the
    /// sorting left out, the command and the gate refuse. Sorted with every claim discarded, the round is clean, and an
    /// altered or lost record of it is not.
    #[test]
    fn only_a_sorted_round_is_clean() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let text = format!(
            "{}\n## 1. small\nsrc/a.rs:1\nfindings: 1",
            setup.heads_line()
        );
        setup.answer(&text);
        setup.claude_steps(&[reviews(&text), answers("B001 | DISCARD | minor | a")]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let pins = PanelPins::shipped().expect("shipped pins");
        let unsorted = review_panel(
            &args,
            |args, dir, parts| in_turn(|call| setup.outcome_with(call, &pins), args, dir, parts),
            |_| Ok(Outcome::ok(Vec::new())),
        )
        .map(|outcome| outcome.lines)
        .expect_err("not sorted");
        assert!(unsorted.contains("are not sorted"), "{unsorted}");
        let heads = setup.heads_line();
        setup.step_file(
            "triage-1.md",
            &format!("{heads}\nreviewers: codex sonnet\n"),
        );
        setup.step_file("findings-1.md", &format!("{heads}\n"));
        let blocked = |what: &str| {
            let verdict = gate(&setup);
            assert_ne!(verdict.code, 0, "{what}: {:?}", verdict.lines);
            verdict.lines.concat()
        };
        let unsorted = blocked("unsorted");
        assert!(unsorted.contains("are not sorted"), "{unsorted}");
        // A review with nothing left posts its two files.
        set_test_forge(Some(setup.world.forge.clone()));
        let sorted = panel(&setup, &args);
        assert_eq!(
            sorted.lines[sorted.lines.len() - 2..],
            [
                "sorted sort-1.md: keep 0 file 0 discard 1",
                "answered 1 ran codex,sonnet failed -"
            ]
        );
        let clean = gate(&setup);
        assert_eq!(clean.code, 0, "{:?}", clean.lines);

        let record = read(&setup.dir(), "sort-1.md");
        setup.step_file("sort-1.md", &record.replace("| minor |", "| false |"));
        blocked("altered");
        fs::remove_file(setup.dir().join("sort-1.md")).expect("record");
        blocked("lost");
    }

    /// The project of the setup's PRs moves to `to`, by number 7, as on the
    /// forge and in the run's table. Posted comments stay as they are.
    fn move_project(setup: &mut Setup, to: &str) {
        fn rekey<T>(map: &mut BTreeMap<String, T>, from: &str, to: &str) {
            for (key, value) in std::mem::take(map) {
                let rest = key
                    .strip_prefix(from)
                    .filter(|rest| rest.is_empty() || rest.starts_with(['#', '!', ':', '@']));
                let key = rest.map_or_else(|| key.clone(), |rest| format!("{to}{rest}"));
                map.insert(key, value);
            }
        }
        let from = project_of(&setup.prs[0]).expect("project").to_owned();
        let mut state = setup.world.forge.state();
        for change in state.changes.values_mut() {
            for project in [Some(&mut change.project), change.source_project.as_mut()] {
                if let Some(project) = project.filter(|project| **project == from) {
                    to.clone_into(project);
                }
            }
        }
        rekey(&mut state.changes, &from, to);
        rekey(&mut state.settings, &from, to);
        rekey(&mut state.sources, &from, to);
        rekey(&mut state.branches, &from, to);
        rekey(&mut state.merge_bases, &from, to);
        rekey(&mut state.contents, &from, to);
        let place = Moved {
            from: from.clone(),
            id: Some(7),
            to: Some(to.to_owned()),
        };
        state.moved_projects.insert(from.clone(), place);
        drop(state);
        for pr in &mut setup.prs {
            *pr = pr.replacen(&from, to, 1);
        }
        let mut table = setup.run.table().expect("table");
        table.get_mut("s1").expect("s1").mr = setup.prs.to_vec();
        setup.run.save_table(&table).expect("table");
    }

    /// #10130: a review posted before its repository moved, fetched into a run
    /// that has none of its files, passes the gate under the present name, and
    /// a check starts from the heads it read.
    #[test]
    fn a_review_posted_before_a_move_passes_the_gate_on_github() {
        moved_review_passes(ForgeKind::GitHub, "new/app");
    }

    #[test]
    fn a_review_posted_before_a_move_passes_the_gate_on_gitlab() {
        moved_review_passes(ForgeKind::GitLab, "new/sub/app");
    }

    fn moved_review_passes(kind: ForgeKind, to: &str) {
        let mut setup = setup(kind);
        let clones = [setup.clone(), setup.clone()];
        let clean = Some("result: none\n");
        setup.prepare(&setup.prepared(clean, clean), true);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        set_test_forge(Some(setup.world.forge.clone()));
        let ran = panel(&setup, &args);
        set_test_forge(None);
        assert_eq!(last(&ran), "answered 1 ran codex,sonnet failed -");
        assert_eq!(gate(&setup).code, 0);
        let record = read(&setup.dir(), "inputs-1.md");

        move_project(&mut setup, to);
        fs::remove_dir_all(setup.dir()).expect("removed");
        assert_ne!(gate(&setup).code, 0, "nothing to go by");
        set_test_forge(Some(setup.world.forge.clone()));
        let fetched = round_fetch(&RoundFetchArgs {
            run: setup.run.dir.clone(),
            step: "s1".to_owned(),
            prs: Vec::new(),
        });
        set_test_forge(None);
        let fetched = fetched.expect("fetched");
        assert_eq!(fetched.code, 0, "{:?}", fetched.lines);
        assert_eq!(read(&setup.dir(), "inputs-1.md"), record);
        let passed = gate(&setup);
        assert_eq!(passed.code, 0, "{:?}", passed.lines);

        let files = round_inputs::trusted(&setup.dir()).expect("files");
        let read = vec![setup.head("low"), setup.head("up")];
        assert_eq!(inputs::starting(&files, 2, 1, &setup.prs), Ok(Some(read)));
    }

    /// A fake Codex whose every call fails.
    fn no_codex(setup: &Setup) {
        setup.failing("codex", "");
    }

    /// #9990: with every reviewer out the round is unanswered, never clean, and
    /// Opus is owed: with it out too no one is left to ask.
    #[test]
    fn a_round_no_one_answered_is_not_clean() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        no_codex(&setup);
        setup.claude_steps(&[]);
        let ordinary = [("codex", &*clones[0]), ("sonnet", &*clones[1])];
        for (calls, end) in [
            (&ordinary[..], "ran - failed codex,sonnet missing opus"),
            (
                &[("opus", &*clones[0])],
                "ran - failed codex,sonnet,opus missing -",
            ),
        ] {
            let outcome = panel(&setup, &round_of(&setup, "review", 1, calls));
            assert_eq!(outcome.code, 2, "{:?}", outcome.lines);
            assert_eq!(last(&outcome), format!("unanswered 1 {end}"));
            assert_eq!(setup.sorting_files(), Vec::<String>::new());
        }
    }

    /// An operator's Fable that answered does not take Opus' place when both
    /// ordinary reviewers are out: what it found is sorted once, with Opus'.
    #[test]
    fn opus_stands_in_beside_an_added_reviewer_before_the_sorting() {
        let setup = setup(ForgeKind::GitHub);
        setup.log("note", "its review panel: codex sonnet fable");
        let clones = [setup.clone(), setup.clone(), setup.clone()];
        no_codex(&setup);
        let found = |title: &str| {
            reviews(&format!(
                "{}\n## 1. {title}\nsrc/a.rs:1\nfindings: 1",
                setup.heads_line()
            ))
        };
        let failed = fails();
        setup.claude_steps(&[
            failed.clone(),
            failed,
            found("of fable"),
            found("of opus"),
            answers("B001 | KEEP | harm | a\nB002 | KEEP | harm | b"),
        ]);
        let calls = [
            ("codex", &*clones[0]),
            ("sonnet", &*clones[1]),
            ("fable", &*clones[2]),
        ];
        let first = panel(&setup, &round_of(&setup, "review", 1, &calls));
        assert_eq!(first.code, 2, "{:?}", first.lines);
        assert_eq!(
            last(&first),
            "unanswered 1 ran fable failed codex,sonnet missing opus"
        );
        assert_eq!(setup.sorting_files(), Vec::<String>::new());
        assert_eq!(review_lines(&setup), [] as [String; 0]);

        let opus = round_of(&setup, "review", 1, &[("opus", &clones[0])]);
        let then = panel(&setup, &opus);
        assert_eq!(then.code, 0, "{:?}", then.lines);
        assert_eq!(last(&then), "answered 1 ran fable,opus failed codex,sonnet");
        assert_eq!(
            review_lines(&setup),
            ["1 ran fable,opus for codex,opus for sonnet failed codex,sonnet"]
        );
        let record = read(&setup.dir(), "sort-1.md");
        assert!(record.contains("sorted: claims 2 keep 2 "), "{record}");
    }

    /// An older answer that a failed retry dropped is no answer, as the
    /// agreement has it, wherever that call is recorded: with Sonnet out too,
    /// Fable's alone owes Opus' before anything is sorted. A `checked by:` line
    /// of the answer's own makes it no other's.
    #[test]
    fn an_answer_a_failed_retry_dropped_does_not_keep_opus_out() {
        dropped_answer_owes_opus(false, "");
    }

    #[test]
    fn an_answer_a_failed_retry_dropped_does_not_keep_opus_out_by_its_row() {
        dropped_answer_owes_opus(true, "checked by: fable\n");
    }

    fn dropped_answer_owes_opus(in_table: bool, line: &str) {
        const LATER: &str = "2099-01-01T00:00:00Z";
        let setup = setup(ForgeKind::GitHub);
        setup.log("note", "its review panel: codex sonnet fable");
        let clones = [setup.clone(), setup.clone()];
        let mut round = setup.prepared(Some(&format!("{line}result: none\n")), None);
        round.calls.truncate(1);
        round.inputs.panel.push("fable".to_owned());
        setup.prepare(&round, false);
        assert!(read(&setup.dir(), "findings-1-codex.md").contains(line));
        if in_table {
            let table = read(&setup.dir(), "cli-usage.tsv");
            let mut row: Vec<&str> = table.lines().last().expect("a row").split('\t').collect();
            (row[4], row[12], row[13], row[14]) = ("2", LATER, LATER, "failed");
            setup.step_file("cli-usage.tsv", &format!("{table}{}\n", row.join("\t")));
        } else {
            let record = read(&setup.dir(), "inputs-1.md");
            let (name, text) = inputs::ended_call(
                &record,
                (1, "codex"),
                ("codex", 2),
                (LATER, LATER),
                "failed",
            );
            setup.step_file(&name, &text);
        }
        let found = reviews(&format!(
            "{}\n## 1. wrong\nsrc/a.rs:1\nfindings: 1",
            setup.heads_line()
        ));
        let failed = fails();
        setup.claude_steps(&[failed.clone(), failed, found]);
        let calls = [("sonnet", &*clones[0]), ("fable", &*clones[1])];
        let first = panel(&setup, &round_of(&setup, "review", 1, &calls));
        assert_eq!(
            (first.code, last(&first)),
            (2, "unanswered 1 ran fable failed codex,sonnet missing opus"),
            "{:?}",
            first.lines
        );
        // Nor does Fable alone, called again, end the round.
        let again = panel(&setup, &round_of(&setup, "review", 1, &calls[1..]));
        assert_eq!(last(&again), last(&first));
        assert_eq!(setup.sorting_files(), Vec::<String>::new());
    }

    /// A review leaves out no reviewer of its panel: not a call the owner
    /// forgot, nor a panel no one recorded or that can't be read.
    #[test]
    fn a_review_owes_a_call_to_each_reviewer_of_its_panel() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        let refused = |calls: &[(&str, &Path)]| {
            review_panel(
                &round_of(&setup, "review", 1, calls),
                |_, _, _| panic!("no call"),
                |_| panic!("no sorting"),
            )
            .map(|outcome| outcome.lines)
            .expect_err("refused")
        };
        let why = refused(&[("codex", &clone)]);
        assert!(why.contains("round 1 is owed by sonnet"), "{why}");

        let log = setup.dir().join("log.md");
        for lost in [Some(b"".as_slice()), Some(b"\xff\xfe"), None] {
            match lost {
                Some(bytes) => fs::write(&log, bytes).expect("log"),
                None => fs::remove_file(&log).expect("log"),
            }
            let why = refused(&[("codex", &clone), ("sonnet", &clone.join("other"))]);
            assert!(why.contains("run `panel --step s1`"), "{why}");
            let one = setup
                .call(&setup.args(&clone, "review", "1"))
                .expect_err("no panel");
            assert!(one.contains("run `panel --step s1`"), "{one}");
        }
        assert!(!setup.started());
    }

    /// A failed first call that leaves no file of its end has its one retry
    /// here, never a third call.
    #[test]
    fn a_call_that_fails_with_no_file_is_made_twice_at_most() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let pr = setup.prs[0].clone();
        setup.step_file("session-codex.md", &format!("{THREAD}\n"));
        setup.own_comment(&pr, "session-codex.md", "abcd1234\n");
        setup.claude_steps(&[]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let pins = PanelPins::shipped().expect("shipped pins");
        let attempts = RefCell::new(Vec::new());
        let ended = panel_by(&setup, &args, |call| {
            if call.cli.as_deref() == Some("codex") {
                attempts.borrow_mut().extend(call.attempt.clone());
                assert!(attempts.borrow().len() < 3, "a third call");
            }
            setup.outcome_with(call, &pins)
        });
        assert_eq!(attempts.into_inner(), ["1", "2"]);
        assert_eq!(ended.code, 2, "{:?}", ended.lines);
        assert!(
            last(&ended).starts_with("unanswered 1 "),
            "{:?}",
            ended.lines
        );
        assert!(!setup.started());
    }

    /// A reviewer's file that changes while the judge reads its claims: the
    /// answer is charged and kept as the asked claims', and sorts no others.
    #[test]
    fn an_answer_is_bound_to_the_claims_the_judge_was_asked() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        let file = setup.dir().join("findings-1-codex.md");
        let text = fs::read_to_string(&file).expect("findings");
        let raised = file.clone();
        let edit = move || {
            let text = fs::read_to_string(&raised).expect("findings");
            fs::write(&raised, text.replace("wrong", "another defect")).expect("findings");
        };
        setup.claude_steps(&[after(edit, answers(KEPT))]);
        let why = setup
            .sort_as(&setup.sorting_args(&clone), None, pending())
            .map(|outcome| outcome.lines)
            .expect_err("other claims");
        assert!(
            why.contains("sort-1-opus-1.md sorted other claims"),
            "{why}"
        );
        assert_eq!(charged(&setup)[2..], ["sort opus 1 ok"]);
        assert_eq!(setup.sorting_files(), ["sort-1-opus-1.md"]);

        fs::write(&file, text).expect("restored");
        assert_eq!(
            setup.sort(&clone).lines,
            ["sorted sort-1.md: keep 1 file 0 discard 0"]
        );
        assert_eq!(setup.claude_calls().len(), 1);
    }

    /// Two processes that sort one round with a clone each make one call.
    #[test]
    fn a_round_is_sorted_by_one_process_at_a_time() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        setup.one_claim(&clones[0]);
        setup.claude_steps(&[answers(KEPT)]);
        let before = test_waits();
        setup
            .programs
            .first("claude", move || until_another_waits(before));
        let limits = cli_limits(|_| None).expect("limits");
        let path = format!("{}:/usr/bin:/bin", setup.bin.display());
        let environment = [(ChildEnvironment::Path, OsString::from(path))];
        let call = CallSetup {
            runner: &*setup.programs,
            pins: &PanelPins::shipped().expect("shipped pins"),
            limits: &limits,
            environment: &environment,
            codex_env_key: false,
            codex_route: larch_core::accounts::AccountRoute::Login,
            account: None,
        };
        let args = [
            setup.sorting_args(&clones[0]),
            setup.sorting_args(&clones[1]),
        ];
        let one = |args| {
            let forge = setup.world.dyn_forge();
            sort_findings(forge, &setup.run, args, (&call, &|_| Ok(())), pending())
        };
        let (first, second) = block_on(async { tokio::join!(one(&args[0]), one(&args[1])) });
        for ended in <[Verb; 2]>::from((first, second)) {
            assert_eq!(
                last(&ended.expect("sorted")),
                "sorted sort-1.md: keep 1 file 0 discard 0"
            );
        }
        assert_eq!(setup.claude_calls().len(), 1);
        assert_eq!(charged(&setup)[2..], ["sort opus 1 ok"]);
    }

    /// A login lost after the first call stops the next one before it starts:
    /// nothing is spent, and the sorting goes on from there.
    #[test]
    fn each_judge_is_called_only_while_its_login_serves() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        setup.claude_steps(&[fails(), answers(KEPT)]);
        let asked = Mutex::new(Vec::new());
        let admitted = |cli: Cli| {
            let count = {
                let mut asked = asked.lock().expect("asked");
                asked.push(cli);
                asked.len()
            };
            if count == 2 {
                return Err("infrastructure: account claude signed-out".to_owned());
            }
            Ok(())
        };
        let ended = setup
            .sort_admitted(&setup.sorting_args(&clone), None, &admitted, pending())
            .expect("ended");
        assert_eq!(ended.code, 1);
        assert_eq!(
            ended.lines,
            [
                "call opus 1 failed",
                "infrastructure: account claude signed-out"
            ]
        );
        assert_eq!(asked.into_inner().expect("asked"), [Cli::Opus, Cli::Opus]);
        assert_eq!(setup.claude_calls().len(), 1);
        assert_eq!(setup.sorting_files(), ["sort-1-opus-1.md"]);
        assert_eq!(setup.sort(&clone).lines[0], "call opus 2 ok");
    }

    /// The judge's clone holds nothing of who raised what: no reviewer's
    /// assignment or answer, an older larch's among them, and no earlier
    /// judge's. What is no call's stays, whatever it is called.
    #[test]
    fn the_judge_finds_no_other_calls_files() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.one_claim(&clone);
        let scratch = clone.join(".git/scratch");
        let others = [
            "review-notes",
            "review-review-1-codex-1-for-fable",
            "review-review-personal-notes-call1",
        ];
        for own in others {
            fs::create_dir_all(scratch.join(own)).expect("a directory of another form");
            fs::write(scratch.join(own).join("notes"), "mine\n").expect("notes");
        }
        for older in ["review-review-1-codex-1", "review-check-1-opus-2-for-codex"] {
            let output = scratch.join(format!("{older}.out"));
            fs::create_dir_all(scratch.join(older)).expect("stage");
            fs::create_dir_all(&output).expect("output");
            fs::write(output.join("answer.md"), "codex said so\n").expect("answer");
        }
        assert!(scratch.join("review-review-1-codex-1-call1.out").is_dir());
        let listed = setup.record.with_extension("listed");
        let (from, to) = (scratch.clone(), listed.clone());
        let list = move || {
            let mut names = fs::read_to_string(&to).unwrap_or_default();
            for name in super::super::listed(&from) {
                names.extend([name.as_str(), "\n"]);
            }
            fs::write(&to, names).expect("listed");
        };
        setup.claude_steps(&[after(list.clone(), fails()), after(list, answers(KEPT))]);
        setup.sort(&clone);
        assert_eq!(
            fs::read_to_string(&listed)
                .expect("listed")
                .lines()
                .collect::<Vec<_>>(),
            [
                &others[..],
                &[
                    "review-sort-1-opus-1-call1",
                    "review-sort-1-opus-1-call1.out",
                ],
                &others[..],
                &[
                    "review-sort-1-opus-2-call1",
                    "review-sort-1-opus-2-call1.out",
                ],
            ]
            .concat()
        );
        for own in others {
            let notes = fs::read_to_string(scratch.join(own).join("notes"));
            assert_eq!(notes.expect("kept"), "mine\n", "{own}");
        }
    }

    /// An older larch's substitute that may still run in the judge's clone, no
    /// answer of it there: the sorting is `busy`, no judge is asked, and the
    /// substitute's files stay until it answered.
    #[test]
    fn a_running_substitute_of_an_older_larch_keeps_its_files() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.prepared_claim();
        setup.claude_steps(&[answers(KEPT)]);
        let stage = clone.join(".git/scratch/review-check-1-opus-2-for-codex");
        let output = stage.with_extension("out");
        for dir in [&stage, &output] {
            fs::create_dir_all(dir).expect("a legacy directory");
        }
        // No time is left to wait.
        let limits = cli_limits(|name| name.ends_with("CLI_SECONDS").then(|| "7000".to_owned()))
            .expect("limits");
        let path = format!("{}:/usr/bin:/bin", setup.bin.display());
        let environment = [(ChildEnvironment::Path, OsString::from(path))];
        let call = CallSetup {
            runner: &*setup.programs,
            pins: &PanelPins::shipped().expect("shipped pins"),
            limits: &limits,
            environment: &environment,
            codex_env_key: false,
            codex_route: larch_core::accounts::AccountRoute::Login,
            account: None,
        };
        let busy = block_on(sort_findings(
            setup.world.dyn_forge(),
            &setup.run,
            &setup.sorting_args(&clone),
            (&call, &|_| Ok(())),
            pending(),
        ))
        .expect("busy");
        assert_eq!(busy.code, 1, "{:?}", busy.lines);
        assert!(
            last(&busy).starts_with("busy a call of an older larch runs in "),
            "{:?}",
            busy.lines
        );
        assert!(stage.is_dir() && output.is_dir());
        assert_eq!(setup.claude_calls(), Vec::<String>::new());
        fs::write(output.join("answer.md"), "").expect("answered");
        assert_eq!(setup.sort(&clone).lines[0], "call opus 1 ok");
        assert!(!stage.exists() && !output.exists());
    }

    /// A scratch that can't be listed whole, one a link leads out of the clone,
    /// and a call's name that is no directory, or one with a file no call
    /// writes: nothing is removed, and no judge is asked beside what may be left.
    #[test]
    fn a_scratch_that_is_not_surely_cleared_asks_no_judge() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        setup.one_claim(&clone);
        setup.claude_steps(&[answers(KEPT)]);
        let scratch = clone.join(".git/scratch");
        let stage = "review-review-1-codex-1-call1";
        let refused = |what: &str| {
            let why = setup
                .sort_as(&setup.sorting_args(&clone), None, pending())
                .map(|outcome| outcome.lines)
                .expect_err(what);
            assert_eq!(setup.claude_calls(), Vec::<String>::new(), "{what}");
            assert_eq!(setup.sorting_files(), Vec::<String>::new(), "{what}");
            why
        };
        let mode = |mode| fs::set_permissions(&scratch, fs::Permissions::from_mode(mode));
        mode(0o300).expect("no listing");
        let why = refused("unreadable");
        mode(0o700).expect("a listing");
        assert!(why.contains(".git/scratch: "), "{why}");
        assert!(scratch.join(stage).is_dir());

        let outside = setup.world.scratch().join("elsewhere");
        fs::rename(&scratch, &outside).expect("moved");
        symlink(&outside, &scratch).expect("a link");
        let why = refused("linked");
        assert!(why.contains("leads out of its clone by a link"), "{why}");
        assert!(outside.join(stage).is_dir());
        fs::remove_file(&scratch).expect("the link");
        fs::rename(&outside, &scratch).expect("back");

        let linked = scratch.join("review-check-9-opus-1-call1");
        symlink(&outside, &linked).expect("a link");
        let why = refused("a stage that is a link");
        assert!(why.contains("is no directory"), "{why}");
        fs::remove_file(&linked).expect("the link");

        let own = scratch.join("review-check-9-opus-1-call1");
        fs::create_dir_all(&own).expect("a directory of the user's");
        fs::write(own.join("heads"), "").expect("a call's file");
        fs::write(own.join("notes.md"), "mine\n").expect("notes");
        let why = refused("a directory of another's");
        assert!(why.contains("notes.md is in a directory with"), "{why}");
        assert_eq!(
            fs::read_to_string(own.join("notes.md")).expect("kept"),
            "mine\n"
        );
        assert!(scratch.join(stage).is_dir());
        fs::remove_dir_all(&own).expect("moved out");
        assert_eq!(setup.sort(&clone).lines[0], "call opus 1 ok");
    }

    /// #9990 item 10: a stop, a refusal such as a login that ended, and an
    /// unposted answer each end the round before the sorting, by their own exit.
    /// The command again makes only the call that did not end.
    #[test]
    fn a_round_stopped_in_a_call_goes_on_from_there() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        setup.answer(&format!(
            "{}\n## 1. wrong\nsrc/a.rs:1\nfindings: 1",
            setup.heads_line()
        ));
        let clean = format!("{}\nresult: none\nfindings: 0", setup.heads_line());
        setup.claude_steps(&[reviews(&clean), answers(KEPT)]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let pins = PanelPins::shipped().expect("shipped pins");
        for (code, word) in [(143, "stopped"), (1, "unfinished"), (5, "unconfirmed")] {
            let ended = panel_by(&setup, &args, |call| {
                if call.cli.as_deref() == Some("sonnet") {
                    Ok(Outcome::with_code(vec!["it ended".to_owned()], code))
                } else {
                    setup.outcome_with(call, &pins)
                }
            });
            assert_eq!(ended.code, code, "{:?}", ended.lines);
            assert!(last(&ended).starts_with(word), "{:?}", ended.lines);
            assert_eq!(setup.sorting_files(), Vec::<String>::new());
            assert_eq!(charged(&setup), ["review codex 1 ok"], "{word}");
        }
        let outcome = panel(&setup, &args);
        assert_eq!(last(&outcome), "answered 1 ran codex,sonnet failed -");
        assert_eq!(
            charged(&setup),
            ["review codex 1 ok", "review sonnet 1 ok", "sort opus 1 ok"]
        );
    }

    /// The panel's round `args`, its process gone in the Claude call that `cut`
    /// is told of: each of Claude's calls before it ends by itself.
    fn cut_panel(setup: &Setup, args: &ReviewPanelArgs, cut: &tokio::sync::Notify) {
        let gone = Cell::new(false);
        panel_by(setup, args, |call| {
            // Nothing of a process that is gone starts another call.
            let ended = if gone.get() {
                None
            } else {
                setup.outcome_unless(call, cut)
            };
            ended.unwrap_or_else(|| {
                gone.set(true);
                Ok(Outcome::with_code(vec!["cut off".to_owned()], 143))
            })
        });
        assert!(gone.get(), "no call was cut off");
    }

    /// A step that tells `launched` and then never ends.
    fn hangs(launched: &Arc<tokio::sync::Notify>) -> Step {
        let launched = Arc::clone(launched);
        Arc::new(move || {
            launched.notify_one();
            Box::pin(pending())
        })
    }

    /// #10100: a reviewer's call cut off after its launch is not made again by
    /// itself: the others go on and the round is held, until the owner counts
    /// the call as a failed attempt; a spent retry leaves the reviewer out.
    #[test]
    fn a_reviewers_call_cut_off_is_not_made_again_by_itself() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let clean = format!("{}\nresult: none\nfindings: 0", setup.heads_line());
        setup.answer(&clean);
        let launched = Arc::new(tokio::sync::Notify::new());
        setup.claude_steps(&[hangs(&launched)]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("sonnet", &clones[0]), ("codex", &clones[1])],
        );
        let spent = |who: &[&str]| ReviewPanelArgs {
            spent: who.iter().map(|who| (*who).to_owned()).collect(),
            ..args.clone()
        };
        cut_panel(&setup, &args, &launched);
        for _ in 0..2 {
            let held = panel(&setup, &args);
            assert_eq!(held.code, 7, "{:?}", held.lines);
            let line = last(&held);
            assert!(line.starts_with("uncertain sonnet attempt 1 of "), "{line}");
            assert!(line.contains("`--spent sonnet`"), "{line}");
        }
        assert_eq!(setup.claude_calls().len(), 1, "no attempt is paid twice");
        assert_eq!(
            charged(&setup),
            ["review sonnet 1 lost", "review codex 1 ok"]
        );
        for who in [&["codex"][..], &["sonnet", "codex"], &["sonnet", "sonnet"]] {
            let refused = run_panel(&setup, &spent(who)).expect_err("no such call");
            assert!(
                refused.contains("has no uncertain call in round 1"),
                "{refused}"
            );
        }
        assert_eq!(panel(&setup, &args).code, 7, "a refusal counts none");
        setup.claude_steps(&[hangs(&launched)]);
        cut_panel(&setup, &spent(&["sonnet"]), &launched);
        let held = panel(&setup, &args);
        assert!(
            last(&held).starts_with("uncertain sonnet attempt 2 of "),
            "{:?}",
            held.lines
        );
        let done = panel(&setup, &spent(&["sonnet"]));
        assert_eq!(last(&done), "answered 1 ran codex failed sonnet");
        assert_eq!(setup.claude_calls().len(), 1);
        assert_eq!(review_lines(&setup), ["1 ran codex failed sonnet"]);
    }

    /// A check round 2 by `calls`, of round 1's two findings, one of Codex and
    /// one of Sonnet.
    fn check_of(setup: &Setup, calls: &[(&str, &Path)]) -> ReviewPanelArgs {
        let heads = setup.heads_line();
        for (cli, title) in [("codex", "one"), ("sonnet", "two")] {
            setup.step_file(
                &format!("findings-1-{cli}.md"),
                &format!("{heads}\n## 1. blocking: {title}\n"),
            );
        }
        let triage =
            "## 1. accepted: one\nraised: codex-1\n## 2. accepted: two\nraised: sonnet-1\n";
        setup.step_file("triage-1.md", triage);
        let list = "## 1. blocking: one\n## 2. blocking: two\n";
        ReviewPanelArgs {
            findings: Some(setup.findings(list)),
            before: Some(format!("{},{}", setup.head("low"), setup.head("up"))),
            ..round_of(setup, "check", 2, calls)
        }
    }

    /// A checker's answer that settles finding `number`.
    fn settles(setup: &Setup, number: u32) -> String {
        let heads = setup.heads_line();
        format!("{heads}\nsettled: {number}\nlater: none\nopen: 0   new: 0")
    }

    /// #10115: the command makes no call of a round that a later one passed,
    /// and says why for each reviewer; the round it is run as again does.
    #[test]
    fn a_passed_round_pays_for_no_call() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let calls = [("codex:1", &*clones[0]), ("sonnet:2", &*clones[1])];
        let review = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let check = check_of(&setup, &calls);
        for cli in ["codex", "sonnet"] {
            fs::remove_file(setup.dir().join(format!("findings-1-{cli}.md"))).expect("removed");
        }
        setup.step_file("round-3", "");
        for (args, passed) in [
            (&review, "round 1 was passed by round 3"),
            (&check, "round 2 was passed by round 3"),
        ] {
            let refused = panel(&setup, args);
            assert_eq!(refused.code, 1, "{:?}", refused.lines);
            assert!(last(&refused).starts_with("unfinished: "), "{refused:?}");
            for cli in ["codex", "sonnet"] {
                let said = |line: &&String| line.contains(passed) && line.contains(cli);
                assert_eq!(
                    refused.lines.iter().filter(said).count(),
                    1,
                    "{:?}",
                    refused.lines
                );
            }
        }
        assert!(!setup.started(), "Codex was called");
        assert!(setup.claude_calls().is_empty(), "Sonnet was called");
        let usage = setup.dir().join("cli-usage.tsv");
        assert!(!usage.exists(), "no attempt spent");
        assert!(review_lines(&setup).is_empty(), "no round ran");
    }

    /// `args`, counting the lost call of each of `who`.
    fn spending(args: &ReviewPanelArgs, who: &[&str]) -> ReviewPanelArgs {
        ReviewPanelArgs {
            spent: who.iter().map(|who| (*who).to_owned()).collect(),
            ..args.clone()
        }
    }

    /// Settle the lost calls, and forget whose part each filled, as an older
    /// larch or a run they were carried from leaves them.
    fn forget_parts(setup: &Setup) {
        assert_eq!(settle(&setup.dir()).unsettled, [] as [String; 0]);
        let mut parts = listed(&setup.dir());
        parts.retain(|name| name.starts_with(".cli-lost-"));
        assert!(!parts.is_empty(), "no part was kept");
        for name in parts {
            fs::remove_file(setup.dir().join(name)).expect("a part");
        }
    }

    /// The round's `uncertain` lines.
    fn held_lines(held: &Outcome) -> Vec<&String> {
        assert_eq!(held.code, 7, "{:?}", held.lines);
        let lines = held.lines.iter();
        lines
            .filter(|line| line.starts_with("uncertain "))
            .collect()
    }

    /// #10100: a check's lost call holds its own part alone, though its CLI
    /// stands in for another reviewer too, whose call goes on.
    #[test]
    fn a_checkers_call_cut_off_is_not_made_again_by_itself() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let calls = [
            ("opus/codex:1", &*clones[0]),
            ("opus/sonnet:2", &*clones[1]),
        ];
        let args = check_of(&setup, &calls);
        let launched = Arc::new(tokio::sync::Notify::new());
        setup.claude_steps(&[
            hangs(&launched),
            reviews(&settles(&setup, 2)),
            reviews(&settles(&setup, 1)),
        ]);
        cut_panel(&setup, &args, &launched);
        for _ in 0..2 {
            let held = panel(&setup, &args);
            let lines = held_lines(&held);
            assert_eq!(lines.len(), 1, "{lines:?}");
            assert!(
                lines[0].starts_with("uncertain codex attempt 1 of "),
                "{lines:?}"
            );
        }
        assert_eq!(setup.claude_calls().len(), 2, "no attempt is paid twice");
        // A command that does not ask for its part is not held by it.
        let other = panel(&setup, &check_of(&setup, &calls[1..]));
        assert_eq!(other.code, 2, "{:?}", other.lines);
        run_panel(&setup, &spending(&args, &["sonnet"])).expect_err("codex's call");
        let done = panel(&setup, &spending(&args, &["codex"]));
        assert_eq!(last(&done), "answered 2 ran codex,sonnet failed -");
        assert_eq!(
            charged(&setup),
            ["check opus 1 lost", "check opus 1 ok", "check opus 2 ok"]
        );
    }

    /// #10100: of two calls of one CLI cut off together, each `--spent` counts
    /// its reviewer's own attempt, in either order, and by the attempt due where
    /// nothing says whose part a call filled.
    #[test]
    fn a_spent_checkers_call_is_its_reviewers_own() {
        spent_call_counted(["codex", "sonnet"], true);
    }

    #[test]
    fn a_spent_checkers_call_is_its_reviewers_own_with_no_part_recorded() {
        spent_call_counted(["sonnet", "codex"], false);
    }

    fn spent_call_counted(order: [&str; 2], recorded: bool) {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let calls = [
            ("opus/codex:1", &*clones[0]),
            ("opus/sonnet:2", &*clones[1]),
        ];
        let args = check_of(&setup, &calls);
        let launched = Arc::new(tokio::sync::Notify::new());
        // Codex's part is at its retry, Sonnet's at its first attempt.
        setup.claude_steps(&[
            fails(),
            hangs(&launched),
            hangs(&launched),
            reviews(&settles(&setup, 2)),
        ]);
        panel_by(&setup, &args, |call| {
            setup
                .outcome_unless(call, &launched)
                .unwrap_or_else(|| Ok(Outcome::with_code(Vec::new(), 143)))
        });
        if !recorded {
            forget_parts(&setup);
        }
        let held = panel(&setup, &args);
        let lines = held_lines(&held);
        assert_eq!(lines.len(), 2, "{lines:?}");
        for word in ["codex attempt 2 of ", "sonnet attempt 1 of "] {
            let word = format!("uncertain {word}");
            assert!(
                lines.iter().any(|line| line.starts_with(&word)),
                "{lines:?}"
            );
        }
        let done = panel(&setup, &spending(&args, &order));
        assert_eq!(
            last(&done),
            "unanswered 2 ran sonnet failed - missing codex",
            "{order:?}"
        );
        let mut calls = charged(&setup);
        calls.sort();
        assert_eq!(
            calls,
            [
                "check opus 1 failed",
                "check opus 1 lost",
                "check opus 2 lost",
                "check opus 2 ok"
            ]
        );
    }

    /// #10100: a lost call that may be of either of two parts has one line that
    /// names both, and `--spent` takes one of them.
    #[test]
    fn a_lost_call_of_no_recorded_part_holds_each_it_may_be_of() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let calls = [
            ("opus/codex:1", &*clones[0]),
            ("opus/sonnet:2", &*clones[1]),
        ];
        let args = check_of(&setup, &calls);
        let launched = Arc::new(tokio::sync::Notify::new());
        setup.claude_steps(&[
            hangs(&launched),
            reviews(&settles(&setup, 1)),
            reviews(&settles(&setup, 2)),
        ]);
        cut_panel(&setup, &args, &launched);
        forget_parts(&setup);
        let both = spending(&args, &["codex", "sonnet"]);
        run_panel(&setup, &both).expect_err("one call, two reviewers");
        let held = panel(&setup, &args);
        let lines = held_lines(&held);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("uncertain codex,sonnet attempt 1 of ")
                && lines[0].contains("`--spent` of exactly one of codex,sonnet"),
            "{lines:?}"
        );
        assert_eq!(setup.claude_calls().len(), 1);
        let done = panel(&setup, &spending(&args, &["sonnet"]));
        assert_eq!(last(&done), "answered 2 ran codex,sonnet failed -");
        assert_eq!(
            charged(&setup),
            ["check opus 1 lost", "check opus 1 ok", "check opus 2 ok"]
        );
    }

    /// Make `call`, its process gone once its answer was saved: it posted
    /// nothing, and its record is as it was when its CLI started.
    fn cut_once_saved(setup: &Setup, call: &ReviewCliArgs) -> Outcome {
        let reviewer = call.for_cli.as_ref().or(call.cli.as_ref()).expect("whose");
        let named = |value: &Option<String>| value.clone().expect("named");
        // What a reviewer's first call posts before its CLI starts: its part.
        let part = format!("inputs-{}-{reviewer}.md", named(&call.round));
        let owes_part = setup.on_pr(&setup.prs[0], &part) == 0;
        setup.refuse_posts_after(u32::from(owes_part));
        let ended = setup.outcome(call);
        assert_eq!(ended.code, 5, "{:?}", ended.lines);
        let dir = setup.dir();
        let file = format!(
            "inputs-{}-{reviewer}-{}-{}-",
            named(&call.round),
            named(&call.cli),
            named(&call.attempt)
        );
        for name in listed(&dir) {
            if name.starts_with(&file) {
                fs::remove_file(dir.join(name)).expect("the end");
            }
        }
        let usage = read(&dir, "cli-usage.tsv");
        let (before, row) = usage.trim_end().rsplit_once('\n').expect("a row");
        setup.step_file("cli-usage.tsv", &format!("{before}\n"));
        let row = row.replace("\tok\t", "\tlost\t");
        let whose = call
            .for_cli
            .as_ref()
            .map_or_else(String::new, |of| format!(" for {of}"));
        let record = format!("open\n{row}\nassignment 0123456789ab{whose}\n");
        setup.step_file(".cli-call-9-1-1", &record);
        let mut state = setup.world.forge.state();
        state.before.remove("post_comment");
        state.denied.clear();
        drop(state);
        Outcome::with_code(Vec::new(), 143)
    }

    /// #10100: a retry whose answer was saved before its process was gone is
    /// answered: it is neither held, counted as failed nor made again.
    #[test]
    fn a_saved_answer_of_a_cut_off_retry_is_used() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let clean = format!("{}\nresult: none\nfindings: 0", setup.heads_line());
        setup.answer(&clean);
        setup.claude_steps(&[fails(), reviews(&clean)]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        panel_by(&setup, &args, |call| {
            if call.attempt.as_deref() == Some("2") {
                Ok(cut_once_saved(&setup, call))
            } else {
                Ok(setup.outcome(call))
            }
        });
        let refused = run_panel(&setup, &spending(&args, &["sonnet"])).expect_err("answered");
        assert!(
            refused.contains("sonnet has no uncertain call"),
            "{refused}"
        );
        let done = panel(&setup, &args);
        assert_eq!(done.code, 0, "{:?}", done.lines);
        assert_eq!(last(&done), "answered 1 ran codex,sonnet failed -");
        assert_eq!(setup.claude_calls().len(), 2);
        assert_eq!(
            charged(&setup),
            [
                "review codex 1 ok",
                "review sonnet 1 failed",
                "review sonnet 2 lost"
            ]
        );
        assert_eq!(setup.on_pr(&setup.prs[0], "findings-1-sonnet.md"), 1);
    }

    /// #10115: a call cut off in a round that a later one passed is neither
    /// held nor counted by `--spent`, and an answer saved there is still posted.
    #[test]
    fn a_call_cut_off_in_a_passed_round_spends_no_attempt() {
        cut_off_call_spends_none(&[]);
    }

    #[test]
    fn a_call_cut_off_in_a_passed_round_spends_no_attempt_when_told_to() {
        cut_off_call_spends_none(&["sonnet"]);
    }

    fn cut_off_call_spends_none(who: &[&str]) {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        setup.answer(&format!(
            "{}\nresult: none\nfindings: 0",
            setup.heads_line()
        ));
        let launched = Arc::new(tokio::sync::Notify::new());
        setup.claude_steps(&[hangs(&launched)]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("sonnet", &clones[0]), ("codex", &clones[1])],
        );
        panel_by(&setup, &args, |call| {
            if call.cli.as_deref() == Some("codex") {
                return Ok(cut_once_saved(&setup, call));
            }
            setup
                .outcome_unless(call, &launched)
                .unwrap_or_else(|| Ok(Outcome::with_code(Vec::new(), 143)))
        });
        assert_eq!(setup.on_pr(&setup.prs[0], "findings-1-codex.md"), 0);
        setup.step_file("round-2", "");

        let refused = panel(&setup, &spending(&args, who));
        assert_eq!(refused.code, 1, "{:?}", refused.lines);
        assert!(last(&refused).starts_with("unfinished: "), "{refused:?}");
        let said = |line: &String| {
            line.contains("round 1 was passed by round 2") && line.contains("sonnet")
        };
        assert!(refused.lines.iter().any(said), "{:?}", refused.lines);
        assert!(
            !refused.lines.iter().any(|line| line.contains("--spent")),
            "{:?}",
            refused.lines
        );
        assert_eq!(setup.on_pr(&setup.prs[0], "findings-1-codex.md"), 1);
        let ends: Vec<String> = (listed(&setup.dir()).into_iter())
            .filter(|name| name.starts_with("inputs-1-sonnet-"))
            .collect();
        assert_eq!(ends, [] as [String; 0], "no attempt spent");
        assert_eq!(setup.claude_calls().len(), 1, "Sonnet was called again");
    }

    #[derive(Parser)]
    struct ChecksCli {
        #[command(flatten)]
        args: ChecksArgs,
    }

    /// #10100: a substitute's check whose answer was saved before its process was
    /// gone goes through `checks merge`.
    #[test]
    fn a_saved_answer_of_a_cut_off_check_is_merged() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        setup.answer(&settles(&setup, 1));
        let own = [("codex:1", &*clones[0]), ("sonnet:2", &*clones[1])];
        setup.claude_steps(&[]);
        let missing = panel(&setup, &check_of(&setup, &own));
        assert_eq!(missing.code, 2, "{:?}", missing.lines);
        setup.claude_steps(&[reviews(&settles(&setup, 2))]);
        let args = check_of(&setup, &[own[0], ("codex/sonnet:2", &clones[1])]);
        panel_by(&setup, &args, |call| {
            if call.only.as_deref() == Some("1") {
                return Ok(setup.outcome(call));
            }
            setup.answer(&settles(&setup, 2));
            Ok(cut_once_saved(&setup, call))
        });
        let made = charged(&setup).len();
        let done = panel(&setup, &args);
        assert_eq!(done.code, 0, "{:?}", done.lines);
        assert_eq!(last(&done), "answered 2 ran codex,sonnet failed -");
        let calls = charged(&setup);
        assert_eq!(calls.len(), made + 1, "{calls:?}");
        assert!(calls[made].ends_with(" 1 lost"), "{calls:?}");
        merges(&setup);
    }

    /// #10100: a reviewer's own check gone after its usage row, as it posts its
    /// Codex total, goes through `checks merge` with no CLI started again.
    #[test]
    fn a_check_cut_off_after_its_usage_row_is_merged() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        setup.answer(&settles(&setup, 1));
        let own = [("sonnet:2", &*clones[0]), ("codex:1", &*clones[1])];
        setup.claude_steps(&[reviews(&settles(&setup, 2))]);
        let args = check_of(&setup, &own);
        panel_by(&setup, &args, |call| {
            if call.only.as_deref() != Some("1") {
                return Ok(setup.outcome(call));
            }
            let rows = charged(&setup).len();
            let usage = setup.dir().join("cli-usage.tsv");
            gone_at_post_past(&setup.world.forge, usage, rows + 1);
            catch_unwind(AssertUnwindSafe(|| setup.outcome(call))).expect_err("gone");
            assert_eq!(charged(&setup).len(), rows + 1);
            Ok(Outcome::with_code(Vec::new(), 143))
        });
        let made = charged(&setup);
        assert!(made.last().is_some_and(|row| row == "check codex 1 ok"));
        let done = panel(&setup, &args);
        assert_eq!(done.code, 0, "{:?}", done.lines);
        assert_eq!(charged(&setup), made);
        merges(&setup);
    }

    /// The process is gone, unwound, at the first post made once `usage` has
    /// `rows` rows.
    fn gone_at_post_past(forge: &Arc<FakeRunForge>, usage: PathBuf, rows: usize) {
        let next = Arc::clone(forge);
        let hook = CallHook(Box::new(move || {
            let text = fs::read_to_string(&usage).unwrap_or_default();
            assert!(text.lines().count() <= rows, "the process is gone");
            gone_at_post_past(&next, usage, rows);
        }));
        forge.state().before.insert("post_comment".to_owned(), hook);
    }

    /// `checks merge` takes the answers of check round 2.
    fn merges(setup: &Setup) {
        let dir = setup.dir().display().to_string();
        let line = [
            "checks", "merge", "--dir", &dir, "--round", "1", "--into", "2", "codex", "sonnet",
        ];
        let merge = ChecksCli::try_parse_from(line).expect("parses");
        let merged = checks::checks(&merge.args).expect("merged");
        assert_eq!(merged.lines[0], "wrote findings-2.md");
    }

    /// #10100: while the usage file can't be written, a failed call of the same
    /// CLI, attempt and second as a lost one does not take its hold, whichever
    /// record comes first.
    #[test]
    fn a_failed_call_never_takes_a_lost_ones_hold_of_sonnet() {
        lost_call_held("1-1-1", "9-1-1", "sonnet");
    }

    #[test]
    fn a_failed_call_after_a_lost_one_never_takes_its_hold_of_sonnet() {
        lost_call_held("9-1-1", "1-1-1", "sonnet");
    }

    #[test]
    fn a_failed_call_never_takes_a_lost_ones_hold_of_codex() {
        lost_call_held("1-1-1", "9-1-1", "codex");
    }

    #[test]
    fn a_failed_call_after_a_lost_one_never_takes_its_hold_of_codex() {
        lost_call_held("9-1-1", "1-1-1", "codex");
    }

    fn lost_call_held(failed: &str, lost: &str, held_part: &str) {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let calls = [
            ("opus/codex:1", &*clones[0]),
            ("opus/sonnet:2", &*clones[1]),
        ];
        let args = check_of(&setup, &calls);
        let launched = Arc::new(tokio::sync::Notify::new());
        let (other, number) = if held_part == "sonnet" {
            ("codex", 1)
        } else {
            ("sonnet", 2)
        };
        setup.claude_steps(&[hangs(&launched), reviews(&settles(&setup, number))]);
        cut_panel(&setup, &args, &launched);
        let dir = setup.dir();
        let mut records = listed(&dir);
        records.retain(|name| name.starts_with(".cli-call-"));
        assert_eq!(records.len(), 1, "{records:?}");
        let record = read(&dir, &records[0]);
        let row = record.lines().nth(1).expect("a row");
        fs::remove_file(dir.join(&records[0])).expect("the record");
        let ended = row.replace("\tlost\t", "\tfailed\t");
        for (name, text) in [
            (
                failed,
                format!("ended\n{ended}\nassignment 0123456789ab for {other}\n"),
            ),
            (
                lost,
                format!("open\n{row}\nassignment 0123456789ab for {held_part}\n"),
            ),
        ] {
            setup.step_file(&format!(".cli-call-{name}"), &text);
        }
        setup.step_file("cli-usage.tsv", &format!("{USAGE_HEADER}\n"));
        let mode = fs::Permissions::from_mode(0o444);
        fs::set_permissions(dir.join("cli-usage.tsv"), mode).expect("read-only");
        for _ in 0..2 {
            let held = panel(&setup, &args);
            let lines = held_lines(&held);
            assert_eq!(lines.len(), 1, "{lines:?}");
            let start = format!("uncertain {held_part} attempt 1 of ");
            assert!(lines[0].starts_with(&start), "{failed}: {lines:?}");
        }
        assert_eq!(setup.claude_calls().len(), 2, "{failed}: {held_part}");
    }

    /// #10100: the judge's call cut off within `review-panel` holds the round,
    /// and `--spent sort` lets the next attempt sort it.
    #[test]
    fn a_judges_call_cut_off_in_a_round_holds_it() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let text = format!(
            "{}\n## 1. wrong\nsrc/a.rs:1\nfindings: 1",
            setup.heads_line()
        );
        setup.answer(&text);
        let launched = Arc::new(tokio::sync::Notify::new());
        setup.claude_steps(&[reviews(&text), hangs(&launched), answers(KEPT)]);
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let gone = review_panel(
            &args,
            |args, dir, parts| in_turn(|call| Ok(setup.outcome(call)), args, dir, parts),
            |sort| {
                setup.cut_off(sort, &launched);
                Ok(Outcome::with_code(Vec::new(), 143))
            },
        )
        .expect("a round");
        assert_eq!(gone.code, 143, "{:?}", gone.lines);
        for _ in 0..2 {
            let held = panel(&setup, &args);
            assert_eq!(held.code, 7, "{:?}", held.lines);
            let line = last(&held);
            assert!(line.starts_with("uncertain sort attempt 1 of "), "{line}");
        }
        assert_eq!(setup.claude_calls().len(), 2, "one review, one judge");
        assert_eq!(review_lines(&setup), [] as [String; 0]);
        let done = panel(&setup, &spending(&args, &["sort"]));
        assert_eq!(done.code, 0, "{:?}", done.lines);
        assert!(
            done.lines.contains(&"call opus 2 ok".to_owned()),
            "{:?}",
            done.lines
        );
        assert_eq!(last(&done), "answered 1 ran codex,sonnet failed -");
        assert_eq!(charged(&setup)[2..], ["sort opus 1 lost", "sort opus 2 ok"]);
    }

    /// #9990: a check is answered only once each planned checker, or its
    /// substitute, answered, and a new finding in it is sorted.
    #[test]
    fn a_check_waits_for_each_checker_or_its_substitute() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [setup.clone(), setup.clone()];
        let heads = setup.heads_line();
        for (cli, title) in [("codex", "one"), ("sonnet", "two")] {
            setup.step_file(
                &format!("findings-1-{cli}.md"),
                &format!("{heads}\n## 1. blocking: {title}\n"),
            );
        }
        let triage =
            "## 1. accepted: one\nraised: codex-1\n## 2. accepted: two\nraised: sonnet-1\n";
        setup.step_file("triage-1.md", triage);
        let list = setup.findings("## 1. blocking: one\n## 2. blocking: two\n");
        let check = |calls: &[(&str, &Path)]| ReviewPanelArgs {
            findings: Some(list.clone()),
            before: Some(format!("{},{}", setup.head("low"), setup.head("up"))),
            ..round_of(&setup, "check", 2, calls)
        };
        setup.answer(&format!(
            "{heads}\nsettled: 1\nlater: none\n## 3. worse (new)\nsrc/a.rs:1\nopen: 0   new: 1"
        ));
        setup.claude_steps(&[]);
        let own = check(&[("codex:1", &clones[0]), ("sonnet:2", &clones[1])]);
        let missing = panel(&setup, &own);
        assert_eq!(missing.code, 2, "{:?}", missing.lines);
        assert!(
            last(&missing).ends_with(" missing sonnet"),
            "{:?}",
            missing.lines
        );
        let settled = format!("{heads}\nsettled: 2\nlater: none\nopen: 0   new: 0");
        setup.claude_steps(&[reviews(&settled), answers(KEPT)]);
        let outcome = panel(
            &setup,
            &check(&[("codex:1", &clones[0]), ("opus/sonnet:2", &clones[1])]),
        );
        assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        assert_eq!(last(&outcome), "answered 2 ran codex,sonnet failed -");
        assert_eq!(
            review_lines(&setup),
            ["2 ran codex,opus for sonnet failed sonnet"]
        );
        assert!(
            outcome
                .lines
                .contains(&"## codex-3: blocking: worse".to_owned()),
            "{:?}",
            outcome.lines
        );
        assert!(read(&setup.dir(), "findings-2-sonnet.md").contains("checked by: opus\n"));
    }

    /// The reviewers' calls run at the same time: each waits here for the other.
    #[test]
    fn the_calls_of_a_round_run_at_once() {
        let setup = setup(ForgeKind::GitHub);
        let clones = [PathBuf::from("a"), PathBuf::from("b")];
        let args = round_of(
            &setup,
            "review",
            1,
            &[("codex", &clones[0]), ("sonnet", &clones[1])],
        );
        let (begun, more, met) = (Mutex::new(0), Condvar::new(), AtomicU32::new(0));
        let outcome = review_panel(
            &args,
            |args, dir, parts| {
                at_once(
                    |_| {
                        *begun.lock().expect("begun") += 1;
                        more.notify_all();
                        let limit = Duration::from_mins(1);
                        let two = more
                            .wait_timeout_while(begun.lock().expect("begun"), limit, |calls| {
                                *calls < 2
                            })
                            .is_ok_and(|(calls, _)| *calls == 2);
                        met.fetch_add(u32::from(two), Ordering::Relaxed);
                        Ok(Outcome::with_code(Vec::new(), 143))
                    },
                    args,
                    dir,
                    parts,
                )
            },
            |_| panic!("nothing to sort"),
        )
        .expect("a round");
        // Here, since a panic in a call only fails that call.
        assert_eq!(met.into_inner(), 2, "calls that met another");
        assert_eq!(outcome.lines, ["stopped"]);
    }

    /// #9990: an older defect two reviewers found is one filing, in the PR's
    /// project and with the judge's line. A stop before its row files nothing
    /// again.
    #[test]
    fn an_older_defect_is_filed_once() {
        let setup = setup(ForgeKind::GitHub);
        let clone = setup.clone();
        for cli in ["codex", "sonnet"] {
            let text = format!(
                "{}\n## 1. an old | leak\nsrc/a.rs:1\nfindings: 1",
                setup.heads_line()
            );
            setup.answer(&text);
            setup.fake_claude(SONNET_SESSION, &text);
            let args = ReviewCliArgs {
                cli: Some(cli.to_owned()),
                ..setup.args(&clone, "review", "1")
            };
            let reviewed = setup.outcome(&args);
            assert_eq!(reviewed.code, 0, "{:?}", reviewed.lines);
        }
        let dir = setup.dir();
        let files = || round_inputs::trusted(&dir).expect("files");
        let line = "B001 | FILE | older | a.rs:1 leaked before".to_owned();
        // The judge's one call and its record, of the claims as they are.
        let sort = || {
            for name in [record::call_file(1, record::CALLS[0]), record::file(1)] {
                let _ = fs::remove_file(dir.join(name));
            }
            let batch = record::Batch::of_round(&files(), 1)
                .expect("read")
                .expect("claims");
            let call = batch.call_text(("s", "e"), &Ok(line.clone()));
            fs::write(dir.join(record::call_file(1, record::CALLS[0])), call).expect("call");
            let record::State::Ended(sorted) = record::state(&files(), 1).expect("state") else {
                panic!("not sorted");
            };
            fs::write(dir.join(record::file(1)), &sorted.text).expect("record");
        };
        sort();
        assert_eq!(
            due_lines(&dir, "s1"),
            ["older 1: file them with found-sorted --step s1"]
        );

        let send =
            || block_on(file_sorted(setup.world.dyn_forge(), &setup.run, "s1")).expect("filed");
        let first_run = send();
        let first: Vec<&str> = first_run.lines[0].split('\t').collect();
        assert_eq!(first[0], "filed", "{:?}", first_run.lines);
        let issue = first[1].to_owned();
        let read = || block_on(setup.world.dyn_forge().read_issue(&issue)).expect("issue");
        assert_eq!(read().title, "an old leak");
        assert!(read().body.contains(&line) && read().body.contains("src/a.rs:1"));
        assert_eq!(due_lines(&dir, "s1"), Vec::<String>::new());
        assert_eq!(send().lines, [format!("kept 1 B001 {issue}")]);

        // Another step's round files, whole: they file nothing here.
        let bound = dir.join("inputs-1.md");
        let record = fs::read_to_string(&bound).expect("record");
        let other = record.replace("step: s1\n", "step: s2\n");
        assert_ne!(other, record);
        fs::write(&bound, &other).expect("another's");
        sort();
        fs::remove_file(dir.join("sorted.tsv")).expect("no row");
        let why = block_on(file_sorted(setup.world.dyn_forge(), &setup.run, "s1"))
            .map(|outcome| outcome.lines)
            .expect_err("another step's");
        assert!(why.contains("is of step s2, not of s1"), "{why}");
        assert!(!dir.join("sorted.tsv").exists());
        fs::write(&bound, &record).expect("own");
        sort();

        // Stopped before the row was written.
        send();
        fs::remove_file(dir.join("sorted.tsv")).expect("no row");
        let again = send();
        assert!(
            again.lines[0].starts_with(&format!("commented\t{issue}\t")),
            "{:?}",
            again.lines
        );
        let comments = block_on(setup.world.dyn_forge().comments(&issue)).expect("comments");
        assert_eq!(comments.len(), 0);
        assert_eq!(send().lines, [format!("kept 1 B001 {issue}")]);
        let rows = setup.run.found().expect("found rows");
        assert_eq!(rows.iter().filter(|row| row.issue == issue).count(), 1);
    }

    /// Five claims of the step's first round, as protocol 3's judge sorted them.
    fn judged(setup: &Setup) -> Inventory {
        let place = Place {
            subject: setup.run.epic(),
            unit: Unit::Child {
                step: "s1".to_owned(),
            },
            round: 1,
        };
        let id = |number: u32| ClaimId::new(&format!("B{number:03}")).expect("claim id");
        let whole = || Assignment::new("whole").expect("assignment");
        let call = |reviewer: &str, duty| CallId {
            place: place.clone(),
            reviewer: Party::new(reviewer).expect("party"),
            stands_for: None,
            assignment: whole(),
            duty,
            part: 1,
            attempt: 1,
        };
        let claim = |number: u32| Claim {
            id: id(number),
            title: format!("an old leak {number}"),
            at: format!("src/a.rs:{number}"),
            texts: vec!["Situation: a stop".to_owned()],
            from: vec![FindingRef {
                place: place.clone(),
                finder: Party::new("child-proposer").expect("party"),
                assignment: whole(),
                number,
                record: Digest::of("the search"),
            }],
            older: Some("the base has it".to_owned()),
        };
        let group = |numbers: &[u32], decision| Group {
            claims: numbers.iter().map(|number| id(*number)).collect(),
            outcome: claims::Outcome::Decided {
                decision,
                fact: "a.rs:1 leaked before".to_owned(),
            },
        };
        Inventory {
            place: place.clone(),
            revisions: vec![Revision {
                of: setup.prs[0].clone(),
                base: Commit::new(&"a".repeat(40)).expect("commit"),
                head: Commit::new(&"b".repeat(40)).expect("commit"),
            }],
            answered: vec![call("child-proposer", Duty::Search)],
            coverage: Vec::new(),
            claims: (1..=5).map(claim).collect(),
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: vec![call("child-judge", Duty::Sort)],
                groups: vec![
                    group(&[1], Decision::KeepHarm),
                    group(&[2, 3], Decision::FileOlder),
                    group(&[4], Decision::FileOlder),
                    group(&[5], Decision::DiscardMinor),
                ],
                maybe_same: vec![(id(1), id(4))],
                same: Vec::new(),
            },
        }
    }

    /// #9553, acceptances 9, 11 and 12: under protocol 3 one defect that two
    /// parts found is one filing, one held back beside a kept claim waits for
    /// settlement, and a restart files nothing twice.
    #[test]
    fn what_protocol_3s_judge_sends_to_be_filed_is_filed_once() {
        let setup = setup(ForgeKind::GitHub);
        let mut inventory = judged(&setup);
        let place = inventory.place.clone();
        let id = |number: u32| ClaimId::new(&format!("B{number:03}")).expect("claim id");
        let send = |inventory: &Inventory, released: Option<&[&ClaimRef]>| {
            let forge = setup.world.dyn_forge();
            block_on(file_judged(forge, &setup.run, "s1", (inventory, released)))
                .map(|outcome| outcome.lines)
        };
        let filed = send(&inventory, None).expect("filed");
        let count = |lines: &[String]| lines.iter().filter(|it| it.starts_with("filed\t")).count();
        assert_eq!(count(&filed), 1, "{filed:?}");
        let issue = filed[0].split('\t').nth(1).expect("issue").to_owned();
        let body = block_on(setup.world.dyn_forge().read_issue(&issue))
            .expect("issue")
            .body;
        for part in ["src/a.rs:2", "src/a.rs:3", "B002 | FILE | older |"] {
            assert!(body.contains(part), "{part}: {body}");
        }
        assert!(!body.contains("child-proposer"));

        // Stopped before its row was written.
        fs::remove_file(setup.dir().join("sorted.tsv")).expect("no row");
        let again = send(&inventory, None).expect("again");
        assert!(again[0].contains(&issue), "{again:?}");
        let kept = format!("kept 1 B002 {issue}");
        let released = ClaimRef {
            place: place.clone(),
            claim: id(4),
        };
        let both = send(&inventory, Some(&[&released])).expect("released");
        assert_eq!((count(&both), &both[0]), (1, &kept), "{both:?}");
        let unheld = ClaimRef {
            claim: id(5),
            ..released
        };
        assert!(send(&inventory, Some(&[&unheld])).is_err());

        // What is about security reaches no forge.
        let mut private = inventory.clone();
        private.place.round = 2;
        for claim in &mut private.claims {
            claim.from[0].place.round = 2;
            claim.texts = vec!["A credential is printed".to_owned()];
        }
        let Sorting::Ended { calls, .. } = &mut private.sorting else {
            panic!("not ended");
        };
        calls[0].place.round = 2;
        private.answered[0].place.round = 2;
        let told = send(&private, None).expect("told");
        assert_eq!(count(&told), 0, "{told:?}");
        assert!(told[0].starts_with("private 2 B002"), "{told:?}");

        inventory.sorting = Sorting::Pending;
        assert!(send(&inventory, None).is_err_and(|why| why.contains("not sorted")));
        inventory.place.unit = Unit::Epic { cycle: 1 };
        assert!(send(&inventory, None).is_err_and(|why| why.contains("not of step s1")));
    }
}
