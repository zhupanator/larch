//! Which earlier run of a check counts for a tree, and what is missing.

use super::*;

const TREE: &str = "1111";

fn subject(tree: &str, directory: &str, tools: &str) -> Subject {
    Subject {
        tree: tree.to_owned(),
        directory: directory.to_owned(),
        tools: tools.to_owned(),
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
        repeats: None,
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
    let changed = CheckRecord {
        held: false,
        ..ended("cargo test a", Some(here()), Verdict::Passed)
    };
    assert_eq!(counted(vec![done(changed)]), None);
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
        let (text, exit) = owed(
            &demanded("cargo test a"),
            TREE,
            "tools",
            &[launch(1, state)],
        );
        assert_eq!(exit, EXIT_MISSING, "{text}");
        assert!(text.contains("\nmissing cargo test a: "), "{text}");
        assert!(text.contains(why), "{verdict:?}: {text}");
        assert!(
            text.ends_with(" (/step/checks/1) [AGENTS.md:7]\n"),
            "{text}"
        );
    }
    let told = |words: &str, launches: &[Launch]| owed(&demanded(words), TREE, "tools", launches);
    let (text, exit) = told("cargo test a", &[]);
    assert_eq!(exit, EXIT_MISSING);
    assert!(
        text.contains("no run of it on this tree is on record"),
        "{text}"
    );
    let (text, exit) = told("npm test", &[]);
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
        owed(&demanded("make validate"), TREE, "tools", &[launch])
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
    let (text, exit) = owed(&none, TREE, "tools", &[]);
    assert_eq!(
        (exit, text.as_str()),
        (
            0,
            "demanded for the tree 1111, by AGENTS.md: no local check\n"
        )
    );
    for (list, why) in [
        (r#"{"checks": []}"#, "read"),
        (r#"{"read": [], "checks": []}"#, "names no file"),
        (
            r#"{"read": ["a"], "checks": [{"rule": " ", "words": ["make"]}]}"#,
            "names no rule",
        ),
        (
            r#"{"read": ["a"], "checks": [{"rule": "a:1", "words": []}]}"#,
            "has no words",
        ),
        (r#"{"read": ["a"], "checks": [], "skip": true}"#, "skip"),
    ] {
        let error = Demanded::parse(list).expect_err(list);
        assert!(error.contains(why), "{error}");
    }
}
