//! Each reviewer's own conversation and evidence (#9550).
#[cfg(test)]
pub(super) mod review_engine_keeping_tests {
    use super::super::{
        driving::{Brought, CONVERSATION, Ended, Ledger, Work},
        keeping::{Keeper, REVIEWS, restored},
    };
    use crate::implement_epic_commands::{
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        watching::calls_of,
    };
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::{
        VendorProgram,
        implement_epic::{
            cost::{
                Amount, Pricing,
                prices::{Billing, PriceTable},
            },
            forge::{FailureKind, ForgeKind, RunForge as _},
            panel_answer::no_key_mark,
        },
        review_engine::{
            call::{CallId, Duty},
            conversation::{ATTEMPTS, Began, Launch, Launched, Ran, Reply, RunsOn, Spent},
            evidence::{AnswerFile, Finding, Findings, Texts},
            material::earlier_file,
            panel::Setup,
            posted::{Answer as _, answer_comments, public},
            record::write,
            subject::{Assignment, Commit, Party, Place, Revision, Unit},
        },
        reviewer_panel::PanelUsage,
    };
    use larch_test_support::FakeRunForge;
    use std::{
        ffi::OsStr,
        fs,
        panic::{AssertUnwindSafe, catch_unwind},
        path::Path,
        sync::{
            Barrier, LazyLock, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    const SUBJECT: &str = "a/app#1";
    const TARGET: &str = "a/app#7";
    const CYCLE: Unit = Unit::Epic { cycle: 1 };
    const SPECIALISTS: [&str; 5] = [
        "epic-requirements",
        "epic-data",
        "epic-state",
        "epic-security",
        "epic-tests",
    ];

    const AT: &str = "2026-01-01T00:00:00Z";

    /// The panel's prices, and those of the models of these tests.
    static PRICES: LazyLock<PriceTable> = LazyLock::new(|| {
        let shipped = include_str!("../../../../skills/implement-epic/panel-prices.tsv");
        let more = ["m", "n", "another", "astra", "opus"]
            .map(|model| format!("{model}\tmetered\t1\t1\t1\t1\t1\t-\t-\n"));
        PriceTable::parse(&format!("{shipped}{}", more.concat())).expect("prices")
    });

    /// What the calls of these tests go by.
    pub(in super::super) fn ledger() -> Ledger<'static> {
        ledger_of("run-1")
    }

    fn ledger_of(run: &str) -> Ledger<'_> {
        Ledger {
            session: "s-1",
            run,
            prices: &PRICES,
            now: &|| AT.to_owned(),
            admit: &|_, _| Ok(()),
            leave: &|_| (),
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn call(reviewer: &str, assignment: &str, round: u8) -> CallId {
        CallId {
            place: Place {
                subject: SUBJECT.to_owned(),
                unit: CYCLE,
                round,
            },
            reviewer: party(reviewer),
            stands_for: None,
            assignment: Assignment::new(assignment).expect("assignment"),
            duty: Duty::Search,
            part: 1,
            attempt: 1,
        }
    }

    fn revisions() -> Vec<Revision> {
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        vec![Revision {
            of: "a/app".to_owned(),
            base: commit("a"),
            head: commit("b"),
        }]
    }

    fn runs_on(account: &str) -> RunsOn {
        RunsOn {
            setup: Setup {
                cli: VendorProgram::Claude,
                model: "m".to_owned(),
                effort: None,
            },
            account: account.to_owned(),
            billing: Billing::Metered,
        }
    }

    const fn keeper(root: &Path) -> Keeper<'_> {
        Keeper {
            root,
            subject: SUBJECT,
            unit: &CYCLE,
        }
    }

    fn brought(ran: Ran, answer: &str, session: &str) -> Brought {
        Brought {
            ran,
            answer: answer.to_owned(),
            session: Some(session.to_owned()),
            spent: Spent {
                usage: PanelUsage {
                    input: 10,
                    ..PanelUsage::default()
                },
                whole: true,
                ..Spent::default()
            },
        }
    }

    /// Another machine's `answer`, in its comment.
    fn comments(forge: &FakeRunForge, runtime: &LarchRuntime, answer: &Findings) {
        for body in answer_comments(answer).expect("comments") {
            (runtime.block_on(forge.post_comment(TARGET, &body))).expect("posted");
        }
    }

    type Launcher<'a> = &'a mut dyn FnMut(&Launch, &Path) -> Result<Brought, String>;

    fn fits(answer: &Findings) -> Result<(), String> {
        if answer.revisions == revisions() {
            Ok(())
        } else {
            Err("it was given about other revisions".to_owned())
        }
    }

    /// Ask `call` on `account`; its answer is one finding of the text given.
    fn ask(
        root: &Path,
        call: &CallId,
        account: &str,
        lost: Option<&Launched>,
        launch: Launcher<'_>,
    ) -> Result<Ended<Findings>, String> {
        ask_by(ledger(), (root, call, account), lost, launch)
    }

    fn ask_by(
        ledger: Ledger<'_>,
        (root, call, account): (&Path, &CallId, &str),
        lost: Option<&Launched>,
        launch: Launcher<'_>,
    ) -> Result<Ended<Findings>, String> {
        let role = call.stands_for.as_ref().unwrap_or(&call.reviewer);
        let dir = keeper(root).conversation(role, &call.assignment);
        fs::create_dir_all(&dir).expect("directory");
        let runs_on = runs_on(account);
        let work = Work {
            dir: &dir,
            call,
            runs_on: Ok(&runs_on),
            bound: "the revisions",
            files: &|_, _| vec![("brief.md".to_owned(), call.to_string())],
            read: &|reply: &Reply| {
                no_key_mark(&reply.answer)?;
                public(&Findings {
                    examined: Vec::new(),
                    call: reply.of.call.clone(),
                    setup: runs_on.setup.clone(),
                    brief: "1".to_owned(),
                    revisions: revisions(),
                    read: Vec::new(),
                    findings: vec![Finding {
                        number: 1,
                        title: "A defect".to_owned(),
                        at: "src/a.rs:1".to_owned(),
                        older: None,
                        text: reply.answer.clone(),
                    }],
                })
            },
            lost,
            ledger,
            // Those of an account that was replaced are named `old-`.
            holds: &|id| Ok(!id.starts_with("old-")),
            most: ATTEMPTS,
            restored: &|of| restored(&dir, &of.call),
        };
        keeper(root).answer(&work, &fits, &mut |_, chosen, stage| launch(chosen, stage))
    }

    /// Whatever ends a call that was let in, it leaves once.
    #[test]
    fn a_call_that_panics_leaves_too() {
        let there = tempfile::tempdir().expect("root");
        let left = AtomicUsize::new(0);
        let counted = |_: &CallId| {
            left.fetch_add(1, Ordering::SeqCst);
        };
        let call = call("correctness", "whole", 1);
        let asked = catch_unwind(AssertUnwindSafe(|| {
            let ledger = Ledger {
                leave: &counted,
                ..ledger()
            };
            ask_by(ledger, (there.path(), &call, "one"), None, &mut nobody)
        }));
        assert!(asked.is_err());
        assert_eq!(left.load(Ordering::SeqCst), 1);
    }

    fn answered(ended: Result<Ended<Findings>, String>) -> Findings {
        match ended.expect("asked") {
            Ended::Answered(findings) => findings,
            other => panic!("{other:?}"),
        }
    }

    fn nobody(_: &Launch, _: &Path) -> Result<Brought, String> {
        panic!("somebody was called")
    }

    fn on_both(act: impl Fn(&FakeRunForge, &LarchRuntime)) {
        let runtime = LarchRuntime::current_thread().expect("runtime");
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let forge = FakeRunForge::new(kind);
            forge.add_issue(TARGET, "The review", "");
            act(&forge, &runtime);
        }
    }

