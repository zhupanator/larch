#[cfg(test)]
mod red_round_tests {
    use super::super::*;
    use crate::{ci_faults, implement_epic::ci::Producer};

    const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
    const NEXT: &str = "1111111111111111111111111111111111111111";

    fn check(id: &str, state: CheckState) -> Check {
        Check {
            job: id.to_owned(),
            workflow: String::new(),
            name: format!("job-{id}"),
            state,
            required: true,
            started: None,
            completed: None,
            url: format!("https://ci/{id}"),
            infra: None,
            cause: None,
            producer: Producer::Unknown,
            optional: Optional::No,
        }
    }

    const FAILED: CheckState = CheckState::Done(Conclusion::Failure);

    fn fault(kind: FaultKind, step: &str, name: &str, message: &str) -> ci_faults::Fault {
        ci_faults::Fault {
            kind,
            step: step.to_owned(),
            name: name.to_owned(),
            place: "src/a.rs:4:2".to_owned(),
            message: message.to_owned(),
        }
    }

    fn logs(jobs: &[(&str, &[ci_faults::Fault])]) -> BTreeMap<String, Log> {
        let read = |faults: &[ci_faults::Fault]| {
            Log::Read(JobFaults {
                faults: faults.to_vec(),
                unread: Vec::new(),
            })
        };
        let jobs = jobs.iter();
        jobs.map(|(id, faults)| ((*id).to_owned(), read(faults)))
            .collect()
    }

    fn round(
        (round, head): (u32, &str),
        checks: &[Check],
        logs: &BTreeMap<String, Log>,
        earlier: &[RedRound],
    ) -> RedRound {
        let look = Look {
            round,
            subject: "a/b#1",
            head,
            url: "",
            checks,
            now: 0,
        };
        RedRound::read(&look, logs, None, earlier).expect("a red")
    }

    #[test]
    fn a_job_that_names_another_is_no_fault_unless_no_other_shows_one() {
        let gate = [fault(FaultKind::Gate, "", "job-1", "")];
        let own = [fault(FaultKind::Test, "", "t", "boom")];
        let needs = Check {
            infra: Some(NEEDS_FAILED.to_owned()),
            ..check("3", FAILED)
        };
        let checks = [check("1", FAILED), check("2", FAILED), needs];
        let ids: Vec<&str> = wanted(None, &checks).map(|check| &*check.job).collect();
        assert_eq!(ids, ["1", "2"]);
        let red = round((1, HEAD), &checks, &logs(&[("1", &own), ("2", &gate)]), &[]);
        assert_eq!((red.jobs.len(), red.repeats.len()), (1, 2));
        assert_eq!(red.groups().len(), 1);
        assert!(!red.is_infra());

        let red = round((1, HEAD), &checks[1..2], &logs(&[("2", &gate)]), &[]);
        let groups = red.groups();
        assert_eq!(groups.len(), 1, "a red without a group would be lost");
        assert!(groups[0].what.contains("names no fault of its own"));
    }

    #[test]
    fn what_stood_behind_a_failed_step_or_in_a_cancelled_job_is_a_first_result() {
        let cancelled = CheckState::Done(Conclusion::Cancelled);
        let checks = [check("1", FAILED), check("2", cancelled)];
        let first = logs(&[
            ("1", &[fault(FaultKind::Lint, "fmt", "l", "old")]),
            ("2", &[fault(FaultKind::Test, "test", "a", "old")]),
        ]);
        let old = round((1, HEAD), &checks, &first, &[]);
        assert_eq!(old.unchecked.len(), 1, "the cancelled job");
        let later = logs(&[
            (
                "1",
                &[
                    fault(FaultKind::Lint, "clippy", "m", "new"),
                    fault(FaultKind::Lint, "fmt", "n", "new"),
                ],
            ),
            ("2", &[fault(FaultKind::Test, "test", "b", "new")]),
        ]);
        let checks = [check("1", FAILED), check("2", FAILED)];
        let new = round((2, NEXT), &checks, &later, &[old]);
        let before: Vec<Option<Before>> = new
            .jobs
            .iter()
            .flat_map(|job| job.faults.iter().map(|fault| fault.before))
            .collect();
        let hidden = Some(Before::FirstResult(1));
        assert_eq!(before, [hidden, None, hidden]);
    }

