//! One owner of a step from start to merge (#9829), on both fake forges: the
//! scripted host of the session command wakes it, or can't.
#[cfg(test)]
mod one_owner_tests {
    use super::super::{
        names,
        recovering::recovering_tests::{Says, first},
        session_command::session_command_tests::{Host, verb},
    };
    use crate::implement_epic_commands::{
        OwnerTurnArgs, Verb,
        binding::Pace,
        bindings::set_test_var,
        one_owner::{owe, owner_turn_at},
        session_requests::requests_of,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        requests::{Cause, Channel, Due, How},
    };
    use std::{fs, path::PathBuf};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    fn turn(host: &Host, account: Option<PathBuf>) -> Verb {
        let args = OwnerTurnArgs {
            run: host.run.dir.clone(),
            step: "a".to_owned(),
            account,
        };
        owner_turn_at(&args, &Pace::fake(Host::now()), &host.settings)
    }

    /// What `owner-turn` prints to a's owner.
    fn told(host: &Host) -> Vec<String> {
        turn(host, None).expect("owner-turn").lines
    }

    /// Whether the lines of a request have `start` first in one of them.
    fn has(lines: &[String], start: &str) -> bool {
        lines.iter().any(|line| line.starts_with(start))
    }

    /// a's owner is at work on `a.1`.
    fn begun(kind: ForgeKind, mode: &str) -> Host {
        let host = Host::new(kind, &[("a", "")]);
        host.run
            .write("owner-mode", &format!("{mode}\t-\n"))
            .expect("mode");
        let host = host.begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        host
    }

    /// The owner answers its request, left for `next`, and ends its turn as the
    /// host's `mode` has it. The session records the answer.
    fn answer(host: &Host, mode: &str, next: &str) {
        host.hand_back("a", "more", next, None);
        let account = host.step_dir("a").join("account.md");
        if mode == "waits" {
            let lines = turn(host, Some(account.clone())).expect("owner-turn").lines;
            assert!(has(&lines, "wait: "), "{lines:?}");
        } else {
            let lines = turn(host, Some(account.clone())).expect("owner-turn").lines;
            assert!(has(&lines, "end: "), "{lines:?}");
            host.agent("id-a", "a own", Says::Ended);
        }
        host.after_given("a", &account);
        assert_eq!(host.next(), "record a");
        host.record("a");
    }

    fn findings(host: &Host, round: u32, text: &str) -> String {
        let path = host.step_dir("a").join(format!("findings-{round}.md"));
        fs::write(&path, text).expect("findings");
        path.display().to_string()
    }

    /// Acceptance 1 and 2: two rounds, a red pipeline and a conflict, all done
    /// by one agent, which is woken for positions and repairs alone.
    fn one_identity(kind: ForgeKind, mode: &str) {
        let host = begun(kind, mode);
        let path = findings(&host, 1, "## 1. blocking: wrong\n");
        let red = findings(&host, 3, "## 1. blocking: the job ci/test failed\n");
        let conflict = findings(&host, 4, "## 1. blocking: a conflict with main\n");
        let steps = [
            ("round 1 triage", "position", &path),
            ("round 1 fix", "repair", &path),
            ("round 3 fix", "red", &red),
            ("round 4 fix", "conflict", &conflict),
        ];
        for (number, (next, cause, evidence)) in (2..).zip(steps) {
            answer(&host, mode, next);
            let name = format!("a.{number}");
            if mode == "waits" {
                assert_eq!(host.next(), "wait -");
            } else {
                assert_eq!(host.next(), format!("wake {name}"));
                assert_eq!(host.started(&name, "id-a", "a own"), "wait -");
            }
            let lines = told(&host);
            assert_eq!(lines[0], format!("request {name}"));
            assert!(has(&lines, &format!("due {cause} {evidence}")), "{lines:?}");
        }
        let requests = requests_of(&host.step_dir("a")).expect("requests");
        assert_eq!(requests.len(), 5);
        let to = if mode == "waits" {
            Channel::Serve
        } else {
            Channel::Wake
        };
        for request in &requests[1..] {
            assert_eq!((request.channel, request.agent_id()), (to, Some("id-a")));
        }
        assert!(!host.step_dir("a").join("brief-own-2.md").exists());
        let log = fs::read_to_string(host.step_dir("a").join("log.md")).expect("log");
        for (number, cause) in (2..).zip(["position", "repair", "red", "conflict"]) {
            assert!(
                log.contains(&format!("a.{number} to the owner: {cause}")),
                "{log}"
            );
        }
    }

