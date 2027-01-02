//! Which earlier run of a check counts for a tree, and what is missing.

#[cfg(test)]
mod standing_tests {
    use super::super::checks::*;
    use crate::checked_run::{
        CHECK_SCHEMA_VERSION, CheckEnd, CheckRecord, CheckStart, CheckState, Subject, Verdict,
    };

    const TREE: &str = "1111";

    fn subject(tree: &str, directory: &str, tools: &str) -> Subject {
        Subject {
            tree: tree.to_owned(),
            directory: directory.to_owned(),
            tools: tools.to_owned(),
            base: None,
        }
    }

    fn start(words: &str, subject: Option<Subject>) -> CheckStart {
        CheckStart {
            schema_version: CHECK_SCHEMA_VERSION,
            command: words.split(' ').map(str::to_owned).collect(),
            repo_root: "/repo".to_owned(),
            working_directory: "/repo".to_owned(),
            head: "-".to_owned(),
            started_at: 0,
            launch: None,
            subject,
            by_hand: false,
        }
    }

    fn ended(words: &str, subject: Option<Subject>, verdict: Verdict) -> CheckRecord {
        CheckRecord {
            start: start(words, subject),
            seconds: 4,
            end: match verdict {
                Verdict::Signal => CheckEnd::Signal,
                Verdict::Lost => CheckEnd::Lost("gone".to_owned()),
                Verdict::NotStarted => CheckEnd::NotStarted("no program".to_owned()),
                Verdict::Failed => CheckEnd::Exited(1),
                _ => CheckEnd::Exited(0),
            },
            verdict,
            why: String::new(),
            exit: 0,
            log_complete: true,
            stdout_bytes: 0,
            stderr_bytes: 0,
            tests: None,
            hooks: None,
            warnings: 0,
            held: true,
            vouchable: true,
            repeats: None,
            left_to: None,
        }
    }

    fn done(record: CheckRecord) -> CheckState {
        CheckState::Ended(Box::new(record))
    }

    fn launch(number: usize, state: CheckState) -> Launch {
        Launch {
            state,
            directory: format!("/step/checks/{number}"),
            vouched: None,
        }
    }

    fn here() -> Subject {
        subject(TREE, "", "tools")
    }

    #[test]
    fn only_the_last_run_of_the_same_check_on_the_same_subject_counts() {
        let pass = |words, subject| done(ended(words, subject, Verdict::Passed));
        let asked = start("cargo test a", Some(here()));
        let counted = |states: Vec<CheckState>| {
            let launches: Vec<Launch> = (1..)
                .zip(states)
                .map(|(at, state)| launch(at, state))
                .collect();
            earlier_pass(&asked, &launches).map(|(_, first)| first.to_owned())
        };
        let same = || pass("cargo test a", Some(here()));
        assert_eq!(counted(vec![same()]).as_deref(), Some("/step/checks/1"));
        for (what, other) in [
            ("other tests", pass("cargo test b", Some(here()))),
            (
                "another tree",
                pass("cargo test a", Some(subject("2222", "", "tools"))),
            ),
            (
                "another directory",
                pass("cargo test a", Some(subject(TREE, "x", "tools"))),
            ),
            (
                "other tools",
                pass("cargo test a", Some(subject(TREE, "", "newer"))),
            ),
            ("a checkout with changes", pass("cargo test a", None)),
            (
                "an unfinished run",
                CheckState::Unfinished(start("cargo test a", Some(here()))),
            ),
            (
                "a running one",
                CheckState::Running(start("cargo test a", Some(here()))),
            ),
        ] {
            assert_eq!(counted(vec![other]), None, "{what}");
        }
        let changed = || CheckRecord {
            held: false,
            ..ended("cargo test a", Some(here()), Verdict::Passed)
        };
        assert_eq!(counted(vec![done(changed())]), None);
        let failed = CheckRecord {
            verdict: Verdict::Failed,
            end: CheckEnd::Exited(1),
            ..changed()
        };
        assert_eq!(
            counted(vec![same(), done(failed)]),
            None,
            "a failure that left files"
        );
        for verdict in [
            Verdict::Failed,
            Verdict::NothingRan,
            Verdict::Unverified,
            Verdict::Lost,
        ] {
            let later = done(ended("cargo test a", Some(here()), verdict));
            assert_eq!(counted(vec![same(), later]), None, "{verdict:?}");
        }
        // A launch that ran nothing names the run that it counted on.
        let repeat = CheckRecord {
            repeats: Some("/step/checks/1".to_owned()),
            ..ended("cargo test a", Some(here()), Verdict::Passed)
        };
        assert_eq!(
            counted(vec![same(), done(repeat)]).as_deref(),
            Some("/step/checks/1")
        );
    }

