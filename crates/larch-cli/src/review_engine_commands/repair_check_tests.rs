#[cfg(test)]
mod review_engine_repair_check_tests {
    use super::super::{
        driving::{Brought, CONVERSATION, Ended},
        repair_check::{Asked, check, since},
    };
    use crate::implement_epic_commands::review_cli::ReviewClone;
    use larch_adapters::runtime::LarchRuntime;
    use larch_core::{
        VendorProgram,
        review_engine::{
            call::{CallId, Duty},
            checked::Checked,
            claims::Sorting,
            conversation::{
                Began, Conversation, ConversationId, End, Launch, Ran, RunsOn, Setup, Spent,
            },
            left::Cause,
            material::{Material, Origin, PrChange},
            record::{RecordRef, read, write},
            repairs::{Answer, Due, Repairs, answered},
            subject::{Assignment, Commit, ItemId, Party, Place, Revision, Severity, Unit},
        },
        reviewer_panel::PanelUsage,
    };
    use larch_test_support::{RecordedGit, RunFolder, git, recorded_merge};
    use std::{cell::RefCell, fs, path::Path};

    const THREAD: &str = "s1";

    fn commit(digit: char) -> Commit {
        Commit::new(&digit.to_string().repeat(40)).expect("commit")
    }

    fn call(round: u8, duty: Duty) -> CallId {
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: Unit::Child {
                    step: "7b".to_owned(),
                },
                round,
            },
            reviewer: Party::new("child-generic").expect("party"),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    fn runs_on(account: &str) -> RunsOn {
        RunsOn {
            setup: Setup {
                program: VendorProgram::Codex,
                model: "m".to_owned(),
                effort: None,
            },
            account: account.to_owned(),
        }
    }

    /// A report of `total` tokens on the thread `on`, as Codex resumes one.
    fn spent(on: &str, total: u64) -> Spent {
        let usage = PanelUsage {
            input: total,
            ..PanelUsage::default()
        };
        Spent {
            usage,
            whole: true,
            thread: Some(on.to_owned()),
            total: Some(usage),
        }
    }

    /// The repairs of a round at `head`, their record's name, and the change.
    struct Round {
        repairs: Repairs,
        named: RecordRef,
        changes: Vec<PrChange>,
    }

    fn due() -> Due {
        Due {
            cause: Cause::Item(ItemId::new("7b-1").expect("item id")),
            severity: Severity::Critical,
            failure: "a cut file reads as empty".to_owned(),
            required: "every cut file is refused by name".to_owned(),
            cases: vec!["cut to nothing".to_owned(), "cut in a line".to_owned()],
            proof: "cut it after each byte".to_owned(),
        }
    }

    fn round(number: u8, head: char, recovery: &str) -> Round {
        let now = Revision {
            of: "acme/widgets#12".to_owned(),
            base: commit('a'),
            head: commit(head),
        };
        let text = format!(
            "## 7b-1. fixed in {}\nchange: it asks for the length\nfailed: run checks/1: it fails\ncase 1: test cut: refused\ncase 2: test cut: refused\nnearby: none: no other reader\nrecovery: {recovery}\nelsewhere: no other\n",
            now.head
        );
        let place = call(number, Duty::Check).place;
        let revisions = [now.clone()];
        let repairs = answered((&place, &revisions), &[due()], &text, &|_| true).expect("answers");
        let named = RecordRef::of(&repairs, &write(&repairs).expect("written"));
        let change = PrChange {
            reviewed: Revision {
                head: commit('b'),
                ..now.clone()
            },
            now,
            goes_on: true,
            pushes: Vec::new(),
            files: Vec::new(),
            own: "own".to_owned(),
            target: String::new(),
            resolutions: String::new(),
        };
        Round {
            repairs,
            named,
            changes: vec![change],
        }
    }

    fn says(head: char, body: &str) -> String {
        format!(
            "<<<IMPLEMENT-EPIC-ANSWER\nheads: {}\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n",
            commit(head)
        )
    }

    const DONE: &str = "## 7b-1. done: refused at each byte\nnew: 0";

    /// A reviewer's directory whose search took 100 tokens, and the launches.
    struct Reviewer {
        dir: RunFolder,
        launches: RefCell<Vec<Launch>>,
    }

