//! The questions that a session tells the loop's driver of while it works (#10686), on
//! both fake forges.
#[cfg(test)]
mod telling_tests {
    use super::super::{
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use crate::implement_epic_commands::{
        Verb,
        binding::Pace,
        ledger::{conclude, read_epic},
        looping::record_answer,
        origins::read_inbox,
        telling::due,
        waitlist::ask_once,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        looping::Terminal,
        table::{WaitingKind, WaitingRow},
    };
    use std::{fs, os::unix::fs::symlink};

    const MESSAGE: &str = "send notice:questions";
    const DONE: [&str; 2] = ["--done", "notice:questions"];
    const CONTINUATION: &str = "#### Where the run stands\nPhase: children cycle 0 round 0\n#### First\nx\n#### Instructions\nnone.\n";
    const ASKED: &str = "question\tq1\tc\tWall (order): May it go on?";

    /// `a` is at work, and the operator is asked whether `c` may start.
    fn at_work(kind: ForgeKind) -> Host {
        let host = Host::new(kind, &[("a", ""), ("c", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        host.ask("c");
        host.agent("id-a", "a own", Says::Working);
        host
    }

    fn open(host: &Host) -> Vec<String> {
        open_of(host, "q1").expect("open").lines
    }

    fn open_of(host: &Host, refs: &str) -> Verb {
        let dir = host.looped.dir().display().to_string();
        verb(&["loop-answer", "--loop", &dir, "--open", refs])
    }

    fn answer(host: &Host, question: &str) {
        let pace = Pace::fake(0);
        record_answer(&host.looped.dir(), question, "go ahead", None, &pace).expect("recorded");
    }

    fn settle(host: &Host, question: &str) {
        let run = host.dir();
        verb(&["waiting-settle", "--run", &run, "--reference", question]).expect("settled");
    }

    /// Acceptance 1: the message goes out once, without the question's words, and the
    /// answer has the step go on in the same session.
    #[test]
    fn a_question_is_told_once_and_answered_while_the_session_runs() {
        for kind in KINDS {
            let host = at_work(kind);
            let lines = host.call(&["--started", "a.1", "--agent", "id-a"]);
            assert_eq!(lines[0], format!("action {MESSAGE}"));
            assert_eq!(
                lines[1..3],
                ["agent main", "say larch questions of session 1: q1"]
            );
            assert!(!lines.join("\n").contains("May it go on"), "{lines:?}");
            assert_eq!(host.after(&DONE), "wait -");
            assert_eq!(host.next(), "wait -");
            assert_eq!(open(&host), [ASKED]);
            answer(&host, "q1");
            // Nobody is shown it any more.
            assert_eq!(open(&host), ["none"]);
            assert_eq!(host.next(), "judge inbox");
            settle(&host, "q1");
            // Its first start was withdrawn when the question came.
            assert_eq!(host.next(), "start c.2");
            let given = host.all_given();
            assert_eq!(given.iter().filter(|act| *act == MESSAGE).count(), 1);
        }
    }

    /// Acceptance 2: nobody answers, so the session's end asks, once, and the next
    /// session tells nothing of it.
    #[test]
    fn a_question_without_an_answer_stands_at_the_end() {
        for kind in KINDS {
            let mut host = at_work(kind);
            assert_eq!(host.started("a.1", "id-a", "a own"), MESSAGE);
            assert_eq!(host.after(&DONE), "wait -");
            host.agent("id-a", "a own", Says::Ended);
            host.hand_back_read("a");
            host.finish("a");
            let end = host.call(&[]);
            assert_eq!(end[0], "action end operator", "{end:?}");
            hands_back(&host, &end);
            let ended = host.looped.end();
            assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
            let asked = ended.iter().filter(|line| *line == ASKED).count();
            assert_eq!(asked, 1, "{ended:?}");
            assert_eq!(open(&host), ["none"]);
            // The operator answers another one, so the loop goes on.
            host.run = Host::session(&host.looped, 2, None);
            host.read_on();
            assert_eq!(open(&host), [ASKED]);
            assert!(!telling(&host));
        }
    }

    /// An answer that came after the session's last look is asked for no second time, and
    /// the next session goes on with it. One that an approval which isn't back keeps from
    /// it goes on with nothing.
    #[test]
    fn an_answer_before_the_end_is_not_asked_again() {
        for (kind, lifted) in KINDS
            .into_iter()
            .zip([false, false])
            .chain([(KINDS[0], true)])
        {
            let host = at_work(kind);
            assert_eq!(host.started("a.1", "id-a", "a own"), MESSAGE);
            host.agent("id-a", "a own", Says::Ended);
            host.hand_back_read("a");
            host.finish("a");
            let end = host.call(&[]);
            assert_eq!(end[0], "action end operator", "{end:?}");
            hands_back(&host, &end);
            let mut rows = host.run.waiting().expect("rows");
            rows.push(WaitingRow {
                reference: "q2".to_owned(),
                ..rows[0].clone()
            });
            if !lifted {
                // One more is still open.
                host.run.save_waiting(&rows).expect("rows");
            }
            answer(&host, "q1");
            if lifted {
                host.run
                    .write("approvals-left", "left it so\n")
                    .expect("left");
            }
            let ended = host.looped.end();
            let goes_on = ended[0].starts_with("start\t");
            assert_eq!(goes_on, !lifted, "{ended:?}");
            assert!(!ended.iter().any(|line| line.starts_with("question\t")));
            // The loop is stopped, and the next session tells of what is open.
            let dir = host.looped.dir();
            assert_eq!(dir.join("stopped").exists(), lifted);
            assert!(!dir.join("told-questions.tsv").exists());
            let answers = fs::read_to_string(dir.join("answers.md"));
            assert!(answers.expect("kept").contains("go ahead"));
        }
    }

    /// A later message has the driver show what it names, and nothing that an earlier one
    /// named.
    #[test]
    fn a_later_message_asks_nothing_over_again() {
        let host = at_work(ForgeKind::GitHub);
        assert_eq!(host.started("a.1", "id-a", "a own"), MESSAGE);
        let mut rows = host.run.waiting().expect("rows");
        rows.push(WaitingRow {
            reference: "q2".to_owned(),
            ..rows[0].clone()
        });
        host.run.save_waiting(&rows).expect("rows");
        let lines = host.call(&DONE);
        assert_eq!(lines[2], "say larch questions of session 1: q2");
        let second = ASKED.replace("q1", "q2");
        assert_eq!(open_of(&host, "q2").expect("open").lines, [&*second]);
        assert_eq!(
            open_of(&host, "q1,q2").expect("open").lines,
            [ASKED, &second]
        );
        assert_eq!(host.next(), "wait -");
    }

    /// The session agent's reply is the file that the end names.
    fn hands_back(host: &Host, end: &[String]) {
        let file = end.iter().find_map(|line| line.strip_prefix("hand-back "));
        let text = fs::read_to_string(file.expect("a file")).expect("it");
        let to = host.looped.dir().join("session-1.md");
        fs::write(to, text).expect("handed back");
        host.agent_of(1, "s1", Says::Ended);
    }

    /// Whether the session has the driver told of a question still.
    fn telling(host: &Host) -> bool {
        !due(&host.run, &Pace::fake(0)).expect("read").is_empty()
    }

    /// After an end that didn't ask, the next session tells of what is open, also where
    /// the message had failed, and no call before does.
    #[test]
    fn the_next_session_tells_what_no_end_asked() {
        let failed = ["--failed", "notice:questions", "--why", "no such agent"];
        for (kind, answer) in [(KINDS[0], &failed[..]), (KINDS[1], &DONE[..])] {
            let mut host = at_work(kind);
            assert_eq!(host.started("a.1", "id-a", "a own"), MESSAGE);
            assert_eq!(host.after(answer), "wait -");
            assert!(!telling(&host));
            verb(&["checkpoint", "--run", &host.dir()]).expect("checkpoint");
            host.broken_off_quietly(2);
            assert!(telling(&host));
        }
    }

    /// No message goes out for a question answered or withdrawn before, for one that the
    /// run decides by itself, or where the session ends and asks by that. Person rows
    /// are the operator's too.
    #[test]
    fn only_what_waits_for_the_operator_is_told() {
        let host = at_work(ForgeKind::GitLab);
        answer(&host, "q1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "judge inbox");
        assert!(!telling(&host));
        settle(&host, "q1");
        let of_run = ask_once(&host.run, &["c".to_owned()], "Which of two?").expect("asked");
        assert!(!telling(&host), "{of_run}");
        let person = WaitingRow {
            kind: WaitingKind::Person,
            reference: "c".to_owned(),
            holds: vec!["c".to_owned()],
            since: "2026-01-01T00:00:00Z".to_owned(),
            why: "Is it done?".to_owned(),
        };
        host.run.save_waiting(&[person]).expect("row");
        assert!(telling(&host));
        host.run.save_waiting(&[]).expect("none");
        assert!(!telling(&host));

        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        host.ask("a");
        assert_eq!(host.next(), "end operator");
    }

    /// What the operator is asked can be read while the record of what was told can't, and
    /// a list that can't be read isn't one without questions.
    #[test]
    fn a_damaged_record_is_named() {
        let host = at_work(ForgeKind::GitHub);
        let file = host.looped.dir().join("told-questions.tsv");
        let (since, id) = ("2026-01-01T00:00:00Z", host.run.session().1);
        for damaged in [
            "\u{0}\n".to_owned(),
            format!("q1\t{since}\n"),
            format!("q1\t{since}\t\n"),
            format!("q1\t{since}\tseen\n"),
            format!("q1\t{since}\t{id}"),
        ] {
            fs::write(&file, damaged).expect("damaged");
            let why = due(&host.run, &Pace::fake(0)).expect_err("read");
            assert!(why.contains("told-questions.tsv"), "{why}");
        }
        let why = host.refused(&["--started", "a.1", "--agent", "id-a"]);
        assert!(why.contains("told-questions.tsv"), "{why}");
        assert_eq!(open(&host), [ASKED]);
        host.run.write("waiting.tsv", "damaged\n").expect("damaged");
        assert!(open_of(&host, "q1").is_err());
    }

    /// A list that can't be read is named and holds no answer back unseen. The end asks what
    /// the epic had last, or says that it doesn't know what there is to ask (#10714).
    #[test]
    fn a_damaged_list_is_no_empty_one() {
        for (kind, published, damaged) in [
            (ForgeKind::GitHub, true, Some("kind\tref\nquestion\tq1\n")),
            // A directory.
            (ForgeKind::GitLab, true, None),
            (ForgeKind::GitHub, false, Some("kind\tref\n")),
        ] {
            let host = Host::new(kind, &[("c", "")]).begun();
            host.ask("c");
            verb(&["checkpoint", "--run", &host.dir()]).expect("checkpoint");
            let run = &host.run.dir;
            if !published {
                fs::remove_file(run.join("epic.md")).expect("no copy");
            }
            let list = run.join("waiting.tsv");
            if let Some(damaged) = damaged {
                fs::write(&list, damaged).expect("damaged");
                // What a link there names stays as it is.
                fs::write(run.join("other"), "other").expect("other");
                symlink(run.join("other"), run.join("waiting-damaged.tsv")).expect("link");
            } else {
                fs::remove_file(&list).expect("no file");
                fs::create_dir(&list).expect("a directory");
            }
            let (dir, pace) = (host.looped.dir(), Pace::fake(0));
            let why = record_answer(&dir, "q1", "go ahead", None, &pace).expect_err("damaged");
            assert!(why.contains("/waiting.tsv: "), "{why}");
            let why = read_inbox(&host.run, &[], &pace).expect_err("damaged");
            assert!(why.contains("/waiting.tsv: "), "{why}");
            let (n, _) = host.run.session();
            let file = run.join("continue.md");
            fs::write(&file, CONTINUATION).expect("continuation");
            let file = file.display().to_string();
            (host.looped).hand_back(n, "blocked", run, &file, "none");
            let end = |cancel| conclude(&dir, &read_epic, &pace, None, cancel, None);
            let (ended, terminal) = end(false).expect("an end");
            let asked = ended
                .iter()
                .any(|line| line.starts_with("question\tq1\tc\t"));
            assert_eq!(asked, published, "{ended:?}");
            assert_eq!(ended[0].starts_with("ask\tblocked"), published, "{ended:?}");
            assert!(ended[1].starts_with("unread\t"), "{ended:?}");
            assert!(ended[1].contains("/waiting"), "{ended:?}");
            // Nobody knows that it has no question.
            assert!(terminal == Some(Terminal::EarlyReturn), "{ended:?}");
            if let Some(damaged) = damaged {
                let kept = ["waiting.tsv", "waiting-damaged.tsv"][usize::from(published)];
                assert_eq!(host.run.read(kept), damaged);
                assert_eq!(host.run.read("other"), "other");
            }
            if published {
                record_answer(&dir, "q1", "go ahead", None, &pace).expect("recorded");
            } else {
                // Cut short, or refused, between the two writes that mend it.
                fs::rename(&list, run.join("waiting-damaged.tsv")).expect("moved");
                let (ended, terminal) = end(false).expect("an end");
                assert!(ended[1].contains("is not known here"), "{ended:?}");
                assert!(terminal == Some(Terminal::EarlyReturn), "{ended:?}");
                let (ended, _) = end(true).expect("an end");
                assert!(ended[0].starts_with("stop\tcancelled"), "{ended:?}");
                assert!(host.run.exists("cancelled"), "{ended:?}");
            }
        }
    }
}