    fn demanded(words: &str) -> Demanded {
        let words: Vec<&str> = words.split(' ').collect();
        let list = serde_json::json!({
            "read": ["AGENTS.md"],
            "checks": [{"rule": "AGENTS.md:7", "words": words}],
        });
        Demanded::parse(&list.to_string()).expect("a list")
    }

    fn told(words: &str, launches: &[Launch]) -> (String, u8) {
        owed(&demanded(words), TREE, &[Ok(here())], launches)
    }

    #[test]
    fn a_demanded_check_without_a_proven_pass_is_missing_and_says_why() {
        let cases = [
            (Verdict::NothingRan, "its last run ran no test and no hook"),
            (Verdict::Signal, "its last run was ended by a signal"),
            (Verdict::Lost, "its last run was lost"),
            (Verdict::NotStarted, "its last run could not start"),
            (Verdict::TimedOut, "its last run timed out"),
            (Verdict::Failed, "its last run failed"),
            (Verdict::Unverified, "an output that nobody vouched for"),
        ];
        for (verdict, why) in cases {
            let state = done(ended("cargo test a", Some(here()), verdict));
            let (text, exit) = told("cargo test a", &[launch(1, state)]);
            assert_eq!(exit, EXIT_MISSING, "{text}");
            assert!(text.contains("\nmissing cargo test a: "), "{text}");
            assert!(text.contains(why), "{verdict:?}: {text}");
            assert!(
                text.ends_with(" (/step/checks/1) [AGENTS.md:7]\n"),
                "{text}"
            );
        }
        let (text, exit) = told("cargo test a", &[]);
        assert_eq!(exit, EXIT_MISSING);
        assert!(
            text.contains("no run of it on this tree is on record"),
            "{text}"
        );
        let (text, exit) = told("npm test", &[]);
        assert_eq!(exit, EXIT_MISSING);
        assert!(
            text.contains("no run of it on this tree is on record"),
            "{text}"
        );
        let (text, exit) = told("bash test.sh", &[]);
        assert_eq!(exit, EXIT_MISSING);
        assert!(text.contains("larch can't run it"), "{text}");
        let other = Some(subject(TREE, "", "older"));
        let other = done(ended("cargo test a", other, Verdict::Passed));
        let (text, exit) = told("cargo test a", &[launch(1, other)]);
        assert_eq!(exit, EXIT_MISSING);
        assert!(text.contains("other tools or settings"), "{text}");
    }

    #[test]
    fn a_pass_is_owed_no_more_and_the_owners_word_is_told_apart() {
        let one = |verdict, vouched: Option<&str>| {
            let state = done(ended("make validate", Some(here()), verdict));
            let launch = Launch {
                vouched: vouched.map(str::to_owned),
                ..launch(1, state)
            };
            told("make validate", &[launch])
        };
        let (text, exit) = one(Verdict::Passed, None);
        assert_eq!(
            (exit, text.lines().last()),
            (0, Some("passed make validate [AGENTS.md:7]"))
        );
        let (text, exit) = one(Verdict::Unverified, Some("it says PASS"));
        assert_eq!(exit, EXIT_VOUCHED);
        assert!(
            text.ends_with("vouched make validate: it says PASS [AGENTS.md:7]\n"),
            "{text}"
        );
        // No word makes a failure or an empty run good.
        for verdict in [Verdict::Failed, Verdict::NothingRan, Verdict::Signal] {
            assert_eq!(one(verdict, Some("fine")).1, EXIT_MISSING, "{verdict:?}");
        }
    }

