//! One owner of a step from start to merge (#9829), on both fake forges: the
//! scripted host of the session command wakes it, or can't.
#[cfg(test)]
mod one_owner_tests {
    use super::super::{
        block_on,
        deciding_alone::deciding_alone_tests::an_hour_later,
        left_clone,
        left_jobs::left_jobs_tests::leave,
        names,
        recovering::recovering_tests::{Says, first},
        review_of,
        session_command::session_command_tests::{Host, verb},
    };
    use crate::implement_epic_commands::{
        OwnerTurnArgs, Verb,
        binding::Pace,
        bindings::set_test_var,
        landing::record_landing,
        one_owner::{current, owe, owner_turn_at, standing},
        session_requests::{requests_of, save},
    };
    use larch_adapters::GixRepository;
    use larch_core::implement_epic::{
        advance::{HEADINGS, TRANSFER_FILE, Transfer},
        forge::ForgeKind,
        requests::{Cause, Channel, Due, How},
        table::{Step, StepKind, StepState},
    };
    use larch_core::{Head, RepositoryRead as _};
    use larch_test_support::{GitRepository, StoredGit};
    use serde_json::json;
    use std::{
        fs,
        path::{Path, PathBuf},
        time::{Duration, SystemTime},
    };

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
        let lines = turn(host, Some(account.clone())).expect("owner-turn").lines;
        if mode == "waits" {
            assert!(has(&lines, "wait: "), "{lines:?}");
        } else {
            assert!(has(&lines, "end: "), "{lines:?}");
            host.agent("id-a", "a own", Says::Ended);
        }
        host.after_given("a", &account);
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
            // Whoever finds one owes it.
            let found = [Cause::Red, Cause::Conflict];
            if let Some(found) = found.into_iter().find(|found| found.as_str() == cause) {
                let due = Due::new(found, vec![evidence.clone()]);
                owe(&host.step_dir("a"), &due).expect("owed");
            }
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

