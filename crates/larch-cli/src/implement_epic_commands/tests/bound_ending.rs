//! The end of a session and the recording of a result, each cut at every durable
//! write (#9740), on both fake forges.
#[cfg(test)]
mod bound_ending_tests {
    use super::super::{
        names,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use crate::implement_epic_commands::{
        binding::Pace,
        carrying::{CONTINUATION_READ, CONTINUED},
        outcomes::{forget, keep, read},
        session_command::results::asked,
        session_requests::{requests_of, save},
    };
    use larch_core::implement_epic::{
        blocks,
        looping::{SessionHandback, SessionVerdict, parse_session_for},
        table::StepState,
    };
    use larch_test_support::LostWrite;
    use std::{fs, path::PathBuf};

    fn hand_back_file(host: &Host, n: u32) -> PathBuf {
        host.looped.dir().join(format!("session-{n}.md"))
    }

    fn handed_back(host: &Host, n: u32) -> SessionHandback {
        let text = fs::read_to_string(hand_back_file(host, n)).expect("hand-back");
        parse_session_for(&text, n, 3).expect("in form")
    }

    /// `a` is under way, recorded, and its session winds down.
    fn winding(host: Host) -> Host {
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        host.run.write("draining", "\n").expect("drain");
        host.hand_back("a", "more", "round 1 triage", None);
        host.agent("id-a", "a own", Says::Ended);
        host
    }

    /// The epic, the run and the continuation say the same of `a`.
    fn agrees(host: &Host, kind: larch_core::implement_epic::forge::ForgeKind) {
        let body = host.looped.world.forge.state().issues[names(kind).epic]
            .body
            .clone();
        let state = blocks::read_block(&body, "state").expect("state");
        assert!(state.contains("doing"), "{state}");
        let table = host.run.table().expect("table");
        assert_eq!(table.get("a").expect("a").state, StepState::Doing);
        let text = host.run.read("continue.md");
        assert!(text.contains(&host.step_dir("a").display().to_string()));
        let kept = blocks::read_block(&body, "continuation").expect("continuation");
        assert!(kept.contains("#### Where the run stands"), "{kept}");
        assert_eq!(host.run.read("running").trim().trim_matches('-'), "");
    }

    /// Acceptance 2: whatever cuts the end off, the next call makes the same end,
    /// also when what began it holds no more.
    #[test]
    fn a_cut_end_is_made_again_as_the_same_one() {
        for kind in KINDS {
            for cut in ["continue.md", "checkpoint", "hand-back"] {
                let host = winding(Host::new(kind, &[("a", ""), ("b", "a")]).begun());
                let blocked = match cut {
                    "continue.md" => Some(host.run.dir.join("continue.md")),
                    "hand-back" => Some(hand_back_file(&host, 1)),
                    _ => None,
                };
                if let Some(path) = &blocked {
                    fs::create_dir_all(path.join("x")).expect("in the way");
                }
                let lost = || &host.looped.world.forge;
                if cut == "checkpoint" {
                    // One checkpoint keeps the record, the last one gets through
                    // no more.
                    host.run.write("checkpointed", "").expect("saved");
                    let mut state = lost().state();
                    state.lost_writes.extend([LostWrite::Dropped; 40]);
                }
                for _ in 0..2 {
                    let called = host.call_at(&Pace::fake(Host::now()), &[]);
                    match called.map(|done| done.lines) {
                        Ok(lines) => {
                            assert_eq!(lines[0], "action judge ending", "{cut}");
                            let then = format!("then session --run {}", host.dir());
                            assert!(lines.contains(&then), "{lines:?}");
                        }
                        Err(why) => assert!(why.contains("session-1.md"), "{cut}: {why}"),
                    }
                    assert!(!hand_back_file(&host, 1).is_file());
                    assert!(host.run.exists("ending"), "{cut}");
                    // The end that began goes on, though nothing drains now.
                    fs::remove_file(host.run.dir.join("draining")).ok();
                }
                if let Some(path) = &blocked {
                    fs::remove_dir_all(path).expect("out of the way");
                }
                lost().state().lost_writes.clear();
                assert_eq!(host.next(), "end wind-down", "{cut}");
                assert!(!host.run.exists("ending"));
                assert_eq!(handed_back(&host, 1).verdict, SessionVerdict::Next);
                agrees(&host, kind);
            }
        }
    }

    /// Each reason has its verdict, and an approval still lifted wins.
    #[test]
    fn a_reason_gives_the_verdict() {
        for (files, end, verdict) in [
            (&["tripped"][..], "end tripwire", SessionVerdict::Tripwire),
            (
                &["tripped", "approvals-left"],
                "end blocked",
                SessionVerdict::Blocked,
            ),
        ] {
            let host = Host::new(KINDS[0], &[("a", "")]).begun();
            for file in files {
                host.run.write(file, "what stopped it\n").expect("stop");
            }
            assert_eq!(host.next(), end);
            let back = handed_back(&host, 1);
            assert_eq!(back.verdict, verdict);
            assert!(back.why.contains("what stopped it"), "{}", back.why);
        }
    }

    /// What the operator left is carried on in its own words until it is done.
    #[test]
    fn open_instructions_outlive_the_session() {
        for kind in KINDS {
            let mut host = Host::new(kind, &[("a", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            host.broken_off_quietly(2);
            host.run
                .write(
                    CONTINUED,
                    "#### Where the run stands\nx\n#### First\n- Ask for y.\n  With z.\n- Done one.\n#### Instructions\nKeep the rule.\n",
                )
                .expect("read");
            host.run.write(CONTINUATION_READ, "").expect("read");
            let words = ["continuation-mark", "--run", &host.dir()];
            let done = [&words[..], &["--entry", "2", "--done", "it is"]].concat();
            verb(&done).expect("done");
            host.run.write("tripped", "tripped\n").expect("stop");
            host.agent("id-a", "a own", Says::Ended);
            let mut last = host.next();
            for _ in 0..6 {
                if last.starts_with("end ") {
                    break;
                }
                last = host.next();
            }
            assert_eq!(last, "end tripwire");
            let text = host.run.read("continue.md");
            let (_, rest) = text.split_once("#### First\n").expect("first");
            assert_eq!(
                rest,
                "- Ask for y.\n  With z.\n#### Instructions\nKeep the rule.\n"
            );
        }
    }

    /// Acceptance 2: what a record asked of the session is asked again until it
    /// says that it acted, wherever the record was cut off.
    #[test]
    fn a_cut_record_asks_the_same_again() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
            host.hand_back("a", "escalate", "-", None);
            let file = host.step_dir("a").join("handback.md");
            let text = fs::read_to_string(&file).expect("hand-back");
            let text = text.replace("end: ", "escalate: question which of the two\nend: ");
            fs::write(&file, text).expect("hand-back");
            host.agent("id-a", "a own", Says::Ended);
            let first = host.call(&[]);
            assert_eq!(first[0], "action judge a.1", "{first:?}");
            assert!(
                first.iter().any(|line| line.contains("which of the two")),
                "{first:?}"
            );
            let saved = host.run.table().expect("table");
            for lost in [&["outcome"][..], &["outcome", "settled-request"]] {
                for name in lost {
                    fs::remove_file(host.step_dir("a").join(name)).expect("lost");
                }
                // The request is closed after all of that.
                let mut asked = requests_of(&host.step_dir("a")).expect("requests");
                asked[0].ended = None;
                save(&host.step_dir("a"), &asked[0]).expect("open");
                host.run.write("session-told", "").expect("told");
                let again = host.call(&[]);
                assert_eq!(again[0], "action judge a.1", "{lost:?}: {again:?}");
                assert!(
                    again.iter().any(|line| line.contains("which of the two")),
                    "{again:?}"
                );
                assert_eq!(host.run.table().expect("table"), saved);
            }
            assert_ne!(host.after(&["--done", "a.1"]), "judge a.1");
        }
    }

    /// A result whose lines nobody settled comes to the next session as it was.
    #[test]
    fn an_unsettled_result_outlives_the_session() {
        for kind in KINDS {
            let mut host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            host.finish("a");
            let dir = host.step_dir("a");
            fs::create_dir_all(&dir).expect("step");
            keep(&dir, "a:land-1", &["refused what it said".to_owned()]).expect("kept");
            host.run.write("draining", "\n").expect("drain");
            let act = host.call(&[]);
            assert_eq!(act[0], "action judge a:land-1", "{act:?}");
            assert_eq!(host.next(), "end wind-down");
            let text = host.run.read("continue.md");
            assert!(text.contains(&dir.display().to_string()), "{text}");
            assert!(!text.contains("open judge a:land-1"), "{text}");
            host.looped.end();
            host.run = Host::session(&host.looped, 2, None);
            host.read_on();
            let mut act = Vec::new();
            for _ in 0..6 {
                act = host.call(&[]);
                if act[0].starts_with("action judge a:land-1") {
                    break;
                }
            }
            assert_eq!(act[0], "action judge a:land-1", "{act:?}");
            assert!(act.contains(&"line refused what it said".to_owned()));
            assert_ne!(host.after(&["--done", "a:land-1"]), "judge a:land-1");
        }
    }

    /// What the last checkpoint asks for is in the end, the hand-back and the
    /// continuation, however much it is.
    #[test]
    fn a_child_without_a_step_is_told_at_the_end() {
        for kind in KINDS {
            for many in [1, 70] {
                let n = names(kind);
                let mut host = Host::new(kind, &[("a", "")]).begun();
                let child = |at: u32| format!("{}#{}", n.app, 900 + at);
                let forge = &host.looped.world.forge;
                for at in 1..=many {
                    forge.add_issue(&child(at), "New", "text");
                    let parent = Some(n.epic.to_owned());
                    let issue = child(at);
                    forge.state().issues.get_mut(&issue).expect("child").parent = parent;
                }
                host.run.write("draining", "\n").expect("drain");
                let end = host.call(&[]);
                assert_eq!(end[0], "action end wind-down", "{end:?}");
                let text = host.run.read("continue.md");
                for at in [1, many] {
                    let told = format!("nostep {} ", child(at));
                    assert!(end.iter().any(|line| line.contains(&told)), "{end:?}");
                    assert_eq!(text.matches(&told).count(), 1, "{text}");
                }
                let back = fs::read_to_string(hand_back_file(&host, 1)).expect("hand-back");
                assert!(back.contains(&format!("nostep {}", child(1))), "{back}");
                // The next session settles none of it, and says each once.
                host.looped.end();
                host.run = Host::session(&host.looped, 2, None);
                host.read_on();
                host.run.write("draining", "\n").expect("drain");
                let ended = (0..6).any(|_| host.next() == "end wind-down");
                assert!(ended);
                let text = host.run.read("continue.md");
                for at in [1, many] {
                    let told = format!("nostep {} ", child(at));
                    assert_eq!(text.matches(&told).count(), 1, "{text}");
                }
            }
        }
    }

    /// A question that the last checkpoint asks is on the epic when the session
    /// ends.
    #[test]
    fn a_question_of_the_last_checkpoint_is_published() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            let table = host.run.table().expect("table");
            let issue = table.get("b").expect("b").issue.clone().expect("issue");
            let forge = &host.looped.world.forge;
            forge.state().issues.get_mut(&issue).expect("child").open = false;
            host.run.write("draining", "\n").expect("drain");
            assert_eq!(host.next(), "end wind-down");
            let rows = host.run.waiting().expect("rows");
            assert_eq!(rows.len(), 1, "{rows:?}");
            let body = forge.state().issues[names(kind).epic].body.clone();
            assert!(rows[0].why.contains("closed by a person"), "{rows:?}");
            assert!(body.contains(&rows[0].why), "{body}");
        }
    }