    #[test]
    fn a_repository_that_demands_nothing_owes_nothing_but_has_to_be_read() {
        let none = Demanded::parse(r#"{"read": ["AGENTS.md"], "checks": []}"#).expect("none");
        let (text, exit) = owed(&none, TREE, &[], &[]);
        assert_eq!(
            (exit, text.as_str()),
            (
                0,
                "demanded for the tree 1111, by AGENTS.md: no local check\n"
            )
        );
        for (list, why) in [
            (r#"{"checks": []}"#, "read"),
            (
                r#"{"read": [], "checks": [{"rule": "a:1", "words": ["make"]}]}"#,
                "names no file",
            ),
            (r#"{"read": [" "], "checks": []}"#, "names no file"),
            (
                r#"{"read": ["a"], "checks": [{"rule": " ", "words": ["make"]}]}"#,
                "names no rule",
            ),
            (
                r#"{"read": ["a"], "checks": [{"rule": "a:1", "words": []}]}"#,
                "has no words",
            ),
            (r#"{"read": ["a"], "checks": [], "skip": true}"#, "skip"),
            (
                r#"{"read": ["a"], "checks": [{"rule": "a:1", "words": ["make"], "directory": "../api"}]}"#,
                "from the top of the checkout down",
            ),
        ] {
            let error = Demanded::parse(list).expect_err(list);
            assert!(error.contains(why), "{error}");
        }
    }

    /// A run's record has `api` of each.
    #[test]
    fn every_spelling_of_a_directory_is_read_as_a_record_has_it() {
        for (written, read) in [
            ("api", "api"),
            ("api/", "api"),
            ("./api//v1/.", "api/v1"),
            (".", ""),
        ] {
            let list = serde_json::json!({"read": ["a"], "checks": [
                {"rule": "a:1", "words": ["make"], "directory": written},
            ]});
            let list = Demanded::parse(&list.to_string()).expect("a list");
            assert_eq!(list.checks[0].directory, read);
        }
    }

    /// `--once` and `owed` choose the same run.
    #[test]
    fn another_run_with_other_tools_hides_no_pass() {
        let with = |tools, verdict| {
            let subject = Some(subject(TREE, "", tools));
            done(ended("cargo test a", subject, verdict))
        };
        let launches = [
            launch(1, with("tools", Verdict::Passed)),
            launch(2, with("other", Verdict::Failed)),
        ];
        assert_eq!(told("cargo test a", &launches).1, 0);
        let asked = start("cargo test a", Some(here()));
        let (_, first) = earlier_pass(&asked, &launches).expect("the same run");
        assert_eq!(first, "/step/checks/1");
    }

    #[test]
    fn a_pass_with_files_of_another_base_is_missing_with_its_reason() {
        let based = |base: &str| Subject {
            base: Some(base.to_owned()),
            ..here()
        };
        let run = |subject| done(ended("make rust-check", subject, Verdict::NotApplicable));
        let demand = demanded("make rust-check");
        let ask = |state| owed(&demand, TREE, &[Ok(based("bbbb"))], &[launch(1, state)]);
        assert_eq!(ask(run(Some(based("bbbb")))).1, 0);
        let (text, exit) = ask(run(Some(based("aaaa"))));
        assert_eq!(exit, EXIT_MISSING);
        assert!(text.contains("another base"), "{text}");
        let untold = [Err("its tools can't be told".to_owned())];
        let (text, exit) = owed(&demand, TREE, &untold, &[]);
        assert_eq!(exit, EXIT_MISSING);
        assert!(text.contains("its tools can't be told"), "{text}");
    }

    #[test]
    fn a_word_stands_for_no_run_that_larch_knows_to_be_bad() {
        let mut record = ended("cargo test a", Some(here()), Verdict::Unverified);
        assert_eq!(may_be_vouched(&record), Ok(()));
        record.vouchable = false;
        assert!(may_be_vouched(&record).is_err());
        let launch = Launch {
            vouched: Some("fine".to_owned()),
            ..launch(1, done(record))
        };
        assert_eq!(told("cargo test a", &[launch]).1, EXIT_MISSING);
    }

    /// Whatever the order: `vouch` may write while a run goes on.
    #[test]
    fn a_run_by_hand_says_nothing_beside_one_that_larch_began() {
        let by_hand = || {
            let mut record = ended("cargo test a", Some(here()), Verdict::Unverified);
            record.start.by_hand = true;
            Launch {
                vouched: Some("fine".to_owned()),
                ..launch(9, done(record))
            }
        };
        let run = |verdict| launch(1, done(ended("cargo test a", Some(here()), verdict)));
        let exit = |launches: &[Launch]| told("cargo test a", launches).1;
        assert_eq!(exit(&[by_hand()]), EXIT_VOUCHED);
        assert_eq!(exit(&[run(Verdict::NotStarted), by_hand()]), EXIT_VOUCHED);
        for verdict in [Verdict::Failed, Verdict::TimedOut, Verdict::Lost] {
            assert_eq!(exit(&[run(verdict), by_hand()]), EXIT_MISSING);
            assert_eq!(exit(&[by_hand(), run(verdict)]), EXIT_MISSING);
        }
        // One whose `vouch` was cut short is written again.
        let mut cut = start("cargo test a", Some(here()));
        cut.by_hand = true;
        let cut = launch(1, CheckState::Unfinished(cut));
        assert_eq!(exit(&[cut, by_hand()]), EXIT_VOUCHED);
    }

    /// #10524: a check left to CI is shown as that and no pass, and stands only where no
    /// run told anything of the tree.
    #[test]
    fn a_check_left_to_ci_is_no_pass_and_hides_no_result() {
        let words = "make test";
        let left = || {
            let mut record = ended(words, Some(here()), Verdict::LeftToCi);
            record.left_to = Some("tests".to_owned());
            record.why = "the CI check `tests` judges it".to_owned();
            launch(2, done(record))
        };
        let run = |number, verdict| launch(number, done(ended(words, Some(here()), verdict)));
        let (text, exit) = told(words, &[left()]);
        assert_eq!(exit, EXIT_VOUCHED);
        let line = "left to CI make test: the CI check `tests` judges it";
        assert!(text.contains(line) && !text.contains("passed"), "{text}");
        for (verdict, stands) in [
            (Verdict::Passed, 0),
            (Verdict::Failed, EXIT_MISSING),
            (Verdict::TimedOut, EXIT_VOUCHED),
            (Verdict::Lost, EXIT_VOUCHED),
        ] {
            let asked = start(words, Some(here()));
            let may = may_be_left(&asked, &[run(1, verdict)]);
            assert_eq!(may, stands == EXIT_VOUCHED, "{verdict:?}");
            for launches in [[run(1, verdict), left()], [left(), run(3, verdict)]] {
                assert_eq!(told(words, &launches).1, stands, "{verdict:?}");
            }
        }
        // A run that a limit stopped, or one with other tools, wipes out no failure.
        let failed = || run(1, Verdict::Failed);
        for launches in [
            [failed(), run(2, Verdict::TimedOut), left()],
            [left(), failed(), run(3, Verdict::TimedOut)],
        ] {
            assert!(!may_be_left(&start(words, Some(here())), &launches));
            assert_eq!(told(words, &launches).1, EXIT_MISSING);
        }
        let mut newer = start(words, Some(here()));
        if let Some(subject) = &mut newer.subject {
            subject.tools = "newer".to_owned();
        }
        assert!(!may_be_left(&newer, &[failed()]));
        let old = ended(words, newer.subject, Verdict::Failed);
        let launches = [left(), launch(2, done(old)), run(3, Verdict::TimedOut)];
        assert_eq!(told(words, &launches).1, EXIT_MISSING);
        let asked = start(words, Some(here()));
        assert!(
            earlier_pass(&asked, &[left()]).is_none(),
            "`--once` looks again"
        );
        assert!(may_be_left(&asked, &[left()]));
        assert!(
            !may_be_left(&start(words, None), &[]),
            "a tree that no commit holds"
        );
    }
}