    type Run<'a> = &'a (dyn Fn(&str, &Launch, &Path) -> Brought + Sync);

    /// All five specialists asked at the same time.
    fn all(root: &Path, round: u8, run: Run<'_>) -> [Result<Ended<Findings>, String>; 5] {
        all_by(ledger(), root, round, run)
    }

    fn all_by(
        ledger: Ledger<'_>,
        root: &Path,
        round: u8,
        run: Run<'_>,
    ) -> [Result<Ended<Findings>, String>; 5] {
        thread::scope(|scope| {
            let calls = SPECIALISTS.map(|id| {
                scope.spawn(move || {
                    let call = call(id, "whole", round);
                    ask_by(ledger, (root, &call, "one"), None, &mut |launch, stage| {
                        let brief = fs::read_to_string(stage.join("brief.md"));
                        assert!(brief.expect("brief").contains(id));
                        Ok(run(id, launch, stage))
                    })
                })
            });
            calls.map(|call| call.join().expect("no panic"))
        })
    }

    /// Five reviewers of one program run at once, are all stopped in it, and go
    /// on each in its own session.
    #[test]
    fn reviewers_of_one_program_keep_apart() {
        let temporary = tempfile::tempdir().expect("directory");
        let root = temporary.path();
        let together = Barrier::new(SPECIALISTS.len());
        let sessions = Mutex::new(Vec::new());
        let first = all(root, 1, &|id, launch, _| {
            together.wait();
            assert_eq!((&launch.resume, launch.began), (&None, Began::First));
            brought(Ran::Answered, id, &format!("session-of-{id}"))
        });
        for (id, ended) in SPECIALISTS.iter().zip(first) {
            assert_eq!(answered(ended).findings[0].text, *id);
        }
        let stopped = all(root, 2, &|id, _, _| {
            together.wait();
            brought(Ran::Stopped, "", &format!("session-of-{id}"))
        });
        assert!(stopped.iter().all(|it| *it == Ok(Ended::Stopped)));
        let second = all(root, 2, &|id, launch, _| {
            together.wait();
            let resumed = launch.resume.clone().expect("its session");
            assert_eq!(resumed, format!("session-of-{id}"));
            sessions.lock().expect("sessions").push(resumed.clone());
            brought(Ran::Answered, &format!("{id} again"), &resumed)
        });
        assert_eq!(sessions.lock().expect("sessions").len(), SPECIALISTS.len());
        for (id, ended) in SPECIALISTS.iter().zip(second) {
            // The stop spent no attempt.
            assert_eq!(answered(ended).call.attempt, 1);
            for round in [1, 2] {
                let file = root.join(format!("@cycle-1/findings-{round}-{id}.md"));
                assert!(file.is_file(), "{}", file.display());
            }
        }
    }

