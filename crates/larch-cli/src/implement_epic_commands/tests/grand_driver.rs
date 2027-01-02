//! The driver of an epic's final review (#9563), started, asked and recorded by
//! the `session` command, with the review's calls played by the test.
#[cfg(test)]
pub(super) mod grand_driver_tests {
    use super::super::{
        left_jobs::left_jobs_tests::processes,
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use crate::{
        implement_epic_commands::{
            GrandReviewArgs, GrandTurnArgs, Verb,
            advancing::live_jobs,
            binding::Pace,
            bindings::set_test_processes,
            checkpoint::step_logs,
            epic_driver::{dir, handed_back, keep, position, review_at, standing, turn_at},
            epic_snapshot::{folder, trees},
            handles::{Holder, expand, make},
            looping::record_answer,
            one_owner::keep_mode,
            progress,
            session_requests::{requests_of, save},
            waitlist::add_row,
        },
        review_engine_commands::grand_tests::review_engine_grand_tests::{
            a_round, frozen, judged, kept, positions, wants,
        },
    };
    use larch_core::{
        implement_epic::{
            deciding::at_wall,
            epic_snapshot::{Snapshot, map::Judged, place, renamed, tree_name},
            forge::ForgeKind,
            grand_driver::{Asked, Standing},
            one_owner::Mode,
            phases::{Phase, Position},
            relocation::{RELOCATIONS, Relocation},
            requests::{Channel, How},
            table::{FoundRow, WaitingKind},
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
    use std::{
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        sync::Mutex,
    };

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
        let goal = Position {
            phase,
            cycle,
            round: 1,
        };
        let run = host.run.dir.display().to_string();
        let now = || progress::of_run(&host.run).expect("read").expect("one");
        while let Some(next) = now().position.towards(goal) {
            progress::advance(&host.run, next).expect("a legal move");
            verb(&["checkpoint", "--run", &run]).expect("checkpoint");
        }
        fs::create_dir_all(dir(&host.run, cycle)).expect("folder");
    }

    /// The same with a frozen first cycle.
    fn reviewed() -> (Host, Snapshot, Digest) {
        let host = at(ForgeKind::GitHub, Phase::GrandReview, 1);
        let (snapshot, id) = freeze(&host);
        (host, snapshot, id)
    }

    /// The frozen first cycle of `host`, its tree where the loop has those.
    fn froze(host: &Host) -> (Snapshot, Digest) {
        let all = folder(&host.run);
        let made = frozen(&all);
        let trees = trees_of(host);
        fs::create_dir_all(trees.parent().expect("a folder")).expect("folder");
        fs::rename(all.join("cycle-1/trees"), &trees).expect("trees");
        for pinned in &made.0.revisions {
            let git = trees.join(pinned.tree()).join(".git");
            fs::create_dir_all(&git).expect("a repository");
            fs::write(git.join("HEAD"), format!("{}\n", pinned.head)).expect("its head");
        }
        made
    }

    fn trees_of(host: &Host) -> PathBuf {
        trees(&host.run, &folder(&host.run).join("cycle-1"))
    }

    pub fn freeze(host: &Host) -> (Snapshot, Digest) {
        let (snapshot, id) = froze(host);
        let cycle = folder(&host.run).join("cycle-1");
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
        let mut all = standing(&host.run, &own, "extra")
            .expect("read")
            .map_or_else(Vec::new, |it| it.questions);
        all.push(Asked {
            name: name.to_owned(),
            file: file.display().to_string(),
            text: Digest::of(name),
        });
        keep(&host.run, &own, "extra", Standing::asking(all)).expect("asked");
    }

    fn turn(host: &Host, answer: Option<(&str, &str)>) -> Verb {
        turn_of(host, KEY, answer)
    }

    fn turn_of(host: &Host, step: &str, answer: Option<(&str, &str)>) -> Verb {
        let file = host.run.dir.join("my-answer");
        if let Some((_, text)) = answer {
            fs::write(&file, text).expect("answer");
        }
        let args = GrandTurnArgs {
            run: host.run.dir.clone(),
            step: step.to_owned(),
            attempt: 1,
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
                let judge = finds_one.then_some(kept as fn() -> _);
                a_round(review, (begin, lost), tell, (&launched, judge))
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

    /// #10688: what the review says happened is told once, whatever the session judges
    /// meanwhile, and again where it happens anew.
    #[test]
    fn an_answer_has_no_line_of_the_review_told_twice() {
        for kind in KINDS {
            let host = at(kind, Phase::GrandReview, 1);
            let (mut snapshot, _) = freeze(&host);
            snapshot.place.subject = host.looped.epic.to_owned();
            let text = write(&snapshot).expect("text");
            let cycle = folder(&host.run).join("cycle-1");
            fs::write(
                cycle.join("snapshot.id"),
                format!("{}\n", Digest::of(&text)),
            )
            .expect("id");
            fs::write(cycle.join("snapshot.json"), text).expect("snapshot");
            let own = dir(&host.run, 1);
            assert_eq!(host.next(), "wait -");
            let says = |lines: &[&str]| {
                let mut stand = Standing::asking(Vec::new());
                stand.lines = lines.iter().map(|&line| line.to_owned()).collect();
                keep(&host.run, &own, "extra", stand).expect("told");
            };
            let told = ["again a C1-R1-F1", "private b C1-R1-F2 of it"];
            says(&told);
            let judge = format!("judge {KEY}");
            assert_eq!([host.next(), host.next()], [&*judge, &*judge]);
            host.ask("a");
            let (q, pace) = ("q1", Pace::fake(0));
            record_answer(&host.looped.dir(), q, "go ahead", None, &pace).expect("recorded");
            assert_eq!(host.next(), "judge inbox");
            let run = host.run.dir.display().to_string();
            verb(&["waiting-settle", "--run", &run, "--reference", q]).expect("settled");
            assert_eq!(host.next(), "wait -");
            // The work begins anew, and says one of them again.
            fs::remove_file(own.join("stand-extra.json")).expect("its record");
            assert_eq!(host.next(), "wait -");
            says(&told[..1]);
            assert_eq!(host.next(), judge);
            assert_eq!(host.next(), "wait -");
        }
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
        // Nothing was found, so the epic goes on by itself.
        assert_eq!(lines[0], "action wait -");
        let now = progress::of_run(&host.run).expect("read").expect("one");
        assert_eq!(now.position.phase, Phase::Resolution);

        same_hand_back_again(&host);
        let logs = step_logs(&host.run);
        for part in [
            "### @cycle-1\n- 20",
            " note: answered round-1/map",
            " note: begin 1 call (epic-generic 1): the Search call of epic-generic",
        ] {
            assert!(logs.contains(part), "{part} in {logs}");
        }
    }

    /// The same again launches nothing, and other counts are refused.
    fn same_hand_back_again(host: &Host) {
        let own = dir(&host.run, 1);
        assert_eq!(review(host, &[]).1, Vec::<String>::new());
        let place = Position {
            phase: Phase::GrandReview,
            cycle: 1,
            round: 1,
        };
        let kept = handed_back(&host.run, place).expect("read").expect("made");
        let kept = &kept.driver[0];
        assert_eq!(
            (kept.agent.as_str(), kept.requested.as_str()),
            ("id-d", "larch:epic-driver opus medium")
        );
        // A turn that a later session paid for, and the first one's records gone.
        let mut later = requests_of(&own).expect("read").remove(0);
        (later.number, later.channel) = (2, Channel::Wake);
        later.agent = Some("id-d".to_owned());
        let paid = |name: &str, model: &str| {
            let at = host.run.dir.with_file_name(name);
            fs::create_dir_all(&at).expect("run");
            let columns = "key\titem\trole\trequests\tfirst\tlast\tcost\tdescription\tmodel";
            let row = format!("k\t@cycle-1\tdriver\t1\t-\t-\t0.5000\tgrand 1\t{model}");
            let row = format!("table agents\n{columns}\n{row}\n");
            fs::write(at.join("priced-rows.tsv"), row).expect("rows");
            at
        };
        later.run = paid("later", "claude-later").display().to_string();
        save(&own, &later).expect("saved");
        let observed = || {
            let made = handed_back(&host.run, place).expect("read").expect("made");
            made.driver[0].observed.clone()
        };
        assert_eq!(observed(), ["claude-later"]);
        let rows = Path::new(&later.run).join("priced-rows.tsv");
        let whole = fs::read_to_string(&rows).expect("rows");
        fs::write(&rows, format!("{whole}cut\n")).expect("damaged");
        assert!(handed_back(&host.run, place).is_err());
        fs::remove_dir_all(&later.run).expect("gone");
        assert_eq!(observed(), ["claude-later"]);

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
            // What it was shown is asked of it, too.
            assert_eq!(host.next(), "wait -");
            let request = requests_of(&dir(&host.run, 1)).expect("read").remove(0);
            assert!(request.is_open() && request.over.is_none());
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

    const RULE: &str = "Merge nothing before Monday.";

    /// The loop's record of the operator's words whose call was declined.
    fn binds(host: &Host) {
        let asks = at_wall("approval", "the host declined `rule`").expect("a question");
        let asks = add_row(&host.run, WaitingKind::Question, "", &[], &asks).expect("asked");
        let line = format!(
            "{}\tjudge inbox\tinbox\tjudge inbox x\tw1\trule\tno\t{RULE}\n",
            asks.reference
        );
        fs::write(host.looped.dir().join("declined.tsv"), line).expect("declined");
    }

    /// The driver has the operator's words that the epic lacks in its brief, and those
    /// that come later with each question.
    #[test]
    fn the_driver_has_the_operators_words() {
        for (kind, before) in [(ForgeKind::GitHub, true), (ForgeKind::GitLab, false)] {
            let host = at(kind, Phase::Repairs, 1);
            ask(&host, 1, "one");
            if before {
                binds(&host);
            }
            assert_eq!(host.next(), "start @cycle-1.1");
            let launch = requests_of(&dir(&host.run, 1)).expect("read").remove(0);
            let brief = fs::read_to_string(launch.launch.expect("a launch").brief);
            assert_eq!(brief.expect("a brief").contains(RULE), before);
            host.started("@cycle-1.1", "id-d", "grand 1");
            let noted = |lines: &[String]| {
                let mut notes = lines.iter().filter(|line| line.starts_with("note "));
                notes.any(|line| line.ends_with(RULE))
            };
            assert_eq!(noted(&told(&host, None)), before);
            if !before {
                binds(&host);
            }
            let lines = told(&host, None);
            assert!(noted(&lines) && has(&lines, "ask extra/one "), "{lines:?}");
        }
    }

    /// Once the session ends, the driver's answer is taken and nothing more is asked. The
    /// next session's job goes on with the round, and asks again what it needs.
    #[test]
    fn a_tripped_session_asks_its_driver_nothing_more() {
        let (mut host, _, _) = reviewed();
        ask(&host, 1, "one");
        ask(&host, 1, "two");
        assert_eq!(host.next(), "start @cycle-1.1");
        assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
        assert!(has(&told(&host, None), "ask extra/one "));
        host.run.write("tripped", "spent\n").expect("tripped");
        let lines = told(&host, Some(("extra/one", "yes")));
        assert_eq!(lines, ["end: the session ends. End your turn"]);
        host.agent("id-d", "grand 1", Says::Ended);
        assert!(host.next().starts_with("end"));

        let table = host.run.table().expect("table");
        assert!(host.looped.end()[0].contains("\ttripwire\t"));
        host.run = Host::session(&host.looped, 2, None);
        host.run.save_table(&table).expect("table");
        moved(&host, Phase::GrandReview, 1);
        host.read_on();
        let lines = host.call(&[]);
        assert!(lines.iter().any(|it| it.contains(FIRST)), "{lines:?}");
    }

    const GROUP: &str = "## 1 in a/app\ntitle: refuse the cut\nwhy: one cause\nlines: 20\nfinds: C1-R1-F1\nchanges: src/a.rs\n";

    /// What the round asks next, with the text of its request.
    fn asks(host: &Host) -> (String, String) {
        let done = review_of(host, &[], true).0.expect("a round").lines;
        assert!(done[0].starts_with("asked "), "{done:?}");
        shown(host)
    }

    fn shown(host: &Host) -> (String, String) {
        let lines = told(host, None);
        let line = lines.iter().find_map(|line| line.strip_prefix("ask "));
        let (name, file) = line.expect("asked").split_once(' ').expect("a file");
        let request = fs::read_to_string(file).expect("request");
        (name.to_owned(), request)
    }

    /// One round with a finding, until the driver is asked what repairs it.
    fn until_asked(host: &Host, map: &str) {
        assert_eq!(host.next(), "wait -");
        reviews(host);
        host.end_job(FIRST, 0);
        assert_eq!(host.next(), "start @cycle-1.1");
        assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
        told(host, Some(("round-1/map", map)));
        for (question, answer) in [
            ("round-1/positions-1", wants("driver")),
            ("round-1/positions-2", wants("driver")),
            ("round-1/choice", "## C1-R1-B001. as 2\n".to_owned()),
        ] {
            let (name, request) = asks(host);
            assert_eq!(name, question);
            told(host, Some((&name, &positions(&request, &answer))));
        }
    }

    /// The same, and the driver has said it.
    fn until_grouped(host: &Host, map: &str) {
        until_asked(host, map);
        let (name, request) = asks(host);
        assert_eq!(name, "round-1/repairs");
        told(host, Some((&name, &positions(&request, GROUP))));
    }

    /// Acceptance 1: a defect goes through the driver's judgments alone to the step
    /// that repairs it.
    #[test]
    fn a_finding_gets_its_repair() {
        let (mut host, snapshot, id) = reviewed();
        until_grouped(&host, &judged(&snapshot, &id, Status::Satisfied));
        // The driver's own call files nothing.
        assert_eq!(host.run.table().expect("table").steps.len(), 1);
        let done = review_of(&host, &[], true);
        assert!(done.0.expect("a round").lines.contains(&"done".to_owned()));
        assert_eq!(done.1, Vec::<String>::new());
        let table = host.run.table().expect("table");
        assert_eq!(table.steps.len(), 2);
        let place = position(&host.run).expect("read").expect("a review");
        assert!(handed_back(&host.run, place).expect("read").is_some());

        // The next run has not the step yet: it is not done there.
        let mut old = table;
        old.steps.retain(|step| step.name == "a");
        assert!(host.looped.end()[0].contains("\tbroken\t"));
        host.run = Host::session(&host.looped, 2, None);
        host.run.save_table(&old).expect("table");
        moved(&host, Phase::GrandReview, 1);
        assert_eq!(handed_back(&host.run, place), Ok(None));
        let done = review_of(&host, &[], true).0.expect("a round");
        assert!(done.lines.contains(&"done".to_owned()), "{:?}", done.lines);
        assert_eq!(host.run.table().expect("table").steps.len(), 2);
        assert!(handed_back(&host.run, place).expect("read").is_some());

        // Nor when the groups are gone and the issue has the epic's older name.
        host.run.save_table(&old).expect("table");
        let all = folder(&host.run);
        fs::remove_dir_all(all.join("repairs")).expect("gone");
        renamed_from(&host, "old/app");
        let issues = || {
            let state = host.looped.world.forge.state();
            state.issues.len()
        };
        let before = issues();
        let comments = || {
            let state = host.looped.world.forge.state();
            state
                .issues
                .values()
                .map(|it| it.comments.len())
                .sum::<usize>()
        };
        let told = comments();
        for issue in host.looped.world.forge.state().issues.values_mut() {
            issue.body = issue.body.replace("in a/app#1 -->", "in old/app#1 -->");
        }
        review_of(&host, &[], true).0.expect("a round");
        assert_eq!(host.run.table().expect("table").steps.len(), 2);
        assert_eq!((issues(), comments()), (before, told));
    }

    /// The record that `from` is `a/app` now, for the loop of the review in `all`.
    fn renamed_from(host: &Host, from: &str) {
        let one = Relocation {
            dir: "x".to_owned(),
            from: from.to_owned(),
            to: "a/app".to_owned(),
            id: 7,
            done: true,
        };
        fs::write(host.looped.dir().join(RELOCATIONS), one.line()).expect("record");
    }

    /// A question whose ground has changed is asked anew, and its new answer counts.
    #[test]
    fn a_changed_question_is_asked_anew() {
        let (host, snapshot, id) = reviewed();
        until_asked(&host, &judged(&snapshot, &id, Status::Satisfied));
        let request = asks(&host).1;
        let rows = [FoundRow {
            issue: "a/app#90".to_owned(),
            found_in: "-".to_owned(),
            against: None,
            filed: None,
            child_limit: true,
        }];
        host.run.save_found(&rows).expect("rows");
        let old = positions(&request, GROUP);
        let why = turn(&host, Some(("round-1/repairs", &old))).expect_err("old");
        assert!(why.contains("has changed since"), "{why}");
        // The same turn goes on.
        assert_eq!(host.next(), "wait -");
        assert_eq!(host.how(KEY), [None]);
        let fresh = shown(&host).1;
        assert_ne!(fresh, request);
        // A stop after its text was written once more, and before that was recorded.
        host.run.save_found(&[]).expect("rows");
        let place = dir(&host.run, 1);
        let before = fs::read_to_string(place.join("stand-round-1.json")).expect("stand");
        review_of(&host, &[], true).0.expect("a round");
        assert_ne!(shown(&host).1, fresh);
        fs::write(place.join("stand-round-1.json"), before).expect("the older one");
        let fresh = shown(&host).1;
        told(&host, Some(("round-1/repairs", &positions(&fresh, GROUP))));
        let done = review_of(&host, &[], true).0.expect("a round").lines;
        assert!(done.contains(&"done".to_owned()), "{done:?}");
    }

    /// The groups of a run that broke off before they were filed are filed by the
    /// next one, and the driver is not asked again.
    #[test]
    fn groups_outlive_the_run_that_asked() {
        let (mut host, snapshot, id) = reviewed();
        until_grouped(&host, &judged(&snapshot, &id, Status::Satisfied));
        assert_eq!(host.run.table().expect("table").steps.len(), 1);
        let table = host.run.table().expect("table");
        // A session that ends files nothing more.
        host.run.write("draining", "5\n").expect("draining");
        let held = review_of(&host, &[], true).0.expect("held").lines;
        assert_eq!(held, ["held the session winds down"]);
        assert_eq!(host.run.table().expect("table").steps.len(), 1);
        assert!(host.looped.end()[0].contains("\tbroken\t"));
        host.run = Host::session(&host.looped, 2, None);
        host.run.save_table(&table).expect("table");
        moved(&host, Phase::GrandReview, 1);
        let done = review_of(&host, &[], true).0.expect("a round");
        assert!(done.lines.contains(&"done".to_owned()), "{:?}", done.lines);
        assert_eq!(host.run.table().expect("table").steps.len(), 2);
    }

    /// The job of a broken session is stopped, and only then another one starts.
    #[test]
    fn a_broken_sessions_job_is_stopped() {
        let (mut host, ..) = reviewed();
        let own = dir(&host.run, 1);
        assert_eq!(host.next(), "wait -");
        host.broken_off_quietly(2);
        moved(&host, Phase::GrandReview, 1);
        assert_eq!(live_jobs(&own).0, ["grand-review-1"]);
        host.read_on();
        assert_eq!(live_jobs(&own).0, Vec::<String>::new());
        assert_eq!(host.next(), "wait -");
        assert_eq!(live_jobs(&own).0, ["grand-review-2"]);
    }

    /// A driver that waits in its turn has not ended. It is told that its cycle is
    /// over, and answers nothing more.
    #[test]
    fn a_waiting_driver_ends_with_its_cycle() {
        let host = at(ForgeKind::GitHub, Phase::Repairs, 1);
        keep_mode(&host.run, Mode::Waits).expect("mode");
        ask(&host, 1, "one");
        let early = turn(&host, Some(("extra/one", "yes"))).expect_err("early");
        assert!(early.contains("nothing is asked"), "{early}");
        assert_eq!(host.next(), "start @cycle-1.1");
        assert_eq!(host.started("@cycle-1.1", "id-d", "grand 1"), "wait -");
        let another = GrandTurnArgs {
            run: host.run.dir.clone(),
            step: KEY.to_owned(),
            attempt: 2,
            answer: None,
            file: None,
        };
        let refused = turn_at(&another, &Pace::fake(Host::now()), &host.settings);
        assert!(refused.is_err());
        assert!(has(&told(&host, Some(("extra/one", "yes"))), "wait"));
        moved(&host, Phase::Repairs, 2);
        ask(&host, 2, "one");
        assert_eq!(host.next(), "wait -");
        assert_eq!(requests_of(&dir(&host.run, 2)), Ok(Vec::new()));
        assert!(turn(&host, Some(("extra/one", "yes"))).is_err());
        assert!(turn_of(&host, "a", None).is_err());
        assert!(has(&told(&host, None), "end: cycle 1"));
        host.agent("id-d", "grand 1", Says::Ended);
        assert_eq!(host.next(), "start @cycle-2.1");
    }

    /// An epic whose project got another name goes on with its frozen review.
    #[test]
    fn a_renamed_epic_goes_on_with_its_round() {
        let host = at(ForgeKind::GitHub, Phase::GrandReview, 1);
        let all = folder(&host.run);
        let (now, _) = froze(&host);
        let back = [("a/app".to_owned(), "old/app".to_owned())];
        let then: Snapshot = renamed(&now, &back).expect("older");
        let id = Digest::of(&write(&then).expect("text"));
        let cycle = all.join("cycle-1");
        fs::write(cycle.join("snapshot.json"), write(&then).expect("text")).expect("snapshot");
        fs::write(cycle.join("snapshot.id"), format!("{id}\n")).expect("id");
        let names = [tree_name("a/app", ""), tree_name("old/app", "")];
        let to_judge = cycle.join("to-judge.json");
        let older = |text: String| {
            let text = text.replace(&names[0], &names[1]);
            text.replace("a/app", "old/app")
        };
        let open = serde_json::to_string(&Judged::open(&then, &id)).expect("questions");
        fs::write(&to_judge, open).expect("questions");
        for tree in fs::read_dir(trees_of(&host)).expect("trees") {
            let tree = tree.expect("tree").path();
            let name = older(
                tree.file_name()
                    .expect("name")
                    .to_string_lossy()
                    .into_owned(),
            );
            fs::rename(&tree, tree.with_file_name(name)).expect("renamed");
        }
        renamed_from(&host, "old/app");

        assert_eq!(host.next(), "wait -");
        assert_eq!(reviews(&host), ["asked map"]);
        host.end_job(FIRST, 0);
        assert_eq!(host.next(), "start @cycle-1.1");
        host.started("@cycle-1.1", "id-d", "grand 1");
        let map = older(judged(&then, &id, Status::Satisfied));
        told(&host, Some(("round-1/map", &map)));
        assert_eq!(reviews(&host), ["done"]);
        let place = position(&host.run).expect("read").expect("a review");
        let made = handed_back(&host.run, place).expect("read").expect("made");
        assert_eq!(made.result.snapshot, id);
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
            &host.run,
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

    /// #10657, #10679: a round whose reviewers gave only answers that were refused. Nothing
    /// makes the job again before a pause is over, and nobody is asked. A next job that
    /// breaks off says nothing of those answers.
    #[test]
    fn a_round_that_was_given_up_is_made_again_after_a_pause() {
        let host = at(ForgeKind::GitHub, Phase::GrandReview, 1);
        freeze(&host);
        assert_eq!(host.next(), "wait -");
        let mut stand = Standing::held("no independent reviewer answered", Vec::new());
        stand.ask = Some("round 1 can't go on after 8 calls: why".to_owned());
        keep(&host.run, &dir(&host.run, 1), "round-1", stand).expect("kept");
        host.end_job(FIRST, 1);
        for _ in 0..2 {
            assert_eq!(host.next(), "wait -");
            assert_eq!(host.run.waiting().expect("rows").len(), 0);
        }
        let done = host.call_at(&Pace::fake(Host::now()), &["--done", FIRST]);
        done.expect_err("refused");
        assert_eq!(host.jobs(), [FIRST]);
        let later = Pace::fake(Host::now() + 620);
        let lines = host.call_at(&later, &[]).expect("session").lines;
        assert_eq!(lines[0], "action wait -", "{lines:?}");
        assert_eq!(host.jobs(), [FIRST, SECOND]);
        host.end_job(SECOND, 1);
        let lines = host.call(&[]);
        assert_eq!(lines[0], format!("action judge {SECOND}"));
        assert_eq!(lines[1], "why the review is held: its job broke off");
        assert_eq!(host.run.waiting().expect("rows").len(), 0);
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
        let own = make(&host.run, None, Holder::Session(1)).expect("handle");
        let owner = make(&host.run, Some("a"), Holder::Owner(1)).expect("handle");
        for (verb, handle) in [("grand-turn", &own), ("grand-review", &owner)] {
            let words = [verb, "--handle", handle];
            let refused = expand(words.map(OsString::from).to_vec());
            assert!(refused.is_err(), "{verb}");
        }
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