    /// What a checkpoint repaired, asked of the operator or left so is not asked
    /// of the session.
    #[test]
    fn a_line_that_asks_nothing_is_not_told() {
        let lines = [
            "unadopted a/app#1 child limit",
            "differs a a/app#1 closed, step is doing",
            "differs a a/app#1 not adopted: another parent",
            "repaired a a/app#1 open",
            "differs a a/app#2 not repaired: no answer",
            "comment costs refused too long",
            "comment costs written",
        ];
        assert_eq!(
            asked(&lines.map(str::to_owned)),
            [
                "note checkpoint: differs a a/app#2 not repaired: no answer",
                "note checkpoint: comment costs refused too long",
            ]
        );
    }

    /// A job of this session is none of an earlier one with the same name.
    #[test]
    fn a_job_that_begins_forgets_its_namesake() {
        let host = Host::new(KINDS[0], &[("a", "")]);
        let dir = host.step_dir("a");
        fs::create_dir_all(&dir).expect("step");
        let names = || read(&dir).expect("read").map(|kept| kept.name);
        keep(&dir, "a.1", &[]).expect("kept");
        for name in ["a:land-10", "a:land-1", "a:land-1:refused"] {
            keep(&dir, name, &[]).expect("kept");
        }
        forget(&dir, "a:land-1").expect("forgotten");
        assert_eq!(names().as_deref(), Some("a:land-10"));
        forget(&dir, "a:land-10").expect("forgotten");
        assert_eq!(names().as_deref(), Some("a.1"));
        forget(&dir, "a.1").expect("forgotten");
        assert_eq!(names(), None);
        keep(&dir, "a:land-1", &["refused x".to_owned()]).expect("kept");
        forget(&dir, "a:land-1").expect("it waits");
        assert_eq!(names().as_deref(), Some("a:land-1"));
    }
}
