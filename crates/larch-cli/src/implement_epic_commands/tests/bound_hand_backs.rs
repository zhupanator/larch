//! A hand-back answers the outstanding request, and only once (#9740), and a
//! skill's stop asks one question, on both fake forges.
#[cfg(test)]
mod bound_hand_backs_tests {
    use super::super::{
        names,
        session_command::session_command_tests::{Host, KINDS, verb},
    };
    use crate::implement_epic_commands::{
        answering::{settle, settled_request},
        binding::Pace,
        carrying::was_read,
        looping::record_answer,
        session_requests::{SKILL, back, requests_of, save},
    };
    use larch_core::implement_epic::{
        advance::HEADINGS,
        forge::ChangeState,
        handback::recording::digest,
        requests::{Back, Cause, Request},
        skill_step::parse_for,
        table::{Step, StepKind, StepState, WaitingKind},
    };
    use std::fs;

    /// The next request of `step`, as given to its agent.
    fn request(host: &Host, step: &str, role: &str) -> String {
        let dir = host.step_dir(step);
        fs::create_dir_all(&dir).expect("step");
        let number = requests_of(&dir).expect("requests").len() + 1;
        let number = u32::try_from(number).expect("number");
        let (n, key) = host.run.session();
        let run = host.dir();
        let mut made = Request::start((&run, n, &key), (step, number, role), Cause::Begin, 1);
        made.given = Some(1);
        save(&dir, &made).expect("save");
        made.name()
    }

    fn write(host: &Host, step: &str, request: &str, lines: &str) {
        let text = format!("handback: 3\nrequest: {request}\nstep: {step}\n{lines}end: handback\n");
        let account = HEADINGS.map(|heading| format!("## {heading}\nnone\n"));
        let dir = host.step_dir(step);
        fs::write(dir.join("handback.md"), text).expect("handback");
        fs::write(dir.join("account.md"), account.concat()).expect("account");
    }

    fn record(host: &Host, of: &str, step: &str) -> Result<Vec<String>, String> {
        verb(&[of, "--run", &host.dir(), "--step", step]).map(|done| done.lines)
    }

    fn questions(host: &Host) -> Vec<String> {
        let rows = host.run.waiting().expect("waiting");
        rows.into_iter()
            .filter(|row| row.kind == WaitingKind::Question)
            .map(|row| row.reference)
            .collect()
    }