    impl Reviewer {
        fn new() -> Self {
            let search = call(1, Duty::Search);
            let mut conversation = Conversation::new(&search);
            let on = runs_on("a");
            conversation.plan(&search, &on).expect("planned");
            conversation.start(&search).expect("started");
            conversation
                .end(
                    &search,
                    End::Answered,
                    Some(THREAD),
                    Some(&spent(THREAD, 100)),
                )
                .expect("ended");
            let reviewer = Self {
                dir: RunFolder::new(),
                launches: RefCell::default(),
            };
            reviewer.keep(&conversation);
            reviewer
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn keep(&self, conversation: &Conversation) {
            let text = write(conversation).expect("written");
            fs::write(self.path().join(CONVERSATION), text).expect("kept");
        }

        fn conversation(&self) -> Conversation {
            let text = fs::read_to_string(self.path().join(CONVERSATION)).expect("read");
            let id = ConversationId::of(&call(1, Duty::Search));
            read(CONVERSATION, Some(&text), &id)
                .expect("a record")
                .expect("one")
        }

        /// Check `round` as `id` on `account`, each call answered by `reply`.
        fn check(
            &self,
            (round, id, account): (&Round, &CallId, &str),
            lost_counts: bool,
            reply: &dyn Fn(&Launch, &Path) -> Result<Brought, String>,
        ) -> Result<Ended<Checked>, String> {
            let review = [("diff-1.patch".to_owned(), "the whole".to_owned())];
            let material = Material {
                note: "the note",
                repairs: &round.repairs,
                changes: &round.changes,
                review: &review,
            };
            check(
                &Asked {
                    dir: self.path(),
                    call: id,
                    runs_on: &runs_on(account),
                    material: &material,
                    repairs: &round.named,
                    lost_counts,
                },
                &mut |launch, stage| {
                    self.launches.borrow_mut().push(launch.clone());
                    reply(launch, stage)
                },
            )
        }

        fn launched(&self) -> usize {
            self.launches.borrow().len()
        }
    }

    fn brought(session: &str, answer: String, total: u64) -> Brought {
        Brought {
            ran: Ran::Answered,
            answer,
            session: Some(session.to_owned()),
            spent: spent(session, total),
        }
    }

    fn never(_: &Launch, _: &Path) -> Result<Brought, String> {
        panic!("a call that was not due")
    }

    /// #9830: the first repair satisfies the example alone and fails its
    /// check, which finds a regression too. The second one carries evidence
    /// for the recovery. Both checks go on in the search's session.
    #[test]
    fn a_superficial_repair_fails_its_check_and_a_complete_one_passes() {
        let reviewer = Reviewer::new();
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let found = "## 7b-1. not done: a file cut in a line still reads\n## new 1. the lock stays\nat: src/a.rs:20\nAfter a refusal nobody can write.\nAssumption: none\nRepair: let it go\nnew: 1";
        let ended = reviewer
            .check((&first, &id, "a"), false, &|launch, stage| {
                assert_eq!(launch.resume.as_deref(), Some(THREAD));
                let settled = fs::read_to_string(stage.join("settled.md")).expect("settled");
                assert!(settled.contains("case 2: cut in a line"), "{settled}");
                assert!(stage.join("review/diff-1.patch").is_file());
                Ok(brought(THREAD, says('c', found), 130))
            })
            .expect("checked");
        let Ended::Answered(checked) = ended else {
            panic!("{ended:?}");
        };
        assert_eq!(checked.still_due(&first.repairs), [due()]);
        let inventory = checked.inventory();
        assert_eq!(inventory.sorting, Sorting::Pending);
        assert_eq!(inventory.claims.len(), 1);
        // Asked for again, it gives the same claims and launches nothing.
        let again = reviewer.check((&first, &id, "a"), false, &never);
        assert_eq!(again, Ok(Ended::Answered(checked)));

        let second = round(2, 'd', "test a_stop_while_reading: the file stays");
        let Answer::Fixed(fix) = &second.repairs.answers[0] else {
            panic!("a repair");
        };
        assert!(
            (fix.evidence().iter()).any(|one| one.reference == "a_stop_while_reading"),
            "the recovery"
        );
        let ended = reviewer.check((&second, &call(3, Duty::Check), "a"), false, &|_, _| {
            Ok(brought(THREAD, says('d', DONE), 150))
        });
        let Ok(Ended::Answered(checked)) = ended else {
            panic!("{ended:?}");
        };
        assert_eq!(checked.still_due(&second.repairs), []);
        let conversation = reviewer.conversation();
        assert_eq!(conversation.generations.len(), 1);
        assert_eq!(conversation.used().0.input, 150);
        assert_eq!(reviewer.launched(), 2);
    }