    /// #9551: calls that ran at once are each a row, also those that a second run
    /// directory of the session made anew. One that it took over is the same.
    #[test]
    fn each_launch_of_a_session_is_priced_once() {
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        let place = tempfile::tempdir().expect("directory");
        let [one, two, three] = ["run-1", "run-1-2", "run-1-3"].map(|name| {
            let dir = place.path().join(name);
            fs::create_dir_all(&dir).expect("directory");
            let run = crate::implement_epic_commands::Run { dir };
            run.write("protocol", "3\n").expect("protocol");
            run.write("session", "1 s-1\n").expect("session");
            run
        });
        let together = Barrier::new(SPECIALISTS.len());
        for run in [&one, &two] {
            let name = run.dir.file_name().and_then(OsStr::to_str).expect("name");
            let ended = all_by(ledger_of(name), &run.dir.join(REVIEWS), 1, &|id, _, _| {
                together.wait();
                brought(Ran::Answered, id, &format!("session-of-{id}"))
            });
            assert!(ended.iter().all(Result::is_ok), "{ended:?}");
        }
        for id in SPECIALISTS {
            let at = |run: &crate::implement_epic_commands::Run| {
                (keeper(&run.dir.join(REVIEWS)))
                    .conversation(&party(id), &Assignment::new("whole").expect("assignment"))
            };
            fs::create_dir_all(at(&three)).expect("directory");
            let kept = |run| at(run).join(CONVERSATION);
            fs::copy(kept(&one), kept(&three)).expect("taken over");
        }
        let pricing = Pricing::Table(PRICES.clone());
        for (runs, launches) in [
            (vec![&one], 5),
            (vec![&one, &two], 10),
            (vec![&three, &two, &one], 10),
        ] {
            let found = calls_of(runs, &pricing).expect("priced");
            assert_eq!(found.gaps, Vec::<String>::new());
            assert_eq!(found.rows.len(), launches);
            // Ten tokens each, at a dollar a million.
            let total: Amount = found.rows.iter().map(|row| row.cost).sum();
            let picodollars = u128::try_from(launches).expect("few") * 10 * 1_000_000;
            assert_eq!(total, Amount::Known(picodollars));
        }
    }