    /// #9738: the review goes on while its owner answers. A hand-back ends the
    /// owner's other jobs.
    #[test]
    fn a_hand_back_leaves_the_review_at_work() {
        let host = begun(ForgeKind::GitHub, "wakes");
        let dir = host.step_dir("a");
        let registry = dir.join("registry");
        set_test_var("LARCH_BGJOB_REGISTRY_ROOT", &registry.display().to_string());
        set_test_var("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "0.05");
        let _left = ["first-1-2", "ci-1"].map(|job| leave(&dir, &registry, job));
        answer(&host, "wakes", "round 1 check");
        host.next();
        let log = fs::read_to_string(dir.join("log.md")).expect("log");
        assert!(log.contains("stopped ci-1: "), "{log}");
        assert!(!log.contains("stopped first-1-2"), "{log}");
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
                row.state = StepState::Doing;
            });
            let pr = format!("{}{}7", n.app, n.change);
            let forge = &host.looped.world.forge;
            forge.add_change(&pr, "leaf", &"b".repeat(40));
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
            // It pushed: its next request is for what came later alone.
            let pushed = "d".repeat(40);
            forge
                .state()
                .changes
                .get_mut(&pr)
                .expect("pr")
                .head
                .clone_from(&pushed);
            answer(&host, "wakes", "implement the rest");
            assert_eq!(host.next(), "wake a.2");
            let last = requests_of(&dir).expect("requests").remove(1);
            let causes: Vec<_> = last.due.iter().map(|due| due.cause).collect();
            assert_eq!(causes, [Cause::More]);
        }
    }

    /// a's PR at `head` in the state, and at `pushed` on the forge.
    fn pushed(host: &Host, kind: ForgeKind, head: &str, pushed: &str) -> String {
        let n = names(kind);
        let pr = format!("{}{}7", n.app, n.change);
        host.looped.world.forge.add_change(&pr, "leaf", pushed);
        host.row("a", |row| {
            row.mr = vec![pr.clone()];
            row.head = vec![head.to_owned()];
            row.state = StepState::Doing;
        });
        pr
    }

    /// Acceptance 3 and 5: the owner pushed, took a red of the new head, and its
    /// session broke off before it answered.
    #[test]
    fn what_a_broken_turn_took_is_due_again_at_the_pushed_head() {
        for kind in KINDS {
            let (old, new) = ("b".repeat(40), "c".repeat(40));
            let mut host = begun(kind, "wakes");
            let pr = pushed(&host, kind, &old, &new);
            for head in [&old, &new] {
                owe(&host.step_dir("a"), &red_at(head)).expect("owed");
            }
            let reds = |lines: &[String]| -> Vec<String> {
                let reds = lines.iter().filter(|line| line.starts_with("due red"));
                reds.cloned().collect()
            };
            let red = [format!("due red at {new} the job")];
            let lines = told(&host);
            assert_eq!(reds(&lines), red);
            let at = format!("pr {pr} {new}, pushed since {old}");
            assert!(lines.contains(&at), "{lines:?}");

            host.agent("id-a", "a own", Says::Ended);
            host.broken_off_quietly(2);
            host.read_on();
            assert_eq!(host.next(), "wake a.2");
            assert_eq!(host.started("a.2", "id-a", "a own"), "wait -");
            let lines = told(&host);
            assert_eq!(reds(&lines), red);
            assert!(lines.contains(&at), "{lines:?}");

            // It hands back with no push: the red stands. An unread forge says
            // of none that it is history.
            answer(&host, "wakes", "implement the rest");
            host.looped.world.forge.state().changes.remove(&pr);
            assert_eq!(host.next(), "wake a.3");
            assert_eq!(host.started("a.3", "id-a", "a own"), "wait -");
            let lines = told(&host);
            assert_eq!(reds(&lines), red);
            assert!(
                has(&lines, "note the heads are the recorded ones"),
                "{lines:?}"
            );
        }
    }

    /// #10625: an owner that left something of the issue ends the step only when they say
    /// that it is done too.
    #[test]
    fn a_rest_that_stands_is_not_done_already() {
        for kind in KINDS {
            let host = begun(kind, "wakes");
            let says = |verdict: &str, next: &str, left: &str| {
                host.hand_back("a", verdict, next, None);
                let file = host.step_dir("a").join("handback.md");
                let text = fs::read_to_string(&file).expect("hand-back");
                let text = text.replace("end: handback", &format!("{left}end: handback"));
                fs::write(&file, text).expect("hand-back");
                host.after_given("a", &file);
                host.agent("id-a", "a own", Says::Ended);
                verb(&["record", "--run", &host.dir(), "--step", "a"])
            };
            says("more", "round 1 triage", "left: the docs\n").expect("more");
            assert_eq!(host.next(), "wake a.2");
            host.started("a.2", "id-a", "a own");
            // To raise something takes nothing back.
            let raised = "escalate: question which one\n";
            let why = says("escalate", "-", &format!("{raised}left: the docs\n"));
            let why = why.expect_err("no field of it");
            assert!(
                why.contains("leaves it out, and what was left still stands"),
                "{why}"
            );
            let why = says("already-done", "-", "").expect_err("it stands");
            assert!(
                why.contains("still stands: the docs: give `left: none`"),
                "{why}"
            );
            says("already-done", "-", "left: none\n").expect("done");
        }
    }

    /// What an owner left of the issue, and that nothing is left, is known to a new loop
    /// whose machine lost the folder of the one before.
    #[test]
    fn a_rest_outlasts_the_folder_of_its_loop() {
        for (kind, lefts) in KINDS
            .into_iter()
            .flat_map(|it| [(it, &["the docs"][..]), (it, &["the docs", "none"])])
        {
            let mut host = begun(kind, "wakes");
            for (number, left) in (1..).zip(lefts) {
                if number > 1 {
                    assert_eq!(host.next(), format!("wake a.{number}"));
                    host.started(&format!("a.{number}"), "id-a", "a own");
                }
                host.hand_back("a", "more", "first review", None);
                let file = host.step_dir("a").join("handback.md");
                let text = fs::read_to_string(&file).expect("hand-back");
                let text = text.replace("end: handback", &format!("left: {left}\nend: handback"));
                fs::write(&file, text).expect("hand-back");
                host.after_given("a", &file);
                host.agent("id-a", "a own", Says::Ended);
                host.record("a");
            }
            host.looped.end();
            fs::remove_dir_all(host.looped.scratch()).expect("the loop's folder");
            host.looped.folder.set("second");
            host.run = Host::handed(&host.looped, 2, None).0;
            assert!(!host.step_dir("a").join("rest.md").exists());
            let stands = standing(&host.run, "a").expect("read");
            let known = lefts.last().filter(|it| **it != "none");
            assert_eq!(stands.as_deref(), known.copied());
        }
    }

    /// Acceptance 4: an owner that waits in its turn, lost by two refused
    /// hand-backs, gets no request of a successor, which starts after its end.
    #[test]
    fn a_waiting_owner_ends_before_its_successor_starts() {
        let host = begun(ForgeKind::GitHub, "waits");
        let dir = host.step_dir("a");
        for _ in 0..2 {
            fs::write(dir.join("handback.md"), "step: a\n").expect("hand-back");
            host.after_given("a", &dir.join("handback.md"));
            assert!(has(&told(&host), "wait: "));
            let refused = host.next();
            let refused = refused.strip_prefix("judge ").expect("refused").to_owned();
            assert!(refused.ends_with(":refused"), "{refused}");
            assert_eq!(host.after(&["--done", &refused]), "wait -");
        }
        assert_eq!(host.how("a"), [Some(How::NoResult); 2]);
        let noted = host.run.read_kept("anomalies.md").expect("anomalies");
        let said = "owner a own returned, and its hand-back was refused";
        assert!(noted.contains(said), "{noted}");
        assert!(!noted.contains("with no hand-back"), "{noted}");
        let lines = told(&host);
        assert!(has(&lines, "end: the step has another owner"), "{lines:?}");
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.how("a").len(), 2);
        host.agent("id-a", "a own", Says::Ended);
        assert_eq!(host.next(), "start a.3");
    }

    /// A look between the hand-back and the account records neither.
    #[test]
    fn a_hand_back_is_recorded_once_its_turn_is_over() {
        for mode in ["wakes", "waits"] {
            let host = begun(ForgeKind::GitHub, mode);
            host.hand_back("a", "more", "round 1 triage", None);
            let account = host.step_dir("a").join("account.md");
            let text = fs::read_to_string(&account).expect("account");
            fs::remove_file(&account).expect("gone");
            fs::remove_file(host.step_dir("a").join("turn-over")).expect("gone");
            assert_eq!(host.next(), "wait -");
            assert!(!host.step_dir("a").join("refused").exists());
            let mine = host.run.dir.join("mine.md");
            fs::write(&mine, text).expect("account");
            turn(&host, Some(mine)).expect("owner-turn");
            host.after_given("a", &account);
            host.record("a");
        }
        // One that forgets the account is told so in the end.
        let host = begun(ForgeKind::GitHub, "wakes");
        host.hand_back("a", "more", "round 1 triage", None);
        fs::remove_file(host.step_dir("a").join("turn-over")).expect("gone");
        let late = Pace::fake(Host::now() + 700);
        let lines = host.call_at(&late, &[]).expect("session").lines;
        // It is recorded, and its owner should have ended by now.
        assert_eq!(lines[0], "action stop a.1");
        assert!(host.step_dir("a").join("recorded.tsv").exists());
    }

    /// #10640: a call that fails shows nothing, and one that stops before the account
    /// is there has what was shown on record already.
    #[test]
    fn what_a_call_that_stops_leaves_of_the_note() {
        let host = begun(ForgeKind::GitHub, "wakes");
        let dir = host.step_dir("a");
        let known = |host: &Host| {
            let text =
                fs::read_to_string(host.step_dir("a").join("note-known.json")).expect("the record");
            let read: serde_json::Value = serde_json::from_str(&text).expect("JSON");
            ["known", "shown"].map(|key| read[key].as_str().expect("words").to_owned())
        };
        told(&host);
        host.row("a", |row| row.note = "a new rule".to_owned());
        let in_the_way = dir.join("rest.md");
        fs::create_dir(&in_the_way).expect("directory");
        turn(&host, None).expect_err("no request");
        assert_eq!(known(&host), ["", ""]);
        fs::remove_dir(&in_the_way).expect("gone");
        assert!(has(&told(&host), "step-note changed: new: a new rule"));
        assert_eq!(known(&host), ["", "a new rule"]);

        host.hand_back("a", "more", "round 1 triage", None);
        let account = dir.join("account.md");
        let mine = host.run.dir.join("mine.md");
        fs::rename(&account, &mine).expect("moved");
        fs::create_dir(&account).expect("directory");
        turn(&host, Some(mine)).expect_err("no account");
        assert_eq!(known(&host), ["a new rule"; 2]);

        // An owner that wrote its account itself and stopped before its call.
        let host = begun(ForgeKind::GitHub, "wakes");
        host.row("a", |row| row.note = "a new rule".to_owned());
        told(&host);
        host.hand_back("a", "more", "round 1 triage", None);
        host.record("a");
        assert_eq!(known(&host), ["a new rule"; 2]);
    }

    /// A long check waits for its turn on the machine, so it goes on when the
    /// owner's turn ends, until its commit is left or the step ends (#9558).
    #[test]
    fn a_long_check_goes_on_over_the_end_of_the_turn() {
        let checkout = GitRepository::stored(StoredGit::Refs).expect("repository");
        let head_file = checkout.root().join(".git/HEAD");
        let at = GixRepository::open(checkout.root()).expect("repository");
        let head = match at.head().expect("head") {
            Head::Symbolic { target, .. } | Head::Detached { target } => target.to_hex(),
            Head::Unborn { .. } => panic!("no commit"),
        };
        for ends in ["the check", "another commit", "the step"] {
            let host = begun(ForgeKind::GitHub, "wakes");
            let dir = host.step_dir("a");
            let registry = host.looped.scratch().join("registry");
            let waiting = leave(&dir, &registry, "check-1");
            let _other = leave(&dir, &registry, "build-1");
            let note = json!({"repo_root": checkout.root(), "head": head});
            fs::write(dir.join("long-check-check-1.json"), note.to_string()).expect("note");
            answer(&host, "wakes", "round 1 triage");
            assert_eq!(host.next(), "wait -", "{ends}");
            let log = fs::read_to_string(dir.join("log.md")).expect("log");
            assert!(log.contains("stopped build-1"), "{log}");
            assert!(!log.contains("stopped check-1"), "{log}");
            let lines = host.call(&[]);
            assert!(has(&lines, "outstanding a long check check-1"), "{lines:?}");
            match ends {
                "the check" => {
                    drop(waiting);
                    fs::remove_file(dir.join("long-check-check-1.json")).expect("gone");
                    assert_eq!(host.next(), "wake a.2");
                }
                "another commit" => {
                    let old = fs::read_to_string(&head_file).expect("HEAD");
                    fs::write(&head_file, "a".repeat(40) + "\n").expect("HEAD");
                    assert_eq!(host.next(), "wake a.2");
                    host.started("a.2", "id-a", "a own");
                    answer(&host, "wakes", "round 1 triage");
                    host.next();
                    fs::write(&head_file, old).expect("HEAD");
                    let log = fs::read_to_string(dir.join("log.md")).expect("log");
                    assert!(log.contains("stopped check-1"), "{log}");
                }
                _ => {
                    // What comes meanwhile wakes the owner beside its check.
                    let red = findings(&host, 3, "## 1. blocking: the job ci/test failed\n");
                    owe(&dir, &Due::new(Cause::Red, vec![red])).expect("owed");
                    assert_eq!(host.next(), "wake a.2");
                    host.started("a.2", "id-a", "a own");
                    host.hand_back("a", "already-done", "-", None);
                    host.agent("id-a", "a own", Says::Ended);
                    host.next();
                    let log = fs::read_to_string(dir.join("log.md")).expect("log");
                    assert!(log.contains("stopped check-1"), "{log}");
                }
            }
        }
    }

    /// A woken owner whose reply is its hand-back: the one before is no answer.
    #[test]
    fn a_reply_answers_the_request_that_is_open() {
        let host = begun(ForgeKind::GitHub, "wakes");
        findings(&host, 1, "## 1. blocking: wrong\n");
        answer(&host, "wakes", "round 1 triage");
        assert_eq!(host.next(), "wake a.2");
        assert_eq!(host.started("a.2", "id-a", "a own"), "wait -");
        let dir = host.step_dir("a");
        let before = fs::read_to_string(dir.join("handback.md")).expect("before");
        host.agent("id-a", "a own", Says::Ended);
        assert_eq!(host.next(), "record a.2");
        // The reply is written now, and the request may be dated a second on.
        let given = requests_of(&dir).expect("requests")[1].given;
        while Host::now() < given.expect("given") {
            std::thread::sleep(Duration::from_millis(50));
        }
        let reply = host.run.dir.join("reply-a.md");
        let answer_of = before
            .replace("round 1 triage", "round 1 fix")
            .replace("request: a.1", "request: a.2");
        fs::write(&reply, answer_of).expect("reply");
        // Its account is of this turn.
        let account = dir.join("account.md");
        host.after_given("a", &account);
        let reply = reply.display().to_string();
        let words = [
            "record",
            "--run",
            &host.dir(),
            "--step",
            "a",
            "--reply",
            &reply,
        ];
        verb(&words).expect("record");
        let read = fs::read_to_string(dir.join("handback.md")).expect("hand-back");
        assert!(read.contains("round 1 fix"), "{read}");
        assert_eq!(host.next(), "wake a.3");
        assert_eq!(host.how("a"), [Some(How::Result), Some(How::Result), None]);
        // Made again, the command answers no later request.
        let later = requests_of(&dir).expect("requests").remove(2);
        assert!(later.given.is_some());
        let past = SystemTime::now() - Duration::from_secs(60);
        let file = fs::File::options().write(true).open(&reply).expect("reply");
        file.set_modified(past).expect("time");
        let why = verb(&words).expect_err("an older reply");
        assert!(why.contains("is no answer to it"), "{why}");
        assert_eq!(requests_of(&dir).expect("requests").remove(2), later);
        let same = fs::read_to_string(dir.join("handback.md")).expect("same");
        assert_eq!(same, read);
        // Nor with that one's hand-back there, and its account to come.
        host.hand_back("a", "more", "implement the rest", None);
        let account = dir.join("account.md");
        fs::remove_file(&account).expect("gone");
        let why = verb(&words).expect_err("an older reply");
        assert!(why.contains("is no answer to it"), "{why}");
        assert!(!dir.join("refused").exists());
        assert_eq!(requests_of(&dir).expect("requests").remove(2), later);
    }

    /// I-Leaf-1: what is wrong with one step stops that step alone.
    #[test]
    fn a_bad_record_of_one_step_stops_no_other() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
        for (step, id) in [("a", "id-a"), ("b", "id-b")] {
            host.hand_back(step, "more", "implement the rest", None);
            host.agent(id, &format!("{step} own"), Says::Ended);
            if step == "a" {
                fs::write(host.step_dir("a").join("owed-1.json"), "{").expect("bad");
            }
            host.record(step);
        }
        assert_eq!(host.next(), "wake b.2");
        assert_eq!(host.started("b.2", "id-b", "b own"), "judge a");
        assert_eq!(host.next(), "wait -");
        let red = serde_json::to_string(&red_at("b")).expect("red");
        fs::write(host.step_dir("a").join("owed-1.json"), red).expect("repaired");
        assert_eq!(host.next(), "wake a.2");
        let last = requests_of(&host.step_dir("a"))
            .expect("requests")
            .remove(1);
        assert_eq!(last.due[0].cause, Cause::Red);
    }

    /// The same with one slot: the step that can't go on doesn't keep it.
    #[test]
    fn a_step_that_cannot_go_on_leaves_its_slot() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        set_test_var("LARCH_IMPLEMENT_EPIC_AGENTS", "1");
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        host.hand_back("a", "more", "implement the rest", None);
        host.agent("id-a", "a own", Says::Ended);
        fs::write(host.step_dir("a").join("owed-1.json"), "{").expect("bad");
        host.record("a");
        assert_eq!(host.next(), "start b.1");
        assert!(!host.run.dir.join("unprepared").exists());

        // What a pass that was cut off left keeps no step back.
        let host = begun(ForgeKind::GitHub, "wakes");
        answer(&host, "wakes", "implement the rest");
        host.run.write("unprepared", "a\n").expect("left");
        assert_eq!(host.next(), "wake a.2");
    }

    /// The same where the request was made, and can't be given.
    #[test]
    fn a_request_that_cannot_be_given_leaves_its_slot() {
        let host = Host::new(ForgeKind::GitHub, &[("a.x", ""), ("b", "")]).begun();
        set_test_var("LARCH_IMPLEMENT_EPIC_AGENTS", "1");
        assert_eq!(host.next(), "start a.x.1");
        assert_eq!(host.started("a.x.1", "id-a", "a.x own"), "wait -");
        host.hand_back("a.x", "more", "implement the rest", None);
        host.agent("id-a", "a.x own", Says::Ended);
        host.record("a.x");
        let path = host.step_dir("a.x").join("deadline");
        fs::remove_file(&path).ok();
        fs::create_dir_all(path.join("x")).expect("bad");
        assert_eq!(host.next(), "start b.1");
        assert_eq!(host.how("a.x"), [Some(How::Result), Some(How::Withdrawn)]);
        assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
        // Repaired, it goes on once a slot is free.
        fs::remove_dir_all(&path).expect("repaired");
        assert_eq!(host.next(), "wait -");
        host.hand_back("b", "more", "implement the rest", None);
        host.agent("id-b", "b own", Says::Ended);
        host.record("b");
        assert_eq!(host.next(), "wake a.x.3");
    }

    /// The findings of a review stay due, though the owner pushed past the
    /// heads that they name.
    #[test]
    fn a_review_stays_due_after_a_push() {
        let kind = ForgeKind::GitHub;
        let (old, new) = ("b".repeat(40), "c".repeat(40));
        let host = begun(kind, "wakes");
        pushed(&host, kind, &old, &new);
        let text = format!("heads: {old}\n## 1. blocking: wrong\n");
        let path = findings(&host, 1, &text);
        answer(&host, "wakes", "round 1 fix");
        assert_eq!(host.next(), "wake a.2");
        let last = requests_of(&host.step_dir("a"))
            .expect("requests")
            .remove(1);
        assert_eq!(last.due, [Due::new(Cause::Repair, vec![path])]);
    }

    /// Acceptance 5: what was owed and not yet taken when its session broke off
    /// is due once, from the files of the new one.
    #[test]
    fn a_carried_repair_is_due_once() {
        let kind = ForgeKind::GitHub;
        let mut host = begun(kind, "wakes");
        let head = "c".repeat(40);
        pushed(&host, kind, &head, &head);
        let path = findings(&host, 1, "## 1. blocking: the job ci/test failed\n");
        answer(&host, "wakes", "implement the rest");
        let red = Due {
            evidence: vec![path],
            ..red_at(&head)
        };
        owe(&host.step_dir("a"), &red).expect("owed");
        host.broken_off_quietly(2);
        host.read_on();
        assert_eq!(host.next(), "wake a.2");
        assert_eq!(host.started("a.2", "id-a", "a own"), "wait -");
        let lines = told(&host);
        let reds = lines.iter().filter(|line| line.starts_with("due red"));
        let here = host.step_dir("a").join("findings-1.md");
        let here = format!("due red at {head} {}", here.display());
        assert_eq!(reds.collect::<Vec<_>>(), [&here]);
    }

    /// The same where a request can't be given, and where what holds a step
    /// can't be kept.
    #[test]
    fn a_file_of_one_step_that_cannot_be_written_stops_no_other() {
        for what in ["deadline", "held.md"] {
            let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
            assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
            for (step, id) in [("a", "id-a"), ("b", "id-b")] {
                host.hand_back(step, "more", "implement the rest", None);
                host.agent(id, &format!("{step} own"), Says::Ended);
                host.record(step);
                if step == "a" {
                    // A directory is read, replaced and removed as no file.
                    let path = host.step_dir("a").join(what);
                    fs::remove_file(&path).ok();
                    fs::create_dir_all(path.join("x")).expect("bad");
                    if what == "held.md" {
                        host.ask("a");
                    }
                }
            }
            assert_eq!(host.next(), "wake b.2", "{what}");
            let then = host.started("b.2", "id-b", "b own");
            assert_eq!(then, "judge a", "{what}");
        }
    }

    /// Acceptance 3: a PR that only a round's record names proves no head of the
    /// step, and a transfer's PR does. What a forge that is back shows as left
    /// is not asked for, whenever it was taken.
    #[test]
    fn only_a_pr_of_the_step_makes_a_red_history() {
        let kind = ForgeKind::GitHub;
        let (old, new) = ("b".repeat(40), "c".repeat(40));
        let host = begun(kind, "wakes");
        let pr = pushed(&host, kind, &old, &new);
        let dir = host.step_dir("a");
        host.row("a", |row| {
            row.mr = Vec::new();
            row.head = Vec::new();
        });
        let table = host.run.table().expect("table");
        let row = table.get("a").expect("a");
        let app = names(kind).app;
        let other = format!("{app}{}8", names(kind).change);
        let forge = &host.looped.world.forge;
        forge.add_change(&other, "more", &"d".repeat(40));
        let round = format!(
            "step: a\nround: 1\nrole: review\nsource: -\npanel: codex,opus\nplan: -\npaths: -\nbefore: -\nseverity: held\npr: {pr}\topen\t{old}\t{old}\t{app}\t2-a\tmain\t{old}\t-\npr: {other}\topen\t{old}\t{old}\t{app}\t2-b\tmain\t{old}\t-\n"
        );
        fs::write(dir.join("inputs-1.md"), round).expect("record");
        fs::create_dir_all(dir.join("round-1")).expect("round");
        let (now, heads) = current(&host.run, row, &dir).expect("current");
        let both = (vec![pr.clone(), other], vec![new.clone(), "d".repeat(40)]);
        assert_eq!((now.mr, now.head), both);
        assert_eq!(heads, Vec::<String>::new());

        let headings = HEADINGS.map(|heading| format!("## {heading}\nnone\n"));
        let transferred = |step: &str| {
            let made = Transfer::new(
                ("run", step, "a own"),
                vec![(pr.clone(), old.clone(), "main".to_owned())],
                Vec::new(),
                "",
                &headings.concat(),
            );
            let text = serde_json::to_string(&made.expect("transfer")).expect("text");
            fs::write(dir.join(TRANSFER_FILE), text).expect("transfer");
        };
        transferred("b");
        let why = current(&host.run, row, &dir).expect_err("another step's");
        assert!(why.contains("it is of the step b"), "{why}");
        transferred("a");
        let (now, heads) = current(&host.run, row, &dir).expect("current");
        assert_eq!((now.mr, now.head, heads), (both.0, both.1, vec![new]));
        // The state may have the PR, and no head of it.
        let mut bare = row.clone();
        bare.mr = vec![pr.clone()];
        let (now, _) = current(&host.run, &bare, &dir).expect("current");
        assert_eq!(now.head, ["c".repeat(40)]);

        // Taken while the forge was away, and history once it is back.
        let mut request = requests_of(&dir).expect("requests").remove(0);
        request.due.push(red_at(&old));
        request.due.push(Due {
            cause: Cause::Conflict,
            ..red_at(&old)
        });
        save(&dir, &request).expect("request");
        let lines = told(&host);
        assert!(!has(&lines, "due red") && !has(&lines, "due conflict"));
    }

    /// B247, B280: an owner opened its PR and was lost before a hand-back named it. Its
    /// successor is shown the PR that the review was given and the clone, and is told to
    /// look for the PR where no review was asked for yet.
    #[test]
    fn a_successor_is_shown_the_pr_and_the_clone_of_the_last_owner() {
        for (kind, is_reviewed) in KINDS.into_iter().flat_map(|it| [(it, true), (it, false)]) {
            let (n, head) = (names(kind), "b".repeat(40));
            let host = begun(kind, "wakes");
            let pr = format!("{}{}7", n.app, n.change);
            host.looped.world.forge.add_change(&pr, "2-b", &head);
            let dir = host.step_dir("a");
            let clone = left_clone(&dir, "a-1", "2-b");
            left_clone(&dir, "review-astra-1", "2-b");
            if is_reviewed {
                review_of(&host.run, "a", &[&pr]);
            }
            assert!(!has(&told(&host), "clone "), "it has its own");
            answer(&host, "wakes", "implement the rest");
            assert_eq!(host.next(), "wake a.2");
            let why = ["--failed", "a.2", "--why", "no such agent"];
            assert_eq!(host.after(&why), "confirm host");
            assert_eq!(host.after(&["--host", "waits"]), "start a.3");
            assert_eq!(host.started("a.3", "id-a2", "a own 2"), "wait -");
            let lines = told(&host);
            let shown = lines.contains(&format!("pr {pr} {head}"));
            assert_eq!(shown, is_reviewed, "{lines:?}");
            let looks = has(&lines, "note no PR recorded: look for an open PR");
            assert_eq!(looks, !is_reviewed, "{lines:?}");
            let clones: Vec<&String> = lines.iter().filter(|it| it.starts_with("clone ")).collect();
            assert_eq!(clones, [&format!("clone {} on 2-b", clone.display())]);
        }
    }

    /// B247: a PR that only the review was given is shown beside those of the state, unless
    /// it is another step's.
    #[test]
    fn an_owner_is_shown_each_pr_that_the_review_was_given() {
        for (kind, has_head) in KINDS.into_iter().flat_map(|it| [(it, true), (it, false)]) {
            let (n, head) = (names(kind), "b".repeat(40));
            let host = begun(kind, "wakes");
            let [listed, read, others] = [7, 8, 9].map(|it| format!("{}{}{it}", n.app, n.change));
            for pr in [&listed, &read, &others] {
                host.looped.world.forge.add_change(pr, "2-b", &head);
            }
            host.row("a", |row| {
                row.mr = vec![listed.clone()];
                row.head = Vec::from_iter(has_head.then(|| head.clone()));
            });
            let mut table = host.run.table().expect("table");
            let mut b = Step::new("b", StepKind::Issue, Some(&format!("{}#3", n.app)));
            b.mr = vec![others.clone()];
            table.steps.push(b);
            host.run.save_table(&table).expect("table");
            review_of(&host.run, "a", &[&listed, &read, &others]);
            let lines = told(&host);
            let shown = [&listed, &read, &others].map(|pr| {
                lines
                    .iter()
                    .filter(|it| it.starts_with(&format!("pr {pr} ")))
                    .count()
            });
            assert_eq!(shown, [1, 1, 0], "{lines:?}");
        }
    }

    /// B247: the same in a new session. The clone is put aside there, since its silent agent
    /// may still write in it.
    #[test]
    fn a_successor_in_a_new_session_is_shown_the_clone_that_was_put_aside() {
        for kind in KINDS {
            let mut host = begun(kind, "wakes");
            left_clone(&host.step_dir("a"), "a-1", "2-b");
            host.broken_off_quietly(2);
            host.read_on();
            host.agent("id-a", "a own", Says::Quiet);
            host.next();
            an_hour_later(&host);
            assert_eq!(host.next(), "start a.2");
            assert_eq!(host.started("a.2", "id-a2", "a own 2"), "wait -");
            let lines = told(&host);
            let clones: Vec<_> = lines.iter().filter(|it| it.starts_with("clone ")).collect();
            assert_eq!(clones.len(), 1, "{lines:?}");
            assert!(
                clones[0].contains(" on 2-b: its agent fell silent"),
                "{clones:?}"
            );
            let path = clones[0].split(' ').nth(1).expect("a path");
            assert!(Path::new(path).join("git-left").is_dir(), "{clones:?}");
        }
    }

    /// B143: CI that never started goes to the owner with what it can do, once.
    #[test]
    fn an_owner_is_told_that_ci_never_started() {
        for kind in KINDS {
            let host = begun(kind, "wakes");
            let head = "b".repeat(40);
            let pr = pushed(&host, kind, &head, &head);
            answer(&host, "wakes", "first review");
            host.record("a");
            host.row("a", |row| row.state = StepState::Agreed);
            let output = format!(
                "head {pr} {head} -\nunstarted {pr} {head} main x\nblocked CI never started {pr}"
            );
            let forge = host.looped.world.dyn_forge();
            let record = || block_on(record_landing(forge, &host.run, "a", &output));
            record().expect("recorded");
            assert_eq!(host.next(), "wake a.2");
            assert_eq!(host.woken("a.2", "id-a", "a own"), "wait -");
            let lines = told(&host);
            let due = lines
                .iter()
                .find_map(|it| it.strip_prefix(&format!("due repair at {head} ")));
            let text = fs::read_to_string(due.unwrap_or_else(|| panic!("{lines:?}")));
            let text = text.expect("the evidence");
            assert!(
                text.contains(&format!("blocked CI never started {pr}")),
                "{text}"
            );
            assert!(text.contains("escalate: stuck CI never started"), "{text}");
        }
    }

    /// Acceptance 1: what held the step is the evidence that it can go on.
    #[test]
    fn a_step_that_was_held_goes_on_as_unblocked() {
        let host = begun(ForgeKind::GitHub, "wakes");
        let path = findings(&host, 1, "## 1. blocking: wrong\n");
        // A person's step holds it too.
        let mut table = host.run.table().expect("table");
        let mut person = Step::new("p", StepKind::Person, None);
        person.note = "holds: a".to_owned();
        table.steps.push(person);
        host.run.save_table(&table).expect("table");
        host.hand_back("a", "more", "round 1 triage", None);
        host.agent("id-a", "a own", Says::Ended);
        host.record("a");
        host.ask("a");
        assert_eq!([host.next(), host.next()], ["judge p"; 2]);
        host.run.save_waiting(&[]).expect("settled");
        host.row("p", |row| row.state = StepState::Done);
        assert_eq!(host.next(), "wake a.2");
        let last = requests_of(&host.step_dir("a"))
            .expect("requests")
            .remove(1);
        let held = host.step_dir("a").join("held-2.md");
        let due = [
            Due::new(Cause::Unblocked, vec![held.display().to_string()]),
            Due::new(Cause::Position, vec![path]),
        ];
        assert_eq!(last.due, due);
        let text = fs::read_to_string(held).expect("held");
        assert_eq!(text, "question q1: Wall (order): May it go on?\nperson p\n");
        // The next one has no such cause.
        assert_eq!(host.started("a.2", "id-a", "a own"), "wait -");
        answer(&host, "wakes", "implement the rest");
        assert_eq!(host.next(), "wake a.3");
        let last = requests_of(&host.step_dir("a"))
            .expect("requests")
            .remove(2);
        assert_eq!(last.due[0].cause, Cause::More);
    }

    /// Acceptance 5: no record ever says that a killed owner ended. An hour of
    /// silence does (#10679).
    #[test]
    fn an_owner_that_was_stopped_gets_a_successor() {
        let mut host = begun(ForgeKind::GitHub, "wakes");
        host.broken_off_quietly(2);
        host.read_on();
        host.agent("id-a", "a own", Says::Quiet);
        assert!(!host.next().starts_with("start"));
        assert_eq!(host.how("a"), []);
        // Nobody is asked about it.
        assert_eq!(host.run.waiting().expect("rows").len(), 0);
        an_hour_later(&host);
        assert_eq!(host.next(), "start a.2");
        let last = requests_of(&host.step_dir("a"))
            .expect("requests")
            .remove(1);
        assert_eq!(last.due[0].cause, Cause::Stale);
        assert!(last.due[0].evidence[0].contains("counts as ended"));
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
            assert_eq!(host.next(), "wake a.2");
            // The wake was given, and its session broke off unanswered.
            host.broken_off_quietly(3);
            host.read_on();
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
        assert_eq!(host.next(), "start a.2");
    }

    /// An owner that handed back as it should left work in its clone, and can't be woken:
    /// its successor is shown where.
    #[test]
    fn a_successor_after_a_result_is_shown_the_clone() {
        for kind in KINDS {
            let mut host = begun(kind, "waits");
            let clone = left_clone(&host.step_dir("a"), "a-1", "2-b");
            answer(&host, "waits", "implement the rest");
            host.agent("id-a", "a own", Says::Ended);
            host.broken_off_quietly(2);
            host.run.write("owner-mode", "waits\t-\n").expect("mode");
            host.read_on();
            assert_eq!(host.next(), "start a.2");
            assert_eq!(host.how("a"), [Some(How::Result), None]);
            assert_eq!(host.started("a.2", "id-a2", "a own 2"), "wait -");
            let lines = told(&host);
            let clone = format!("clone {}", clone.display());
            assert!(has(&lines, &clone), "{lines:?}");
            assert!(has(&lines, "note no PR recorded: look for"), "{lines:?}");
        }
    }

    /// The session ended, and no other has begun: the wait costs no more.
    #[test]
    fn a_waiting_owner_ends_with_a_session_that_nothing_follows() {
        let host = begun(ForgeKind::GitHub, "waits");
        answer(&host, "waits", "round 1 triage");
        fs::remove_file(host.step_dir("a").join("next-phase")).ok();
        host.looped.end();
        assert_eq!(told(&host), ["end: the session has ended. End your turn"]);
        assert!(!host.step_dir("a").join("owner-waits").exists());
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