    #[test]
    fn one_agent_does_every_round_where_the_host_wakes_it() {
        one_identity(ForgeKind::GitHub, "wakes");
    }

    #[test]
    fn one_agent_does_every_round_where_the_host_wakes_it_on_gitlab() {
        one_identity(ForgeKind::GitLab, "wakes");
    }

    /// Acceptance 6: the step comes to the same end where it waits in its turn.
    #[test]
    fn one_agent_does_every_round_where_it_waits_in_its_turn() {
        one_identity(ForgeKind::GitHub, "waits");
    }

    #[test]
    fn one_agent_does_every_round_where_it_waits_in_its_turn_on_gitlab() {
        one_identity(ForgeKind::GitLab, "waits");
    }

    fn red_at(head: &str) -> Due {
        Due {
            head: Some(head.to_owned()),
            ..Due::new(Cause::Red, vec!["the job".to_owned()])
        }
    }

    /// Acceptance 3: a red known before the push is part of the request that is
    /// open, and one of a head that was left opens nothing.
    #[test]
    fn a_red_known_before_the_push_is_repaired_in_it() {
        for kind in KINDS {
            let host = begun(kind, "wakes");
            let n = names(kind);
            host.row("a", |row| {
                row.mr = vec![format!("{}{}7", n.app, n.change)];
                row.head = vec!["b".repeat(40)];
            });
            let dir = host.step_dir("a");
            assert!(!has(&told(&host), "due red"));
            for head in ["b", "b", "c"] {
                owe(&dir, &red_at(&head.repeat(40))).expect("owed");
            }
            // The second look gives the same: nothing is lost or doubled.
            for _ in 0..2 {
                let lines = told(&host);
                let reds: Vec<_> = lines
                    .iter()
                    .filter(|line| line.starts_with("due red"))
                    .collect();
                assert_eq!(reds, [&format!("due red at {} the job", "b".repeat(40))]);
            }
            // Its next request is for what came later alone.
            answer(&host, "wakes", "implement the rest");
            assert_eq!(host.next(), "wake a.2");
            let last = requests_of(&dir).expect("requests").remove(1);
            let causes: Vec<_> = last.due.iter().map(|due| due.cause).collect();
            assert_eq!(causes, [Cause::More]);
        }
    }

    /// Acceptance 4 and 6: a conversation that can't go on gets one successor,
    /// which has what was due, why, and the account.
    #[test]
    fn a_lost_owner_gets_one_successor_with_its_account() {
        for kind in KINDS {
            let host = begun(kind, "wakes");
            findings(&host, 1, "## 1. blocking: wrong\n");
            answer(&host, "wakes", "round 1 triage");
            assert_eq!(host.next(), "wake a.2");
            let why = ["--failed", "a.2", "--why", "no such agent"];
            assert_eq!(host.after(&why), "confirm host");
            assert_eq!(host.after(&["--host", "waits"]), "start a.3");
            assert_eq!(host.how("a"), [Some(How::Result), Some(How::Failed), None]);
            assert_eq!(host.started("a.3", "id-a2", "a own 2"), "wait -");
            let lines = told(&host);
            for start in [
                "due stale the host could not wake it",
                "due position ",
                "before a.2 no such agent",
                "account ",
            ] {
                assert!(has(&lines, start), "{start}: {lines:?}");
            }
            assert!(!host.step_dir("a").join("brief-own-3.md").exists());
        }
    }