    #[test]
    fn a_fault_that_is_no_test_is_known_by_its_file_and_message() {
        let checks = [check("1", FAILED)];
        let read = |place: &str, message: &str| {
            let mut one = fault(FaultKind::Compile, "", "E0425", message);
            place.clone_into(&mut one.place);
            logs(&[("1", &[one])])
        };
        let old = round((1, HEAD), &checks, &read("src/a.rs:4:2", "gone"), &[]);
        for (place, message, before) in [
            ("src/a.rs:90:1", "gone", Some(Before::Left(1))),
            ("src/b.rs:4:2", "gone", None),
            ("src/a.rs:4:2", "other", None),
        ] {
            let logs = read(place, message);
            let new = round((2, NEXT), &checks, &logs, std::slice::from_ref(&old));
            assert_eq!(new.jobs[0].faults[0].before, before, "{place} {message}");
        }
    }

    #[test]
    fn an_optional_check_holds_a_round_open_only_so_long() {
        let external = Check {
            optional: Optional::Ordinary,
            ..check("2", CheckState::Pending)
        };
        let checks = [check("1", FAILED), external];
        let logs = logs(&[("1", &[fault(FaultKind::Test, "", "t", "boom")])]);
        let first = round((1, HEAD), &checks, &logs, &[]);
        assert_eq!(first.end, End::Open);
        for (now, end) in [
            (limits::CI_OPTIONAL_SECONDS - 1, End::Open),
            (limits::CI_OPTIONAL_SECONDS, End::Limit),
        ] {
            let look = Look {
                round: 1,
                subject: "a/b#1",
                head: HEAD,
                url: "",
                checks: &checks,
                now,
            };
            let later = RedRound::read(&look, &BTreeMap::new(), Some(&first), &[]).expect("a red");
            assert_eq!((later.end, later.running.len()), (end, 1));
            assert_eq!(later.jobs, first.jobs, "what was read stays");
        }
    }

    #[test]
    fn an_equal_place_groups_faults_whose_messages_differ() {
        let faults = [
            fault(FaultKind::Test, "", "a", "left: 1"),
            fault(FaultKind::Test, "", "b", "left: 2"),
            fault(FaultKind::Lint, "", "c", "left: 1"),
        ];
        let red = round(
            (3, HEAD),
            &[check("1", FAILED)],
            &logs(&[("1", &faults)]),
            &[],
        );
        let groups: Vec<(String, String)> = red
            .groups()
            .into_iter()
            .map(|group| (group.name, group.what))
            .collect();
        let named = |name: &str, what: &str| (name.to_owned(), what.to_owned());
        assert_eq!(
            groups,
            [
                named("r3-g1", "2 test faults in 1 job"),
                named("r3-g2", "1 lint fault in 1 job")
            ]
        );
        assert!(red.full().contains("| left: 2"), "each message is there");
    }

    #[test]
    fn answers_and_records_are_read_whole_or_refused() {
        let answers = Answers::parse(
            "## job r1-g1. fixed in abc\nhow\nleft: t, later\n## job r1-g2. left: no log\n",
        )
        .expect("answers");
        let left = |whole, why: &str| Left {
            whole,
            why: why.to_owned(),
        };
        assert_eq!(answers.0["r1-g1"], Some(left(false, "t, later")));
        assert_eq!(answers.0["r1-g2"], Some(left(true, "no log")));
        for bad in [
            "## 1. fixed in abc",
            "## job r1-g1. done",
            "## job r1-g1. left:",
            "## job r1-g1. fixed in abc\nleft: ",
            "## job r1-g1. fixed in abc\n## job r1-g1. fixed in abc",
        ] {
            assert!(Answers::parse(bad).is_err(), "{bad}");
        }

        let checks = [check("1", FAILED)];
        let red = round((1, HEAD), &checks, &BTreeMap::new(), &[]);
        let text = red.write().expect("text");
        assert_eq!(RedRound::parse("red-1.json", &text), Ok(red));
        let cut = &text[..text.len() / 2];
        let later = text.replacen("\"version\": 1", "\"version\": 2", 1);
        for bad in [cut, &later, ""] {
            let why = RedRound::parse("red-1.json", bad).expect_err("refused");
            assert!(why.starts_with("red-1.json "), "{why}");
        }
    }
}
