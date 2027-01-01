//! The questions that a session tells the loop's driver of while it works (#10686), on
//! both fake forges.
#[cfg(test)]
mod telling_tests {
    use super::super::{
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use crate::implement_epic_commands::{
        binding::Pace, looping::record_answer, telling::due, waitlist::ask_once,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        table::{WaitingKind, WaitingRow},
    };
    use std::fs;

    const MESSAGE: &str = "send notice:questions";
    const DONE: [&str; 2] = ["--done", "notice:questions"];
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
        let dir = host.looped.dir().display().to_string();
        verb(&["loop-answer", "--loop", &dir, "--open"])
            .expect("open")
            .lines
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

    /// One whose message failed is told by the next session, and by no call before.
    #[test]
    fn a_message_that_failed_goes_out_in_the_next_session() {
        let mut host = at_work(ForgeKind::GitHub);
        assert_eq!(host.started("a.1", "id-a", "a own"), MESSAGE);
        let failed = ["--failed", "notice:questions", "--why", "no such agent"];
        assert_eq!(host.after(&failed), "wait -");
        assert!(!telling(&host));
        verb(&["checkpoint", "--run", &host.dir()]).expect("checkpoint");
        host.broken_off_quietly(2);
        assert!(telling(&host));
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

    /// What the operator is asked can be read while the record of what was told can't.
    #[test]
    fn a_damaged_record_is_no_message() {
        let host = at_work(ForgeKind::GitHub);
        let file = host.looped.dir().join("told-questions.tsv");
        fs::write(&file, [0xff, b'\n']).expect("damaged");
        let why = host.refused(&["--started", "a.1", "--agent", "id-a"]);
        assert!(why.contains("told-questions.tsv"), "{why}");
        assert_eq!(open(&host), [ASKED]);
    }
}