    /// Acceptance 4: an owner that is only slow keeps the step, also when the
    /// host's word is that it could not be woken.
    #[test]
    fn a_slow_owner_is_not_replaced() {
        let host = begun(ForgeKind::GitHub, "wakes");
        answer(&host, "wakes", "round 1 triage");
        assert_eq!(host.next(), "wake a.2");
        // The end on record is that of the turn before: nobody knows yet.
        assert_eq!(host.next(), "confirm a.2");
        host.agent("id-a", "a own", Says::Working);
        let why = host.refused(&["--failed", "a.2", "--why", "no answer"]);
        assert!(why.contains("did start agent id-a"), "{why}");
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.how("a"), [Some(How::Result), None]);
    }

    /// Acceptance 5: a stop before the wake, after the answer, and while nobody
    /// knows whether the wake was sent.
    #[test]
    fn a_new_session_goes_on_with_the_same_owner() {
        for kind in KINDS {
            let mut host = begun(kind, "wakes");
            findings(&host, 1, "## 1. blocking: wrong\n");
            answer(&host, "wakes", "round 1 triage");
            // No checkpoint kept the record, which is only made again.
            host.broken_off_quietly(2);
            host.read_on();
            assert_eq!(host.next(), "record a");
            host.record("a");
            assert_eq!(host.next(), "wake a.2");
            // The wake was given, and its session broke off unanswered.
            host.broken_off_quietly(3);
            host.read_on();
            assert_eq!(host.next(), "record a");
            host.record("a");
            assert_eq!(host.next(), "wake a.3");
            let requests = requests_of(&host.step_dir("a")).expect("requests");
            // The same is due, from the files that this session has.
            assert_eq!(requests[2].due.len(), 1);
            assert_eq!(requests[2].due[0].cause, Cause::Position);
            assert!(requests[2].due[0].evidence[0].starts_with(&host.dir()));
            assert_eq!(requests[2].agent_id(), Some("id-a"));
            // A step that this session went on with is held by it alone.
            assert_eq!(host.started("a.3", "id-a", "a own"), "wait -");
            assert!(!has(&host.call(&[]), "recovering "));
        }
    }

    /// Acceptance 5: one that waited in its turn can't go on in a new session.
    #[test]
    fn an_owner_that_waited_ends_with_its_session() {
        let mut host = begun(ForgeKind::GitHub, "waits");
        answer(&host, "waits", "round 1 triage");
        let old = host.run.dir.clone();
        host.broken_off_quietly(2);
        host.run.write("owner-mode", "waits\t-\n").expect("mode");
        host.read_on();
        // It has not ended, so nothing else may start.
        assert_eq!([host.next(), host.next()], ["judge recovering", "wait -"]);
        let args = OwnerTurnArgs {
            run: old,
            step: "a".to_owned(),
            account: None,
        };
        let lines = owner_turn_at(&args, &Pace::fake(Host::now()), &host.settings);
        let lines = lines.expect("owner-turn").lines;
        assert!(
            has(&lines, "end: another session has the step"),
            "{lines:?}"
        );
        host.agent("id-a", "a own", Says::Ended);
        assert_eq!(host.next(), "record a");
        host.record("a");
        assert_eq!(host.next(), "start a.2");
    }

    #[test]
    fn an_owner_without_an_account_is_asked_again() {
        let host = begun(ForgeKind::GitHub, "wakes");
        host.hand_back("a", "more", "round 1 triage", None);
        fs::remove_file(host.step_dir("a").join("account.md")).expect("gone");
        let why = verb(&["record", "--run", &host.dir(), "--step", "a"]).expect_err("refused");
        assert!(why.contains("no account of this turn"), "{why}");
        let bad = host.run.dir.join("bad.md");
        fs::write(&bad, "no headings\n").expect("bad");
        turn(&host, Some(bad)).expect_err("out of form");
        host.agent("id-a", "a own", Says::Ended);
        assert_eq!(host.next(), "wake a.2");
    }

    #[test]
    fn a_run_asks_once_how_its_host_reaches_an_owner() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]);
        fs::remove_file(host.run.dir.join("owner-mode")).expect("mode");
        let host = host.begun();
        assert_eq!([host.next(), host.next()], ["confirm host"; 2]);
        assert_eq!(host.after(&["--host", "wakes"]), "start a.1");
    }

    #[test]
    fn protocol_two_keeps_its_fixer_and_has_no_owner_turn() {
        let host = begun(ForgeKind::GitHub, "wakes");
        let brief = [
            "brief",
            "--run",
            &host.dir(),
            "--step",
            "a",
            "--role",
            "fixer",
            "--template",
            "x",
        ];
        let why = verb(&brief).expect_err("no fixer");
        assert!(why.contains("no fixer"), "{why}");
        let (looped, run) = first(ForgeKind::GitHub);
        set_test_var("CLAUDE_PLUGIN_ROOT", &looped.root().display().to_string());
        let run = run.dir.display().to_string();
        let why = verb(&["owner-turn", "--run", &run, "--step", "s1"]).expect_err("refused");
        assert!(why.contains("protocol 2 has no `owner-turn`"), "{why}");
    }
}
