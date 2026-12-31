//! Each reviewer's own conversation and evidence (#9550).
#[cfg(test)]
mod review_engine_keeping_tests {
    use super::super::{
        driving::{Brought, Ended, Work},
        keeping::Keeper,
    };
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::{
        VendorProgram,
        implement_epic::{
            forge::{FailureKind, ForgeKind},
            panel_answer::no_key_mark,
        },
        review_engine::{
            call::{CallId, Duty},
            conversation::{Began, Launch, Launched, Ran, Reply, RunsOn, Spent},
            evidence::{AnswerFile, Finding, Findings, Texts},
            material::earlier_file,
            panel::Setup,
            posted::public,
            record::write,
            subject::{Assignment, Commit, Party, Place, Revision, Unit},
        },
        reviewer_panel::PanelUsage,
    };
    use larch_test_support::FakeRunForge;
    use std::{
        fs,
        path::Path,
        sync::{Barrier, Mutex},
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

    type Launcher<'a> = &'a mut dyn FnMut(&Launch, &Path) -> Result<Brought, String>;

    /// Ask `call` on `account`; its answer is one finding of the text given.
    fn ask(
        root: &Path,
        call: &CallId,
        account: &str,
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
                    call: reply.of.call.clone(),
                    setup: runs_on.setup.clone(),
                    brief: "1".to_owned(),
                    revisions: revisions(),
                    findings: vec![Finding {
                        number: 1,
                        title: "A defect".to_owned(),
                        text: reply.answer.clone(),
                    }],
                })
            },
            lost,
        };
        keeper(root).answer(&work, &revisions(), launch)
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
        thread::scope(|scope| {
            let calls = SPECIALISTS.map(|id| {
                scope.spawn(move || {
                    let call = call(id, "whole", round);
                    ask(root, &call, "one", None, &mut |launch, stage| {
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
                (runtime.block_on(mine.post(forge, TARGET, &answer))).expect_err("refused");
                let posted = runtime.block_on(mine.post(forge, TARGET, &answer));
                assert_eq!(posted.as_ref(), Ok(&answer));
                // Neither is there twice.
                let count = || forge.state().issues[TARGET].comments.len();
                let comments = count();
                let posted = runtime.block_on(mine.post(forge, TARGET, &answer));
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
            let elsewhere = tempfile::tempdir().expect("directory");
            let posted = keeper(elsewhere.path());
            (runtime.block_on(posted.post(forge, TARGET, &late))).expect("posted");
            let posted = runtime.block_on(mine.post(forge, TARGET, &answer));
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
}
