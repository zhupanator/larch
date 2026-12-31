//! The driver of an epic's final review (#9563), started, asked and recorded by
//! the `session` command, with the review's calls played by the test.
#[cfg(test)]
mod grand_driver_tests {
    use super::super::{
        left_jobs::left_jobs_tests::processes,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS},
    };
    use crate::{
        implement_epic_commands::{
            GrandReviewArgs, GrandTurnArgs, Verb,
            binding::Pace,
            bindings::set_test_processes,
            epic_driver::{dir, handed_back, keep, position, review_at, standing, turn_at},
            epic_snapshot::folder,
            handles::{Holder, expand, make},
            progress,
            session_requests::requests_of,
        },
        review_engine_commands::grand_tests::review_engine_grand_tests::{
            a_round, frozen, judged, positions, wants,
        },
    };
    use larch_core::{
        implement_epic::{
            epic_snapshot::{Snapshot, place},
            forge::ForgeKind,
            grand_driver::{Asked, Standing},
            phases::{Phase, Position},
            requests::{Channel, How},
            watch::Deadline,
        },
        review_engine::{
            call::{CallId, Duty},
            conversation::Launched,
            ledger::Status,
            record::write,
            subject::{Assignment, Digest, Party},
        },
    };
    use std::{ffi::OsString, fs, path::Path, sync::Mutex};

    const KEY: &str = "@cycle-1";
    const FIRST: &str = "@cycle-1:grand-review-1";
    const SECOND: &str = "@cycle-1:grand-review-2";

    /// A run whose epic is in the phase `phase` of `cycle`, its one step done.
    fn at(kind: ForgeKind, phase: Phase, cycle: u8) -> Host {
        let host = Host::new(kind, &[("a", "")]).begun();
        host.finish("a");
        moved(&host, phase, cycle);
        host
    }

    fn moved(host: &Host, phase: Phase, cycle: u8) {
        let mut now = progress::of_run(&host.run).expect("read").expect("one");
        now.position = Position {
            phase,
            cycle,
            round: 1,
        };
        host.run.write("progress", &now.render()).expect("moved");
        fs::create_dir_all(dir(&host.run, cycle)).expect("folder");
    }

    /// The same with a frozen first cycle.
    fn reviewed() -> (Host, Snapshot, Digest) {
        let host = at(ForgeKind::GitHub, Phase::GrandReview, 1);
        let (snapshot, id) = freeze(&host);
        (host, snapshot, id)
    }

    fn freeze(host: &Host) -> (Snapshot, Digest) {
        let all = folder(&host.run);
        let (snapshot, id) = frozen(&all);
        let cycle = all.join("cycle-1");
        fs::write(cycle.join("snapshot.json"), write(&snapshot).expect("text")).expect("snapshot");
        fs::write(cycle.join("snapshot.id"), format!("{id}\n")).expect("id");
        (snapshot, id)
    }

    /// Ask the driver of `cycle` the question `name` in the work `extra`.
    fn ask(host: &Host, cycle: u8, name: &str) {
        let own = dir(&host.run, cycle);
        fs::create_dir_all(&own).expect("folder");
        let file = own.join(format!("{name}.md"));
        fs::write(&file, name).expect("question");
        let mut all = standing(&own, "extra")
            .expect("read")
            .map_or_else(Vec::new, |it| it.questions);
        all.push(Asked {
            name: name.to_owned(),
            file: file.display().to_string(),
            text: Digest::of(name),
        });
        keep(&own, "extra", Standing::asking(all)).expect("asked");
    }

    fn turn(host: &Host, answer: Option<(&str, &str)>) -> Verb {
        let file = host.run.dir.join("my-answer");
        if let Some((_, text)) = answer {
            fs::write(&file, text).expect("answer");
        }
        let args = GrandTurnArgs {
            run: host.run.dir.clone(),
            answer: answer.map(|(name, _)| name.to_owned()),
            file: answer.map(|_| file),
        };
        turn_at(&args, &Pace::fake(Host::now()), &host.settings)
    }

    fn told(host: &Host, answer: Option<(&str, &str)>) -> Vec<String> {
        turn(host, answer).expect("grand-turn").lines
    }

    /// The job, whose calls find nothing. Which of them it launched, too.
    fn review(host: &Host, lost: &[String]) -> (Verb, Vec<String>) {
        review_of(host, lost, false)
    }

    /// The same, whose one reviewer finds something if it `finds_one`.
    fn review_of(host: &Host, lost: &[String], finds_one: bool) -> (Verb, Vec<String>) {
        let launched = Mutex::default();
        let args = GrandReviewArgs {
            run: host.run.dir.clone(),
            lost: lost.to_vec(),
        };
        let done = review_at(
            &args,
            &|review, begin, lost, tell| {
                a_round(review, (begin, lost), tell, (&launched, finds_one))
            },
            &Pace::fake(Host::now()),
            &host.settings,
        );
        (done, launched.into_inner().expect("launched"))
    }

    fn reviews(host: &Host) -> Vec<String> {
        review(host, &[]).0.expect("grand-review").lines
    }

    fn has(lines: &[String], start: &str) -> bool {
        lines.iter().any(|line| line.starts_with(start))
    }

    /// The driver `n` is started, and ends its turn with everything answered.
    fn answers(host: &Host, (name, id, n): (&str, &str, &str), questions: &[&str]) {
        assert_eq!(host.started(name, id, n), "wait -");
        for question in questions {
            told(host, Some((question, "yes")));
        }
        host.agent(id, n, Says::Ended);
    }

    /// Acceptance 1 and 4: the driver judges, and everything else is computed.
    #[test]
    fn a_round_goes_from_its_map_to_its_hand_back() {
        let (host, snapshot, id) = reviewed();
        let own = dir(&host.run, 1);
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs(), [FIRST]);
        // One job at a time.
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs(), [FIRST]);
        assert_eq!(reviews(&host), ["asked map"]);
        host.end_job(FIRST, 0);

        let lines = host.call(&[]);
        assert_eq!(lines[0], "action start @cycle-1.1");
        for line in [
            "description grand 1",
            "agent-type larch:epic-driver",
            "model opus",
            "effort medium",
        ] {
            assert!(has(&lines, line), "{line} in {lines:?}");
        }
        let brief = fs::read_to_string(own.join("brief-driver-1.md")).expect("brief");
        assert!(brief.contains("implement-epic grand-turn --handle @cycle-1.driver.1."));
        assert!(!brief.contains("{{") && brief.contains("## The map"));
        assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
        assert!(has(&told(&host, None), "ask round-1/map "));
        let open = fs::read_to_string(own.join("../to-judge.json")).expect("questions");
        assert!(turn(&host, Some(("round-1/map", &open))).is_err());
        assert!(turn(&host, Some(("round-1/choice", "x"))).is_err());
        let map = judged(&snapshot, &id, Status::Satisfied);
        assert!(has(&told(&host, Some(("round-1/map", &map))), "end"));
        assert!(turn(&host, Some(("round-1/map", &map))).is_err(), "twice");
        host.agent("id-d", "grand 1", Says::Ended);

        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs(), [FIRST, SECOND]);
        let (done, launched) = review(&host, &[]);
        assert_eq!(done.expect("a round").lines, ["done"]);
        assert_eq!(launched.len(), 1);
        host.end_job(SECOND, 0);
        let lines = host.call(&[]);
        assert!(lines[0].starts_with("action end"), "{lines:?}");
        let id = format!("snapshot {id}");
        assert!(
            lines
                .iter()
                .any(|line| line.contains("a round of the review is done") && line.contains(&id)),
            "{lines:?}"
        );

        same_hand_back_again(&host);
    }

    /// The same again launches nothing, and other counts are refused.
    fn same_hand_back_again(host: &Host) {
        let own = dir(&host.run, 1);
        assert_eq!(review(host, &[]).1, Vec::<String>::new());
        let place = position(&host.run).expect("read").expect("a review");
        let kept = handed_back(&host.run, place).expect("read").expect("made");
        let kept = &kept.driver[0];
        assert_eq!(
            (kept.agent.as_str(), kept.requested.as_str()),
            ("id-d", "larch:epic-driver opus medium")
        );
        let file = own.join("handback-1.json");
        let text = fs::read_to_string(&file).expect("hand-back");
        let more = text.replacen(
            "\"confirmed\": {\n      \"critical\": 0",
            "\"confirmed\": {\n      \"critical\": 3",
            1,
        );
        assert_ne!(more, text, "{text}");
        fs::write(&file, more).expect("changed");
        assert!(handed_back(&host.run, place).is_err());
    }

    /// Acceptance 1, 3 and 4: one driver a cycle, which goes on in its
    /// conversation, and none while another cycle's has not ended.
    #[test]
    fn one_driver_is_started_and_then_woken() {
        for kind in KINDS {
            let host = at(kind, Phase::Repairs, 1);
            ask(&host, 1, "one");
            assert_eq!(host.next(), "start @cycle-1.1");
            // No second start, even when nobody said that the first was made.
            assert_eq!(host.next(), "confirm @cycle-1.1");
            assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
            // A question that comes meanwhile is asked in the same turn.
            ask(&host, 1, "two");
            let lines = told(&host, None);
            assert!(
                has(&lines, "ask extra/one ") && has(&lines, "ask extra/two "),
                "{lines:?}"
            );
            assert!(has(
                &told(&host, Some(("extra/one", "yes"))),
                "ask extra/two "
            ));
            assert!(has(&told(&host, Some(("extra/two", "no"))), "end"));
            let own = dir(&host.run, 1);
            let kept = fs::read_to_string(own.join("answer-extra-two.md"));
            assert_eq!(kept.expect("kept"), "no");
            host.agent("id-d", "grand 1", Says::Ended);
            ask(&host, 1, "three");
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action wake @cycle-1.2");
            assert!(has(&lines, "agent id-d"), "{lines:?}");
            answers(&host, ("@cycle-1.2", "id-d", "grand 1"), &["extra/three"]);

            // It works again, and the next cycle has a question meanwhile.
            ask(&host, 1, "four");
            assert_eq!(host.next(), "wake @cycle-1.3");
            let ends = [Some(How::Result), Some(How::Result), None];
            assert_eq!(host.how(KEY), ends);
            assert_eq!(host.started("@cycle-1.3", "id-d", "grand 1"), "wait -");
            moved(&host, Phase::Repairs, 2);
            ask(&host, 2, "one");
            let lines = host.call(&[]);
            assert_eq!(lines[0], "action wait -");
            assert!(
                lines
                    .iter()
                    .any(|line| line.contains("the driver @cycle-1 has not ended")),
                "{lines:?}"
            );
            assert_eq!(requests_of(&dir(&host.run, 2)), Ok(Vec::new()));
        }
    }

    /// Acceptance 4: a lost driver's successor gets what is open, and nothing
    /// that was answered.
    #[test]
    fn a_successor_gets_what_is_open() {
        let host = at(ForgeKind::GitHub, Phase::Resolution, 1);
        ask(&host, 1, "one");
        ask(&host, 1, "two");
        assert_eq!(host.next(), "start @cycle-1.1");
        assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
        told(&host, Some(("extra/one", "yes")));
        host.agent("id-d", "grand 1", Says::Ended);
        // Once is no loss: the same conversation is asked again.
        assert_eq!(host.next(), "wake @cycle-1.2");
        assert_eq!(host.how(KEY), [Some(How::NoResult), None]);
        assert_eq!(host.started("@cycle-1.2", "id-d", "grand 1"), "wait -");
        host.agent("id-d", "grand 1", Says::Ended);
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action start @cycle-1.3");
        assert!(has(&lines, "description grand 1 2"), "{lines:?}");
        let requests = requests_of(&dir(&host.run, 1)).expect("requests");
        let last = requests.last().expect("one");
        assert_eq!((last.channel, last.attempt), (Channel::Start, 2));
        let asked: Vec<&str> = last
            .due
            .iter()
            .skip(1)
            .map(|due| due.evidence[1].as_str())
            .collect();
        assert!(asked.len() == 1 && asked[0].contains("two"), "{asked:?}");
    }

    /// Acceptance 5: the tripwire ends the session, and the next one goes on with
    /// the round and the same conversation.
    #[test]
    fn a_tripped_session_leaves_the_round_to_the_next() {
        let (mut host, snapshot, id) = reviewed();
        assert_eq!(host.next(), "wait -");
        reviews(&host);
        host.end_job(FIRST, 0);
        assert_eq!(host.next(), "start @cycle-1.1");
        assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
        let map = judged(&snapshot, &id, Status::Satisfied);
        told(&host, Some(("round-1/map", &map)));
        host.agent("id-d", "grand 1", Says::Ended);
        assert_eq!(host.next(), "wait -");
        host.run.write("tripped", "spent\n").expect("tripped");
        let (done, launched) = review(&host, &[]);
        let done = done.expect("held");
        assert_eq!(done.lines, ["held the tripwire has stopped the session"]);
        assert!(launched.is_empty() && done.code != 0);
        host.end_job(SECOND, 1);
        assert!(host.next().starts_with("end"));

        let table = host.run.table().expect("table");
        assert!(host.looped.end()[0].contains("\ttripwire\t"));
        host.run = Host::session(&host.looped, 2, None);
        host.run.save_table(&table).expect("table");
        moved(&host, Phase::GrandReview, 1);
        host.read_on();
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.jobs().len(), 3);
        assert_eq!(reviews(&host), ["done"]);
    }

    /// Acceptance 1: a defect goes through the driver's judgments alone to the step
    /// that repairs it.
    #[test]
    fn a_finding_gets_its_repair() {
        let (host, snapshot, id) = reviewed();
        let map = judged(&snapshot, &id, Status::Satisfied);
        assert_eq!(host.next(), "wait -");
        reviews(&host);
        host.end_job(FIRST, 0);
        assert_eq!(host.next(), "start @cycle-1.1");
        assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
        told(&host, Some(("round-1/map", &map)));
        let asks = || {
            let done = review_of(&host, &[], true).0.expect("a round").lines;
            assert!(done[0].starts_with("asked "), "{done:?}");
            let lines = told(&host, None);
            let line = lines.iter().find_map(|line| line.strip_prefix("ask "));
            let (name, file) = line.expect("asked").split_once(' ').expect("a file");
            let request = fs::read_to_string(file).expect("request");
            (name.to_owned(), request)
        };
        let choice = "## C1-R1-B001. as 2\n".to_owned();
        let group = "## 1 in a/app\ntitle: refuse the cut\nwhy: one cause\nlines: 20\nfinds: C1-R1-F1\nchanges: src/a.rs\n";
        for (question, answer) in [
            ("round-1/positions-1", wants("driver")),
            ("round-1/positions-2", wants("driver")),
            ("round-1/choice", choice),
            ("round-1/repairs", group.to_owned()),
        ] {
            let (name, request) = asks();
            assert_eq!(name, question);
            told(&host, Some((&name, &positions(&request, &answer))));
        }
        let done = review_of(&host, &[], true);
        assert!(done.0.expect("a round").lines.contains(&"done".to_owned()));
        assert_eq!(done.1, Vec::<String>::new());
        let table = host.run.table().expect("table");
        assert_eq!(table.steps.len(), 2);
    }

    /// A silent driver is asked once to stop, and is named after its last time.
    #[test]
    fn a_silent_driver_is_asked_to_stop() {
        let host = at(ForgeKind::GitHub, Phase::Repairs, 1);
        ask(&host, 1, "one");
        assert_eq!(host.next(), "start @cycle-1.1");
        assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
        host.agent("id-d", "grand 1", Says::Quiet);
        let file = dir(&host.run, 1).join("deadline");
        let past = |file: &Path| {
            let old = Deadline::new(Host::now() - 800, 1).text();
            fs::write(file, old).expect("deadline");
        };
        past(&file);
        let lines = host.call(&[]);
        assert_eq!(lines[0], "action stop @cycle-1.1");
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("say stop: past your deadline"))
        );
    }

    /// Acceptance 2: a launch without a known end holds the round, and counts as
    /// failed only once the session says so.
    #[test]
    fn a_launch_without_an_end_holds_the_round() {
        let host = at(ForgeKind::GitHub, Phase::GrandReview, 1);
        freeze(&host);
        assert_eq!(host.next(), "wait -");
        let one = Launched {
            call: CallId {
                place: place(&host.run.epic(), 1),
                reviewer: Party::new("epic-generic").expect("party"),
                stands_for: None,
                assignment: Assignment::new("whole").expect("assignment"),
                duty: Duty::Search,
                part: 1,
                attempt: 1,
            },
            launch: 1,
        };
        let name = one.to_string();
        keep(
            &dir(&host.run, 1),
            "round-1",
            Standing::held("nobody knows", vec![one]),
        )
        .expect("kept");
        host.end_job(FIRST, 1);
        let lines = host.call(&[]);
        assert_eq!(lines[0], format!("action judge {FIRST}"));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("--lost") && line.contains(&name)),
            "{lines:?}"
        );
        assert!(review(&host, &["another".to_owned()]).0.is_err());
        // The queue asks for this very process, which the fake table lacks.
        let jobs = processes();
        set_test_processes(None);
        let said = review(&host, std::slice::from_ref(&name)).0;
        set_test_processes(Some(jobs));
        let said = said.expect("counted");
        assert_eq!(said.lines, [format!("lost {name}")]);
        assert_eq!(host.after(&["--done", FIRST]), "wait -");
        assert_eq!(host.jobs(), [FIRST, SECOND]);
    }

    /// Acceptance 6: its handle runs no verb that writes a state.
    #[test]
    fn a_drivers_handle_runs_its_one_verb() {
        let host = at(ForgeKind::GitHub, Phase::Repairs, 1);
        ask(&host, 1, "one");
        assert_eq!(host.next(), "start @cycle-1.1");
        host.started("@cycle-1.1", "id-d", "grand 1");
        let handle = make(&host.run, Some(KEY), Holder::Driver(1)).expect("handle");
        let of = |verb: &str| {
            let words = [verb, "--handle", &handle];
            expand(words.map(OsString::from).to_vec())
        };
        assert!(of("grand-turn").is_ok());
        for verb in [
            "set",
            "step",
            "log",
            "checkpoint",
            "record",
            "session",
            "grand-review",
        ] {
            assert!(of(verb).is_err(), "{verb}");
        }
    }
}