    /// A lost session, another account and a stand-in each begin a session
    /// that gets everything, and the claims come out the same.
    #[test]
    fn a_session_that_cannot_go_on_is_replaced_with_its_reason() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let stand_in = CallId {
            reviewer: Party::new("child-proposer").expect("party"),
            stands_for: Some(id.reviewer.clone()),
            ..id.clone()
        };
        for (id, account, began, calls) in [
            (&id, "a", Began::Lost, 2),
            (&id, "b", Began::OtherAccount, 1),
            (&stand_in, "a", Began::StandIn, 1),
        ] {
            let reviewer = Reviewer::new();
            let ended = reviewer.check((&first, id, account), false, &|launch, stage| {
                if launch.resume.is_some() {
                    return Ok(Brought {
                        ran: Ran::SessionLost {
                            why: "no such session".to_owned(),
                        },
                        answer: String::new(),
                        session: None,
                        spent: Spent {
                            whole: true,
                            ..Spent::default()
                        },
                    });
                }
                assert_eq!(launch.began, began);
                let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
                assert!(brief.contains("the repository's rules in full"), "{brief}");
                assert!(stage.join("review/diff-1.patch").is_file());
                Ok(brought("s2", says('c', DONE), 40))
            });
            assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
            assert_eq!(reviewer.launched(), calls);
            let conversation = reviewer.conversation();
            assert_eq!(conversation.generations.len(), 2);
            assert_eq!(conversation.generations[1].began, began);
            assert_eq!(conversation.used().0.input, 140);
            assert!(reviewer.check((&first, id, account), false, &never).is_ok());
        }
    }