    /// The evidence comes back into a clean directory: each answer and each
    /// conversation, and nobody is asked again for what is there.
    #[test]
    fn a_review_comes_back_from_its_comments() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let mine = keeper(here.path());
            let mut kept = Vec::new();
            for (id, area) in [
                ("epic-data", "one"),
                ("epic-data", "two"),
                ("epic-state", "one"),
            ] {
                let call = call(id, area, 1);
                let answer = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                    let text = format!("```\n/merge {id} {area}");
                    Ok(brought(Ran::Answered, &text, &format!("{id}-{area}")))
                }));
                forge.script_refusal("post_comment", FailureKind::Rejected, "no");
                (runtime.block_on(mine.post::<Findings>(forge, TARGET, &answer.file(), &fits)))
                    .expect_err("refused");
                let posted =
                    runtime.block_on(mine.post::<Findings>(forge, TARGET, &answer.file(), &fits));
                assert_eq!(posted.as_ref(), Ok(&answer));
                // Neither is there twice.
                let count = || forge.state().issues[TARGET].comments.len();
                let comments = count();
                let posted =
                    runtime.block_on(mine.post::<Findings>(forge, TARGET, &answer.file(), &fits));
                assert_eq!(posted.as_ref(), Ok(&answer));
                assert_eq!(count(), comments);
                kept.push(answer);
            }
            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            let lines = runtime.block_on(theirs.fetch(forge, TARGET));
            let mut lines = lines.expect("fetched");
            assert!(lines.pop().expect("a last line").contains("replies"));
            assert_eq!(lines.len(), 6, "{lines:?}");
            assert!(lines.iter().all(|line| line.starts_with("fetched ")));
            let lines = runtime.block_on(theirs.fetch(forge, TARGET));
            let mut lines = lines.expect("fetched");
            lines.pop();
            assert!(lines.iter().all(|line| line.starts_with("kept ")));

            let back: Vec<Findings> = (kept.iter())
                .map(|answer| answered(ask(there.path(), &answer.call, "one", None, &mut nobody)))
                .collect();
            assert_eq!(back, kept);
            let texts = Texts::of(&back, []).expect("texts");
            for answer in &kept {
                let name = answer.reference(1).expect("reference");
                let source = texts.resolve(&name).expect("there");
                assert_eq!(source.text, answer.findings[0].text);
            }

            // Round 2 goes on in each one's own session, on its account alone.
            // A new session is given the earlier answer, whose reply is not here.
            let next = |id: &str, area: &str, account: &str| {
                let mut chosen = None;
                let call = call(id, area, 2);
                answered(ask(
                    there.path(),
                    &call,
                    account,
                    None,
                    &mut |launch, stage| {
                        for of in &launch.unseen {
                            let earlier = fs::read_to_string(stage.join(earlier_file(of)));
                            assert!(
                                earlier
                                    .expect("given")
                                    .contains(&format!("/merge {id} {area}"))
                            );
                        }
                        chosen = Some((launch.resume.clone(), launch.unseen.len()));
                        Ok(brought(Ran::Answered, "more", "new"))
                    },
                ));
                chosen.expect("launched")
            };
            let own = Some("epic-data-two".to_owned());
            assert_eq!(next("epic-data", "two", "one"), (own, 0));
            let new = (None, 1);
            assert_eq!(next("epic-state", "one", "other"), new);
        });
    }

    /// Attempt 1 is counted as lost, attempt 2 answers, and then the answer of
    /// the first one comes.
    #[test]
    fn a_late_answer_is_never_the_one() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let call = call("epic-data", "whole", 1);
            let mine = keeper(here.path());
            // Killed while it ran: the launch is on record, and no reply.
            let killed = std::panic::catch_unwind(|| {
                ask(here.path(), &call, "one", None, &mut |_, _| {
                    std::panic::resume_unwind(Box::new("killed"))
                })
            });
            killed.expect_err("killed");
            let Ok(Ended::Uncertain(open)) = ask(here.path(), &call, "one", None, &mut nobody)
            else {
                panic!("its end is known")
            };
            let answer = answered(ask(here.path(), &call, "one", Some(&open), &mut |_, _| {
                Ok(brought(Ran::Answered, "in time", "s2"))
            }));
            assert_eq!(answer.call.attempt, 2);

            let reply = Reply {
                of: (*open).clone(),
                ran: Ran::Answered,
                answer: "too late".to_owned(),
                session: None,
                spent: brought(Ran::Answered, "", "s1").spent,
                ended: AT.to_owned(),
            };
            let dir = mine.conversation(&call.reviewer, &call.assignment);
            let first = dir.join("search-1-1/epic-data-1");
            assert!(first.is_dir());
            fs::write(first.join("reply-1.json"), write(&reply).expect("written")).expect("late");
            let still = answered(ask(here.path(), &call, "one", None, &mut nobody));
            assert_eq!(still, answer);

            // Its comment was there first, and doesn't count either.
            let mut late = answer.clone();
            late.call = call.clone();
            late.findings[0].text = "too late".to_owned();
            comments(forge, runtime, &late);
            let posted =
                runtime.block_on(mine.post::<Findings>(forge, TARGET, &answer.file(), &fits));
            assert_eq!(posted.as_ref(), Ok(&answer));
            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            let lines = (runtime.block_on(theirs.fetch(forge, TARGET))).expect("read");
            assert!(lines[0].contains("was replaced"), "{lines:?}");
            let file = AnswerFile::of(&answer.call);
            assert_eq!(theirs.kept(&file), Ok(Some(answer)));
        });
    }

    /// The answer of a substitute names both, and what never reached a comment
    /// is a failed attempt elsewhere.
    #[test]
    fn a_substitute_answers_in_its_own_name() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let role = call("epic-generic", "whole", 1);
            let ended = ask(here.path(), &role, "one", None, &mut |_, _| {
                let why = "see /home/me/its.log".to_owned();
                Ok(brought(Ran::Failed { why }, "", "s1"))
            });
            assert!(matches!(ended, Ok(Ended::Failed(_))), "{ended:?}");
            let substitute = CallId {
                reviewer: party("epic-generic-substitute"),
                stands_for: Some(role.reviewer.clone()),
                ..role.clone()
            };
            let answer = answered(ask(
                here.path(),
                &substitute,
                "one",
                None,
                &mut |launch, _| {
                    assert_eq!(launch.began, Began::StandIn);
                    Ok(brought(Ran::Answered, "found", "s2"))
                },
            ));
            let name = "findings-1-epic-generic-substitute.for.epic-generic.md";
            assert!(here.path().join("@cycle-1").join(name).is_file());
            let same = answered(ask(here.path(), &role, "one", None, &mut nobody));
            assert_eq!(same, answer);

            // Only the conversation was posted before the machine was lost.
            let whose = (&role.reviewer, &role.assignment);
            let mine = keeper(here.path());
            (runtime.block_on(mine.post_conversation(forge, TARGET, whose))).expect("posted");
            let body = forge.state().issues[TARGET].comments[0].body.clone();
            assert!(body.contains("epic-generic") && !body.contains("its.log"));
            let there = tempfile::tempdir().expect("directory");
            (runtime.block_on(keeper(there.path()).fetch(forge, TARGET))).expect("fetched");
            let again = ask(there.path(), &substitute, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "found again", "s2"))
            });
            assert_eq!(answered(again).call.attempt, 2);
        });
    }

    /// A machine that stayed behind takes nothing back, and one that went
    /// another way posts nothing.
    #[test]
    fn a_conversation_never_goes_back() {
        on_both(|forge, runtime| {
            let (one, two) = (
                tempfile::tempdir().expect("directory"),
                tempfile::tempdir().expect("directory"),
            );
            let answers = |root: &Path, round: u8, account: &str| {
                let call = call("epic-data", "whole", round);
                answered(ask(root, &call, account, None, &mut |_, _| {
                    Ok(brought(Ran::Answered, account, account))
                }))
            };
            let posted = |root: &Path, answer: &Findings| {
                runtime.block_on(keeper(root).post::<Findings>(
                    forge,
                    TARGET,
                    &answer.file(),
                    &fits,
                ))
            };
            let first = answers(one.path(), 1, "one");
            assert_eq!(posted(one.path(), &first).as_ref(), Ok(&first));
            let fetched = keeper(two.path());
            (runtime.block_on(fetched.fetch(forge, TARGET))).expect("fetched");
            let behind = tempfile::tempdir().expect("directory");
            let late = keeper(behind.path());
            (runtime.block_on(late.fetch(forge, TARGET))).expect("fetched");
            let second = answers(two.path(), 2, "one");
            assert_eq!(posted(two.path(), &second).as_ref(), Ok(&second));
            assert_eq!(posted(one.path(), &first).as_ref(), Ok(&first));

            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            (runtime.block_on(theirs.fetch(forge, TARGET))).expect("fetched");
            let call = call("epic-data", "whole", 2);
            assert_eq!(
                answered(ask(there.path(), &call, "one", None, &mut nobody)),
                second
            );

            // One that has the first round already is brought the second.
            (runtime.block_on(late.fetch(forge, TARGET))).expect("fetched");
            assert_eq!(
                answered(ask(behind.path(), &call, "one", None, &mut nobody)),
                second
            );

            let fork = answers(one.path(), 2, "other");
            let why = posted(one.path(), &fork).expect_err("a fork");
            assert!(why.contains("went on otherwise"), "{why}");
        });
    }

    /// An answer is there only once its conversation is.
    #[test]
    fn an_unknown_outcome_is_read_back() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let mine = keeper(here.path());
            let call = call("epic-data", "whole", 1);
            let long = "a long line of it\n".repeat(5_000);
            let answer = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, &long, "s1"))
            }));
            let count = || forge.state().issues[TARGET].comments.len();
            for kind in [FailureKind::Timeout, FailureKind::Other] {
                forge.script_refusal("post_comment", kind, "nobody knows");
                let posted =
                    runtime.block_on(mine.post::<Findings>(forge, TARGET, &answer.file(), &fits));
                assert!(
                    posted
                        .expect_err("unconfirmed")
                        .contains("conversation-epic-data.md")
                );
                assert_eq!(count(), 0);
            }
            // This one landed, and its outcome was lost.
            forge.state().landed_refusals = 1;
            let posted =
                runtime.block_on(mine.post::<Findings>(forge, TARGET, &answer.file(), &fits));
            assert_eq!(posted.as_ref(), Ok(&answer));
            assert!(count() > 2, "the conversation, and an answer in parts");
            let there = tempfile::tempdir().expect("directory");
            let theirs = keeper(there.path());
            (runtime.block_on(theirs.fetch(forge, TARGET))).expect("fetched");
            assert_eq!(theirs.kept(&answer.file()), Ok(Some(answer)));
        });
    }

    /// An answer is of one review, one set of commits and one question.
    #[test]
    fn an_answer_to_something_else_is_refused() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let mine = keeper(here.path());
            let call = call("epic-data", "whole", 1);
            let answer = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "found", "s1"))
            }));
            let mut foreign = answer.clone();
            foreign.call.place.unit = Unit::Epic { cycle: 2 };
            let file = here.path().join("@cycle-1").join(answer.file().to_string());
            for (text, says) in [
                (Some(write(&foreign)), "another record"),
                (None, "not here"),
            ] {
                text.map_or_else(
                    || fs::remove_file(&file),
                    |text| fs::write(&file, text.expect("written")),
                )
                .expect("changed");
                let posted =
                    runtime.block_on(mine.post::<Findings>(forge, TARGET, &answer.file(), &fits));
                let why = posted.expect_err("refused");
                assert!(why.contains(says), "{why}");
                assert_eq!(forge.state().issues[TARGET].comments.len(), 0);
            }
            answered(ask(here.path(), &call, "one", None, &mut nobody));

            // Another machine's, about an older head, is there first.
            let mut older = answer.clone();
            older.revisions[0].head = Commit::new(&"c".repeat(40)).expect("commit");
            comments(forge, runtime, &older);
            let why =
                (runtime.block_on(mine.post::<Findings>(forge, TARGET, &answer.file(), &fits)))
                    .expect_err("older");
            assert!(why.contains("about something else"), "{why}");
            assert_eq!(mine.kept(&answer.file()), Ok(Some(answer)));

            let dir = mine.conversation(&call.reviewer, &call.assignment);
            fs::write(dir.join("search-1-1/asked.json"), "another question").expect("asked");
            let asked = ask(here.path(), &call, "one", None, &mut nobody);
            assert!(asked.expect_err("another").contains("something else"));
        });
    }

    /// Lost before it was posted, an answer never comes back in the place of
    /// the retry's, and a session is resumed only by the account that holds it.
    #[test]
    fn a_lost_answer_stays_lost() {
        on_both(|forge, runtime| {
            let (here, there) = (
                tempfile::tempdir().expect("directory"),
                tempfile::tempdir().expect("directory"),
            );
            let (mine, theirs) = (keeper(here.path()), keeper(there.path()));
            let call = call("epic-data", "whole", 1);
            let lost = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "lost", "s1"))
            }));
            let whose = (&call.reviewer, &call.assignment);
            (runtime.block_on(mine.post_conversation(forge, TARGET, whose))).expect("posted");
            (runtime.block_on(theirs.fetch(forge, TARGET))).expect("fetched");
            // Its file comes too late as well.
            let file = there.path().join("@cycle-1").join(lost.file().to_string());
            fs::write(file, write(&lost).expect("written")).expect("late");
            let answer = answered(ask(there.path(), &call, "one", None, &mut |launch, _| {
                assert_eq!(launch.unseen, []);
                Ok(brought(Ran::Answered, "again", "s2"))
            }));
            assert_eq!(answer.call.attempt, 2);
            let posted =
                runtime.block_on(mine.post::<Findings>(forge, TARGET, &lost.file(), &fits));
            assert_eq!(posted.as_ref(), Ok(&lost));
            // It is on the forge now, and the conversation here refuses it still.
            let lines = runtime.block_on(theirs.fetch(forge, TARGET));
            let lines = lines.expect("fetched");
            assert!(
                lines.iter().any(|line| line.contains("was replaced")),
                "{lines:?}"
            );
            let posted =
                runtime.block_on(theirs.post::<Findings>(forge, TARGET, &answer.file(), &fits));
            assert_eq!(posted.as_ref(), Ok(&answer));
            assert_eq!(theirs.kept(&answer.file()), Ok(Some(answer.clone())));

            // B004 of #10523: so does the machine that has the lost one.
            let posted =
                runtime.block_on(mine.post::<Findings>(forge, TARGET, &lost.file(), &fits));
            assert!(posted.expect_err("behind").contains("fetch it first"));
            (runtime.block_on(mine.fetch(forge, TARGET))).expect("fetched");
            let now = answered(ask(here.path(), &call, "one", None, &mut nobody));
            assert_eq!(now, answer);
        });
    }

    /// B001 of #10523: no comment is needed to see that the account was replaced.
    #[test]
    fn a_session_goes_on_only_while_its_account_holds_it() {
        let here = tempfile::tempdir().expect("directory");
        for (round, session, resumed) in [(1, "s1", None), (2, "old-s1", Some("s1"))] {
            answered(ask(
                here.path(),
                &call("epic-data", "whole", round),
                "one",
                None,
                &mut |launch, _| {
                    assert_eq!(launch.resume.as_deref(), resumed);
                    Ok(brought(Ran::Answered, "found", session))
                },
            ));
        }
        let old = tempfile::tempdir().expect("directory");
        for (round, session) in [(1, "old-s1"), (2, "s2")] {
            answered(ask(
                old.path(),
                &call("epic-data", "whole", round),
                "one",
                None,
                &mut |launch, _| {
                    let began = [Began::First, Began::Lost][usize::from(round) - 1];
                    assert_eq!((&launch.resume, launch.began), (&None, began));
                    Ok(brought(Ran::Answered, "found", session))
                },
            ));
        }
    }

    /// B006 of #10523: what is posted is asked whether it fits, too.
    #[test]
    fn an_answer_changed_on_disk_is_not_posted() {
        on_both(|forge, runtime| {
            let here = tempfile::tempdir().expect("directory");
            let mine = keeper(here.path());
            let call = call("epic-data", "whole", 1);
            let mut answer = answered(ask(here.path(), &call, "one", None, &mut |_, _| {
                Ok(brought(Ran::Answered, "found", "s1"))
            }));
            answer.revisions[0].head = Commit::new(&"c".repeat(40)).expect("commit");
            let file = here.path().join("@cycle-1").join(answer.file().to_string());
            fs::write(file, write(&answer).expect("written")).expect("changed");
            let name = answer.file();
            let posted = mine.post::<Findings>(forge, TARGET, &name, &fits);
            let why = runtime.block_on(posted).expect_err("other commits");
            assert!(why.contains("other revisions"), "{why}");
            assert_eq!(forge.state().issues[TARGET].comments.len(), 0);
        });
    }
}