    /// Acceptance 1: a stopped skill with an open PR, recorded, its approval
    /// settled, and recorded again.
    #[test]
    fn a_stop_asks_one_question() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-")]);
            let n = names(kind);
            let mut table = host.run.table().expect("table");
            let mut skill = Step::new("k", StepKind::Skill, None);
            skill.state = StepState::Doing;
            skill.note = "skill: release".to_owned();
            skill.decided_alone = Some(0);
            table.steps.push(skill);
            host.run.save_table(&table).expect("table");
            let host = host.begun();
            let pr = format!("{}{}9", n.app, n.change);
            let forge = &host.looped.world.forge;
            forge.add_change(&pr, "release", "abc");
            let stopped = format!("finished: yes\nwaiting: {pr}\nstopped: a conflict\n");
            let first = request(&host, "k", SKILL);
            write(&host, "k", &first, &stopped);
            let lines = record(&host, "skill-record", "k").expect("recorded");
            assert!(lines.contains(&"question q1".to_owned()), "{lines:?}");
            assert_eq!(host.run.waiting().expect("rows").len(), 2);
            forge.state().changes.get_mut(&pr).expect("PR").state = ChangeState::Closed;
            verb(&["waiting-check", "--run", &host.dir()]).expect("settled");
            for _ in 0..2 {
                let lines = record(&host, "skill-record", "k").expect("again");
                assert!(lines.contains(&"question q1".to_owned()), "{lines:?}");
                assert_eq!(host.run.waiting().expect("rows").len(), 1);
            }
            // Cut short between the number and the list.
            let rows = host.run.waiting().expect("rows");
            host.run.save_waiting(&[]).expect("lost");
            record(&host, "skill-record", "k").expect("listed again");
            assert_eq!(host.run.waiting().expect("rows"), rows);
            // Its answer stands, whatever is recorded again.
            let words = "Go on by hand.";
            record_answer(&host.looped.dir(), "q1", words, None, &Pace::fake(0)).expect("answer");
            verb(&["waiting-settle", "--run", &host.dir(), "--reference", "q1"]).expect("settle");
            let lines = record(&host, "skill-record", "k").expect("replay");
            assert!(lines.contains(&"resolved q1".to_owned()), "{lines:?}");
            assert_eq!(questions(&host), Vec::<String>::new());
            // The same words of a later stop.
            let second = request(&host, "k", SKILL);
            write(&host, "k", &second, &stopped);
            let lines = record(&host, "skill-record", "k").expect("another stop");
            assert!(lines.contains(&"question q2".to_owned()), "{lines:?}");
            assert_eq!(questions(&host), ["q2"]);
            // One row for each of the two hand-backs, however often they were recorded,
            // and also where the receipt of the last was never written.
            let step = host.step_dir("k");
            let rows = || {
                let ledger = fs::read_to_string(step.join("handbacks.tsv"));
                ledger.expect("ledger").lines().count()
            };
            assert_eq!(rows(), 3);
            let receipts = fs::read_to_string(step.join("recorded.tsv")).expect("receipts");
            let last = digest(&fs::read(step.join("handback.md")).expect("hand-back"));
            let cut = receipts.find(&last).expect("its receipt");
            fs::write(step.join("recorded.tsv"), &receipts[..cut]).expect("cut off");
            record(&host, "skill-record", "k").expect("recorded again");
            assert_eq!(rows(), 3);
        }
    }

    /// A skill's hand-back that is recorded again once its step has another
    /// request changes nothing of that: neither its slot nor what it settles.
    #[test]
    fn a_skills_old_result_leaves_its_successor_at_work() {
        for kind in KINDS {
            for old in ["finished: no\nwaiting for: lane 2\n", "finished: yes\n"] {
                let host = Host::new(kind, &[("a", "-")]);
                let mut table = host.run.table().expect("table");
                let mut skill = Step::new("k", StepKind::Skill, None);
                skill.state = StepState::Doing;
                skill.note = "skill: release".to_owned();
                table.steps.push(skill);
                host.run.save_table(&table).expect("table");
                let host = host.begun();
                let first = request(&host, "k", SKILL);
                write(&host, "k", &first, old);
                record(&host, "skill-record", "k").expect("recorded");
                let second = request(&host, "k", SKILL);
                let mut lists = host.run.lists().expect("lists");
                lists.running = vec!["k".to_owned()];
                host.run.save_lists(&lists).expect("lists");
                let mut table = host.run.table().expect("table");
                table.get_mut("k").expect("k").state = StepState::Doing;
                host.run.save_table(&table).expect("table");
                let lines = record(&host, "skill-record", "k").expect("replay");
                assert!(lines[0].starts_with("replay k: "), "{lines:?}");
                assert!(lines[0].contains(&second), "{lines:?}");
                assert_eq!(host.run.lists().expect("lists").running, ["k"]);
                assert_eq!(host.run.table().expect("table"), table);
                let step = host.step_dir("k");
                let ledger = fs::read_to_string(step.join("handbacks.tsv")).expect("ledger");
                assert_eq!(ledger.lines().count(), 2, "{ledger}");
                write(&host, "k", &second, "finished: no\nwaiting for: lane 3\n");
                record(&host, "skill-record", "k").expect("its own");
                assert_eq!(settled_request(&host.run, &step), Ok(Some(second)));
            }
        }
    }

    /// Acceptance 1: duplicate, stale and malformed hand-backs.
    #[test]
    fn a_result_is_taken_once_and_by_its_own_request() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-"), ("b", "-")]).begun();
            let more = "verdict: more\nred_after: 1\nnext: round 2 check\n";
            let first = request(&host, "a", "owner");
            write(&host, "a", &first, more);
            record(&host, "record", "a").expect("recorded");
            let row = || {
                host.run
                    .table()
                    .expect("table")
                    .get("a")
                    .expect("a")
                    .clone()
            };
            let taken = || {
                let receipts = host.step_dir("a").join("recorded.tsv");
                larch_core::implement_epic::handback::recording::records(
                    &fs::read_to_string(receipts).expect("receipts"),
                )
                .len()
            };
            // The landing counts its red ends, not the owner (#9558).
            assert_eq!((taken(), row().red_after), (1, 0));
            let before = row();
            // The same words, written once more, and then others.
            write(&host, "a", &first, more);
            let lines = record(&host, "record", "a").expect("again");
            assert!(lines[0].starts_with("replay a: "), "{lines:?}");
            write(&host, "a", &first, &more.replace(": 1", ": 2"));
            let why = record(&host, "record", "a").expect_err("changed");
            assert!(why.contains("has its result already"), "{why}");
            // A late attempt, once another was asked.
            let second = request(&host, "a", "owner");
            let why = record(&host, "record", "a").expect_err("changed");
            assert!(why.contains("has its result already"), "{why}");
            let third = request(&host, "a", "owner");
            write(&host, "a", &second, more);
            let why = record(&host, "record", "a").expect_err("late");
            assert!(why.contains(&format!("{third} is outstanding")), "{why}");
            // One cut short, one of the long form, and one with no next phase.
            write(&host, "a", &third, more);
            let file = host.step_dir("a").join("handback.md");
            let whole = fs::read_to_string(&file).expect("whole");
            let cut = whole.replace("end: handback\n", "");
            fs::write(&file, cut).expect("cut");
            let why = record(&host, "record", "a").expect_err("cut");
            assert!(why.contains("it was cut"), "{why}");
            write(&host, "a", &third, "verdict: more\n");
            assert!(record(&host, "record", "a").is_err());
            assert_eq!(row(), before);
            write(&host, "a", &third, more);
            record(&host, "record", "a").expect("the outstanding one");
            assert_eq!((taken(), row().red_after), (2, 0));
        }
    }

    /// A rewrite of an answered hand-back says nothing of the request after it.
    #[test]
    fn a_late_rewrite_leaves_the_next_request_open() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-"), ("b", "-")]).begun();
            let more = "verdict: more\nred_after: 1\nnext: round 2 check\n";
            let first = request(&host, "a", "owner");
            write(&host, "a", &first, more);
            record(&host, "record", "a").expect("recorded");
            let second = request(&host, "a", "owner");
            let dir = host.step_dir("a");
            let asked = requests_of(&dir).expect("requests").pop().expect("second");
            for text in [more.to_owned(), more.replace(": 1", ": 2")] {
                write(&host, "a", &first, &text);
                assert_eq!(back(&host.run, &dir, &asked), Ok(Back::Nothing));
                // Nor is it recorded, or refused, again and again.
                assert_eq!(was_read(&host.run, "a"), Ok(true));
            }
            write(&host, "a", &second, more);
            assert_eq!(back(&host.run, &dir, &asked), Ok(Back::Unrecorded));
            record(&host, "record", "a").expect("its own");
            assert_eq!(back(&host.run, &dir, &asked), Ok(Back::Read));
        }
    }

    /// What `advance` settles is beside the owner's result, not in place of it.
    #[test]
    fn a_result_stays_settled_after_an_operation() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-"), ("b", "-")]).begun();
            let more = "verdict: more\nred_after: 1\nnext: round 2 check\n";
            let first = request(&host, "a", "owner");
            write(&host, "a", &first, more);
            record(&host, "record", "a").expect("recorded");
            let dir = host.step_dir("a");
            let of = "handback: 3\nrequest: a:x1\nstep: a\nverdict: more\nnext: y\nend: handback\n";
            settle(&host.run, &dir, of).expect("settled");
            let receipts = dir.join("recorded.tsv");
            let own = fs::read_to_string(&receipts).expect("receipts");
            let last = own.lines().last().expect("receipt").split('\t');
            let other = std::iter::once("0/1").chain(last.skip(1));
            let other = other.collect::<Vec<_>>().join("\t");
            fs::write(&receipts, format!("{own}{other}\n")).expect("receipt");
            write(&host, "a", &first, more);
            let lines = record(&host, "record", "a").expect("again");
            assert!(lines[0].starts_with("replay a: "), "{lines:?}");
            let red = || {
                host.run
                    .table()
                    .expect("table")
                    .get("a")
                    .expect("a")
                    .red_after
            };
            assert_eq!(red(), 0);
            write(&host, "a", &first, &more.replace(": 1", ": 2"));
            assert!(record(&host, "record", "a").is_err());
            assert_eq!(red(), 0);
            let newest = settled_request(&host.run, &dir).expect("settled");
            assert_eq!(newest.as_deref(), Some("a:x1"));
        }
    }

    /// A skill's file out of form is refused once, and then its agent is asked
    /// again.
    #[test]
    fn a_skill_out_of_form_is_refused_once() {
        for kind in KINDS {
            let host = Host::new(kind, &[("a", "-")]);
            let mut table = host.run.table().expect("table");
            let mut skill = Step::new("k", StepKind::Skill, None);
            skill.state = StepState::Doing;
            skill.note = "skill: release".to_owned();
            table.steps.push(skill);
            host.run.save_table(&table).expect("table");
            let host = host.begun();
            let name = request(&host, "k", SKILL);
            write(&host, "k", &name, "finished: yes\n");
            let file = host.step_dir("k").join("handback.md");
            let whole = fs::read_to_string(&file).expect("whole");
            let asked = requests_of(&host.step_dir("k")).expect("requests");
            let answer = || back(&host.run, &host.step_dir("k"), &asked[0]);
            let cut = whole.replace("end: handback\n", "");
            let long = "step: k\nfinished: yes\nmerged: none\nwaiting: none\nstopped: none\nissues: none\n";
            assert!(parse_for(long, "k", 3).is_ok(), "only its frame is wrong");
            for text in [cut.as_str(), long] {
                fs::write(&file, text).expect("out of form");
                assert_eq!(answer(), Ok(Back::Unrecorded));
                assert!(record(&host, "skill-record", "k").is_err());
                assert_eq!(answer(), Ok(Back::Refused));
            }
        }
    }
}