    /// A stop before the launch, after it, after the answer and while the usage
    /// is written.
    #[test]
    fn a_stopped_check_goes_on_and_repeats_no_call() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        // Before the launch: the choice stands, whatever the account is now.
        let reviewer = Reviewer::new();
        let mut conversation = reviewer.conversation();
        conversation.plan(&id, &runs_on("a")).expect("planned");
        reviewer.keep(&conversation);
        let started = RefCell::new(String::new());
        let file = reviewer.path().join(CONVERSATION);
        let answer = |launch: &Launch, _: &Path| {
            assert_eq!(launch.runs_on, runs_on("a"));
            assert_eq!(launch.resume.as_deref(), Some(THREAD));
            *started.borrow_mut() = fs::read_to_string(&file).expect("saved");
            Ok(brought(THREAD, says('c', DONE), 130))
        };
        let ended = reviewer.check((&first, &id, "b"), false, &answer);
        let after = fs::read_to_string(&file).expect("saved");
        assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
        // After the answer, the usage not yet written.
        fs::write(&file, &*started.borrow()).expect("as at the stop");
        assert_eq!(reviewer.check((&first, &id, "a"), false, &never), ended);
        assert_eq!(fs::read_to_string(&file).expect("saved"), after);
        assert_eq!(reviewer.conversation().used().0.input, 130);
        // After the launch, with no reply.
        let reply = reviewer.path().join("check-2-1/child-generic-1/reply.json");
        let kept = fs::read(&reply).expect("the reply");
        fs::remove_file(&reply).expect("removed");
        fs::write(&file, &*started.borrow()).expect("as at the stop");
        let ended = reviewer.check((&first, &id, "a"), false, &never);
        assert_eq!(ended, Ok(Ended::Uncertain(Box::new(id.clone()))));
        let ended = reviewer.check((&first, &id, "a"), true, &|_, _| {
            Ok(brought(THREAD, says('c', DONE), 160))
        });
        assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
        let conversation = reviewer.conversation();
        assert_eq!(conversation.used().0.input, 160);
        assert_eq!(conversation.used().1, 1, "the lost call stays visible");
        assert_eq!(reviewer.launched(), 2);
        // The late reply is kept from the answers, and is below what was seen.
        fs::write(&reply, kept).expect("late");
        let again = reviewer.check((&first, &id, "a"), false, &never);
        assert_eq!(again, ended);
        assert_eq!(reviewer.conversation().used().0.input, 160);
    }

    #[test]
    fn an_answer_that_cannot_be_read_gets_one_more_attempt() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let reviewer = Reviewer::new();
        let ended = reviewer.check((&first, &id, "a"), false, &|_, stage| {
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            let second = stage.starts_with(reviewer.path().join("check-2-1/child-generic-2"));
            assert_eq!(
                brief.contains("could not be read: not judged: 7b-1"),
                second
            );
            Ok(brought(THREAD, says('c', "new: 0"), 110))
        });
        assert_eq!(ended, Ok(Ended::Failed("not judged: 7b-1".to_owned())));
        assert_eq!(reviewer.launched(), 2);
        assert_eq!(reviewer.check((&first, &id, "a"), true, &never), ended);
        // Begun for one head, it is no check of another.
        let other = round(1, 'd', "none: it writes nothing");
        let refused = reviewer.check((&other, &id, "a"), false, &never);
        assert!(
            refused
                .expect_err("other commits")
                .contains("begun for something else")
        );
    }

    /// A launch that was stopped, had no login or never began ends the work for
    /// now, on either attempt and after a stop of larch too. It spends none.
    #[test]
    fn a_launch_that_was_no_attempt_leaves_the_attempt() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let ran = |ran: Ran| Brought {
            ran,
            ..brought(THREAD, String::new(), 110)
        };
        let why = || "no such directory".to_owned();
        for (ran, expected, used) in [
            (Ok(ran(Ran::Stopped)), Ended::Stopped, 110),
            (Ok(ran(Ran::SignedOut)), Ended::SignedOut, 110),
            (Err(why()), Ended::NotLaunched(why()), 100),
        ] {
            for failed_before in [false, true] {
                let reviewer = Reviewer::new();
                let file = reviewer.path().join(CONVERSATION);
                let started = RefCell::new(String::new());
                let halts = |launch: &Launch, _: &Path| {
                    assert_eq!(launch.runs_on, runs_on("a"));
                    if failed_before && reviewer.launched() == 1 {
                        return Ok(brought(THREAD, says('c', "new: 0"), 100));
                    }
                    *started.borrow_mut() = fs::read_to_string(&file).expect("saved");
                    ran.clone()
                };
                for account in ["a", "b", "a"] {
                    let ended = reviewer.check((&first, &id, account), false, &halts);
                    assert_eq!(ended, Ok(expected.clone()));
                }
                // Stopped after the reply was saved.
                fs::write(&file, &*started.borrow()).expect("as at the stop");
                let ended = reviewer.check((&first, &id, "a"), false, &never);
                assert_eq!(ended, Ok(expected.clone()));
                assert_eq!(reviewer.conversation().used().0.input, used);
                let launched = reviewer.launched();
                let ended = reviewer.check((&first, &id, "a"), false, &|_, _| {
                    Ok(brought(THREAD, says('c', "new: 0"), 120))
                });
                assert_eq!(ended, Ok(Ended::Failed("not judged: 7b-1".to_owned())));
                let left = if failed_before { 1 } else { 2 };
                assert_eq!(reviewer.launched() - launched, left);
                assert_eq!(reviewer.conversation().used().0.input, 120);
            }
        }
    }

    /// A stand-in finds the call of the one it stands for: its saved answer is
    /// the work's, and without one nothing is launched until it counts as lost.
    #[test]
    fn a_stand_in_takes_no_work_that_may_be_done() {
        let first = round(1, 'c', "none: it writes nothing");
        let id = call(2, Duty::Check);
        let stand_in = CallId {
            reviewer: Party::new("child-proposer").expect("party"),
            stands_for: Some(id.reviewer.clone()),
            ..id.clone()
        };
        let reviewer = Reviewer::new();
        let file = reviewer.path().join(CONVERSATION);
        let started = RefCell::new(String::new());
        let ended = reviewer.check((&first, &id, "a"), false, &|_, _| {
            *started.borrow_mut() = fs::read_to_string(&file).expect("saved");
            Ok(brought(THREAD, says('c', DONE), 130))
        });
        for _ in 0..2 {
            fs::write(&file, &*started.borrow()).expect("as at the stop");
            assert_eq!(
                reviewer.check((&first, &stand_in, "a"), false, &never),
                ended
            );
            assert_eq!(
                reviewer.conversation().used(),
                (spent(THREAD, 130).usage, 0)
            );
            assert_eq!(
                reviewer.check((&first, &stand_in, "a"), false, &never),
                ended
            );
        }
        fs::remove_file(reviewer.path().join("check-2-1/child-generic-1/reply.json"))
            .expect("removed");
        fs::write(&file, &*started.borrow()).expect("as at the stop");
        let uncertain = reviewer.check((&first, &stand_in, "a"), false, &never);
        assert_eq!(uncertain, Ok(Ended::Uncertain(Box::new(id))));
        let ended = reviewer.check((&first, &stand_in, "a"), true, &|launch, _| {
            assert_eq!(launch.began, Began::StandIn);
            Ok(brought("s2", says('c', DONE), 40))
        });
        assert!(matches!(ended, Ok(Ended::Answered(_))), "{ended:?}");
        assert_eq!(reviewer.launched(), 2);
    }

    fn commit_file(dir: &Path, name: &str, text: &str, subject: &str) -> Commit {
        fs::write(dir.join(name), text).expect("written");
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "--quiet", "-m", subject]);
        head(dir)
    }

    fn head(dir: &Path) -> Commit {
        Commit::new(&git(dir, &["rev-parse", "HEAD"])).expect("commit")
    }

    /// Two pushes since the review: the repair, then a merge of the target,
    /// resolved by hand.
    #[test]
    fn the_change_since_the_review_marks_what_the_target_brought() {
        let folder = RunFolder::new();
        let dir = folder.path();
        git(dir, &["init", "--quiet", "-b", "main"]);
        let base = commit_file(dir, "a.txt", "one\n", "base");
        git(dir, &["checkout", "--quiet", "-b", "pr"]);
        let reviewed = commit_file(dir, "a.txt", "ours\n", "the change");
        let repaired = commit_file(dir, "repair.txt", "repair\n", "the repair");
        git(dir, &["checkout", "--quiet", "main"]);
        fs::write(dir.join("a.txt"), "theirs\n").expect("written");
        let target = commit_file(dir, "later.txt", "later\n", "the target");
        git(dir, &["checkout", "--quiet", "pr"]);
        let merge = ["merge", "--no-ff", "--no-edit", "main"];
        assert!(!recorded_merge("repair_check", dir, &merge), "a conflict");
        fs::write(dir.join("a.txt"), "both\n").expect("written");
        git(dir, &["add", "a.txt"]);
        git(dir, &["commit", "--quiet", "--no-edit"]);
        let merged = head(dir);
        let at = |base: &Commit, head: &Commit| Revision {
            of: "acme/widgets#12".to_owned(),
            base: base.clone(),
            head: head.clone(),
        };
        let runner = RecordedGit::new("repair_check");
        let clone = ReviewClone::new(dir, &runner);
        let change = LarchRuntime::current_thread()
            .expect("runtime")
            .block_on(since(
                &clone,
                (&at(&base, &reviewed), &at(&target, &merged)),
                std::slice::from_ref(&repaired),
            ))
            .expect("the change");
        assert!(change.goes_on);
        assert_eq!(
            change.files,
            [
                (Origin::Both, "a.txt".to_owned()),
                (Origin::Target, "later.txt".to_owned()),
                (Origin::Own, "repair.txt".to_owned()),
            ]
        );
        assert!(change.own.contains("+both") && change.own.contains("+repair"));
        assert!(!change.own.contains("later.txt"), "{}", change.own);
        assert!(change.target.contains("+later") && !change.target.contains("a.txt"));
        assert!(change.resolutions.contains("conflict in a.txt"));
        let pushes: Vec<_> = (change.pushes.iter())
            .map(|push| {
                let commits = push.commits.iter();
                let commits: Vec<_> = commits.map(|(origin, id, _)| (*origin, id)).collect();
                (&push.head, commits)
            })
            .collect();
        assert_eq!(
            pushes,
            [
                (&repaired, vec![(Origin::Own, &repaired)]),
                (
                    &merged,
                    vec![(Origin::Target, &target), (Origin::Own, &merged)]
                ),
            ]
        );
    }
}
