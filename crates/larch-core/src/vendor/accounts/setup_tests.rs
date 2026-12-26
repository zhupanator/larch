use super::*;
use crate::account_vendors;
use std::path::Path;

fn setup(interface: Interface, found: Vec<Found>) -> Setup {
    Setup {
        schema: SETUP_SCHEMA,
        id: "op".to_owned(),
        purpose: Purpose::Setup,
        interface,
        stage: Stage::Choose,
        document: String::new(),
        labels: OFFERED_LABELS.map(|(label, _)| label.to_owned()).into(),
        choice: BTreeMap::new(),
        found,
        logins: Vec::new(),
    }
}

fn found(vendor: &str, evidence: &str) -> Found {
    Found {
        vendor: vendor.to_owned(),
        home: PathBuf::from(format!("/u/.{vendor}")),
        evidence: evidence.to_owned(),
        label: None,
        settled: false,
    }
}

fn given(pairs: &[(&str, &[&str])]) -> Answers {
    pairs
        .iter()
        .map(|(id, answers)| {
            let answers = answers.iter().map(|answer| (*answer).to_owned()).collect();
            ((*id).to_owned(), answers)
        })
        .collect()
}

fn with_ground<T>(run: impl FnOnce(&Ground<'_>) -> T) -> T {
    run(&Ground {
        vendors: &account_vendors(),
        new_home: &|label, key| PathBuf::from(format!("/u/new/{label}/{key}")),
        authorized: &|_, _| None,
        inspect: &|_, directory| {
            Some((PathBuf::from(directory), format!("evidence of {directory}")))
        },
    })
}

const TWO_CLAUDE: &[(&str, &[&str])] = &[
    ("claude", &["private", "corporate"]),
    ("codex", &["corporate"]),
    ("cursor", &[]),
];

#[test]
fn a_mixed_choice_signs_in_only_what_is_missing() {
    with_ground(|ground| {
        let start = setup(
            Interface::Session,
            vec![found("claude", "me"), found("cursor", "me")],
        );
        let chosen = start.answer(&given(TWO_CLAUDE), ground).expect("chosen");
        assert_eq!(
            chosen.stage,
            Stage::Disclose,
            "before any identity is shown"
        );
        let here = chosen
            .answer(&given(&[("disclose", &[HERE])]), ground)
            .expect("here");
        assert_eq!(here.stage, Stage::Place { found: 0 });
        let placed = here
            .answer(&given(&[("place", &["private"])]), ground)
            .expect("placed");
        // No label chose Cursor, so its sign-in is not asked about.
        assert_eq!(placed.stage, Stage::Start);
        let Next::Ask { questions } = placed.next(ground, &|_, _| None) else {
            panic!("a question");
        };
        assert!(
            questions[0].text.contains("Kept as it is: Private Claude."),
            "{questions:?}"
        );
        assert!(
            questions[0].text.contains("Browser sign-ins: 2"),
            "{questions:?}"
        );

        let mut now = placed
            .answer(&given(&[("start", &[YES])]), ground)
            .expect("started");
        for (place, who) in [
            "1 of 2. Sign in to Corporate Claude",
            "2 of 2. Sign in to Corporate Codex",
        ]
        .into_iter()
        .zip(["work", "work"])
        {
            let Next::Login { instruction } = now.next(ground, &|_, _| None) else {
                panic!("a login");
            };
            assert!(instruction.starts_with(place), "{instruction}");
            assert!(instruction.contains("in the private browser window. Return here"));
            now = now.entered(who).expect("entered");
            now = now
                .answer(&given(&[("identity", &[YES])]), ground)
                .expect("confirmed");
        }
        assert_eq!(now.stage, Stage::Apply);
        assert!(!now.logins.iter().any(|login| login.vendor == "cursor"));
        assert_eq!(
            now.logins[0].home,
            Path::new("/u/.claude"),
            "adopted in place"
        );
    });
}

#[test]
fn a_rejected_or_cancelled_login_is_not_confirmed() {
    with_ground(|ground| {
        let start = setup(Interface::Terminal, Vec::new());
        let chosen = start
            .answer(&given(&[("claude", &["private"])]), ground)
            .expect("chosen");
        let entering = chosen
            .answer(&given(&[("start", &[YES])]), ground)
            .expect("started");
        let entered = entering.entered("someone").expect("entered");
        let again = entered
            .answer(&given(&[("identity", &[AGAIN])]), ground)
            .expect("again");
        assert_eq!(again, entering);
        let cancelled = entered
            .answer(&given(&[("identity", &[CANCEL])]), ground)
            .expect("cancel");
        assert_eq!(cancelled.stage, Stage::Cancelled);
        assert_eq!(cancelled.logins[0].state, LoginState::Pending);
        assert!(
            entering
                .answer(&given(&[("identity", &[YES])]), ground)
                .is_err()
        );
        assert_ne!(entered.revision(""), entering.revision(""));
        assert_ne!(entered.revision(""), entered.revision("changed"));
    });
}

#[test]
fn a_repair_and_a_second_label_keep_identities_apart() {
    let login = |label: &str, authorized: Option<&str>, state| Login {
        label: label.to_owned(),
        vendor: "codex".to_owned(),
        home: PathBuf::from(format!("/u/{label}")),
        enters: authorized.is_some(),
        authorized: authorized.map(str::to_owned),
        state,
    };
    let mut repair = setup(Interface::Session, Vec::new());
    repair.purpose = Purpose::Repair;
    repair.logins = vec![
        login("private", Some("me"), LoginState::Pending),
        login(
            "corporate",
            None,
            LoginState::Confirmed {
                evidence: "work".to_owned(),
            },
        ),
    ];
    repair.stage = Stage::Enter { login: 0 };
    assert_eq!(repair.entered("other"), Err(SetupFault::AnotherIdentity));
    assert!(repair.entered("me").is_ok());
    repair.logins[0].authorized = None;
    assert!(matches!(
        repair.entered("work"),
        Err(SetupFault::Duplicate { .. })
    ));
}

#[test]
fn refuses_what_is_no_answer() {
    with_ground(|ground| {
        let start = setup(Interface::Session, vec![found("codex", "me")]);
        let refuse =
            |answers: &[(&str, &[&str])]| start.answer(&given(answers), ground).unwrap_err();
        assert_eq!(refuse(&[]), SetupFault::Nothing);
        assert_eq!(refuse(&[("claude", &["other"])]), SetupFault::Answer);
        assert_eq!(refuse(&[("start", &[YES])]), SetupFault::Answer);
        assert!(matches!(
            refuse(&[("codex", &["private"])]),
            SetupFault::HostMissing { .. }
        ));
    });
}

#[test]
fn another_directory_is_asked_about_next() {
    with_ground(|ground| {
        let start = setup(Interface::Terminal, vec![found("claude", "me")]);
        let placing = start
            .answer(&given(&[("claude", &["private"])]), ground)
            .expect("chosen");
        let named = placing
            .answer(&given(&[("place", &["dir:/u/other"])]), ground)
            .expect("named");
        assert_eq!(named.stage, Stage::Place { found: 0 });
        let placed = named
            .answer(&given(&[("place", &["private"])]), ground)
            .expect("placed");
        assert_eq!(placed.stage, Stage::Start, "the label has its login");
        assert_eq!(placed.logins[0].home, Path::new("/u/other"));
    });
}

#[test]
fn a_repair_is_offered_and_discloses_before_it_shows_anyone() {
    let login = |vendor: &str| Login {
        label: "private".to_owned(),
        vendor: vendor.to_owned(),
        home: PathBuf::from("/u/one"),
        enters: true,
        authorized: Some("me".to_owned()),
        state: LoginState::Pending,
    };
    with_ground(|ground| {
        let offer = Setup::of_logins(
            "op".to_owned(),
            Interface::Session,
            String::new(),
            Purpose::Repair,
            vec![login("claude"), login("codex")],
            true,
        );
        assert!(
            offer
                .answer(&given(&[("repair", &["private/x"])]), ground)
                .is_err()
        );
        let none = offer.answer(&given(&[("repair", &[])]), ground);
        assert_eq!(none.expect("none").stage, Stage::Cancelled);
        let chosen = offer
            .answer(&given(&[("repair", &["private/codex"])]), ground)
            .expect("chosen");
        assert_eq!((chosen.stage, chosen.logins.len()), (Stage::Disclose, 1));
        let here = chosen
            .answer(&given(&[("disclose", &[HERE])]), ground)
            .expect("here");
        assert_eq!(here.stage, Stage::Start);
    });
}

#[test]
fn a_login_that_changed_after_its_confirmation_is_made_again() {
    let confirmed = Login {
        label: "private".to_owned(),
        vendor: "codex".to_owned(),
        home: PathBuf::from("/u/one"),
        enters: false,
        authorized: None,
        state: LoginState::Confirmed {
            evidence: "me".to_owned(),
        },
    };
    let mut apply = setup(Interface::Terminal, Vec::new());
    apply.logins = vec![confirmed];
    apply.stage = Stage::Apply;
    assert_eq!(apply.rechecked(&[Some("me".to_owned())]), apply);
    let again = apply.rechecked(&[Some("other".to_owned())]);
    assert_eq!(again.stage, Stage::Enter { login: 0 });
}
