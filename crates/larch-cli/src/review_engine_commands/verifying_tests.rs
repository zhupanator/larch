#[cfg(test)]
mod review_engine_verifying_tests {
    use super::super::{
        driving::Brought,
        grand::{Calls, Held, MAP, Question, Stand},
        grand_tests::review_engine_grand_tests::{
            Epic, Says, TREE, alone, brought, finds, nobody, positions, runs_on,
        },
        keeping_tests::review_engine_keeping_tests::ledger,
        records::{Read, Records},
        verifying::Merged,
    };
    use larch_core::{
        implement_epic::{
            epic_check::{Owed, Subject},
            epic_snapshot::map::Map,
            going_on::{self, Action, Repaired, Verified, check_place, late_place},
            grand_review::{Findings, New},
            repair_children::noted,
            table::{StateTable, Step, StepKind, StepState},
        },
        review_engine::{
            asking::REQUEST,
            call::{CallId, Duty},
            conversation::Ran,
            material::{Origin, PrChange},
            record::take,
            subject::{Place, Revision, Severity},
        },
    };
    use std::{
        collections::BTreeSet,
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        sync::Mutex,
    };

    const EPIC: &str = "a/app#1";
    const REPAIR: &str = "a/app!12";

    /// The one item that a request is about. That of a check names an earlier defect
    /// too.
    fn item_of(request: &str) -> &'static str {
        let own = ["C1-repairs-repairs-R1-B001", "closing-late-1-R1-B001"];
        let own = own.into_iter().find(|it| request.contains(it));
        own.unwrap_or("C1-R1-B001")
    }

    /// Everybody's position on the item of a request, with a repair of `way`.
    fn wanted(request: &str, way: &str) -> String {
        let id = item_of(request);
        let own = format!(
            "## {id}. repair blocking\nfailure: a loss\nrequired: refuse it\nproof: cut it\nevidence: code {TREE}/src/a.rs:1: it drops the tail\nrepair: way {way}\n"
        );
        positions(request, &own)
    }

    /// What a negotiator or the judge says of any claim.
    fn agrees(call: &CallId, stage: &Path) -> Brought {
        match call.duty {
            Duty::Search => finds(stage, true),
            Duty::Sort => brought(
                Ran::Answered,
                "B001 | KEEP | harm | src/a.rs:1 loses it".to_owned(),
            ),
            Duty::Position | Duty::Discuss => {
                let request = fs::read_to_string(stage.join(REQUEST)).expect("request");
                brought(Ran::Answered, wanted(&request, call.reviewer.as_str()))
            }
            Duty::Join | Duty::Check | Duty::Confirm => panic!("{call}"),
        }
    }

    /// The driver's answer to `question`.
    fn driver(question: &Question) -> String {
        let request = fs::read_to_string(&question.file).expect("request");
        if question.name != "choice" {
            return wanted(&request, "driver");
        }
        positions(&request, &format!("## {}. as 2\n", item_of(&request)))
    }

    /// A checker's answer: each repair as `done` says of its name, and `new` claims.
    fn checks(stage: &Path, done: impl Fn(&str) -> bool, new: bool) -> Brought {
        let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
        let form = brief
            .rsplit_once("<<<IMPLEMENT-EPIC-ANSWER")
            .expect("a form")
            .1;
        let mut answer = String::from("<<<IMPLEMENT-EPIC-ANSWER");
        for line in form.lines() {
            if line.starts_with("heads: ") {
                let _ = write!(answer, "\n{line}\n");
            }
            let name = line.strip_prefix("## ").and_then(|it| it.split_once(". "));
            if let Some((name, _)) = name.filter(|(name, _)| !name.starts_with("new")) {
                let word = if done(name) { "done" } else { "not done" };
                let _ = writeln!(answer, "## {name}. {word}: line 1 of {name}");
            }
        }
        if new {
            let _ = write!(
                answer,
                "## new 1. The lock stays\nat: {TREE}/src/a.rs:2\nA stop leaves the lock\nAssumption: none\nRepair: drop it\n"
            );
        }
        let _ = write!(answer, "new: {}\nIMPLEMENT-EPIC-ANSWER>>>", u8::from(new));
        brought(Ran::Answered, answer)
    }

    /// An epic whose first round confirmed one blocking defect.
    struct Cycle {
        epic: Epic,
        map: Map,
        root: PathBuf,
        steps: Vec<Step>,
    }

    impl Cycle {
        fn new() -> Self {
            let epic = Epic::mapped();
            for _ in 0..4 {
                match epic
                    .goes((&[], ledger()), &alone, &agrees)
                    .expect("a stand")
                {
                    Stand::Asked(all) => {
                        for one in all {
                            epic.answer(&one.name, &driver(&one)).expect("answered");
                        }
                    }
                    Stand::Done(result) => assert_eq!(result.new.blocking, 1),
                    Stand::Held(held) => panic!("{held:?}"),
                }
            }
            epic.launched();
            let root = epic.folder.path().join("reviews");
            let map = fs::read_to_string(epic.folder.path().join("cycle-1").join(MAP));
            let map = take(MAP, &map.expect("map"));
            let mut child = Step::new("s2", StepKind::Issue, Some("a/app#2"));
            child.note = noted("", &["a/app C1-R1-F1".parse().expect("a name")]);
            child.state = StepState::Done;
            Self {
                map: map.expect("a map"),
                root,
                steps: vec![child],
                epic,
            }
        }

        fn records(&self) -> Records<'_> {
            Records {
                folder: self.epic.folder.path(),
                root: &self.root,
                moves: &self.epic.moves,
                epic: &self.epic.snapshot.place.subject,
            }
        }

        fn revision(&self) -> Revision {
            self.epic.snapshot.revisions[0].revision()
        }

        fn subject(&self, place: Place) -> Subject {
            Subject {
                place,
                revisions: vec![self.revision()],
                repairs: vec![Repaired {
                    step: "s2".to_owned(),
                    prs: vec![REPAIR.to_owned()],
                    boundaries: Vec::new(),
                }],
                owed: vec![Owed {
                    finding: "a/app C1-R1-F1".parse().expect("a name"),
                    step: "s2".to_owned(),
                }],
                prs: Vec::new(),
            }
        }

        fn late(&self) -> Subject {
            Subject {
                repairs: Vec::new(),
                owed: Vec::new(),
                prs: vec!["a/app!13".to_owned()],
                ..self.subject(late_place(EPIC, 1))
            }
        }

        /// Run `act` with calls answered by `says`.
        fn with<T>(&self, says: &Says<'_>, act: impl FnOnce(&Merged<'_>, &Calls<'_>) -> T) -> T {
            let names = Mutex::new(Vec::new());
            let calls = Calls {
                runs_on: &runs_on,
                holds: &|_| Ok(true),
                ledger: ledger(),
                lost: &[],
                begin: &|batch| {
                    names.lock().expect("names").push(batch.len());
                    Ok(None)
                },
                launch: &|call, _, stage| Ok(says(call, stage)),
            };
            let revision = self.revision();
            let changes = [PrChange {
                reviewed: revision.clone(),
                now: revision,
                goes_on: true,
                pushes: Vec::new(),
                files: vec![(Origin::Own, "src/a.rs".to_owned())],
                own: "+two\n".to_owned(),
                target: String::new(),
                resolutions: String::new(),
            }];
            let trees = self.epic.folder.path().join("cycle-1/trees");
            act(
                &Merged {
                    records: &self.records(),
                    panel: &self.epic.panel,
                    snapshot: &self.epic.snapshot,
                    map: &self.map,
                    changes: &changes,
                    trees: &trees,
                },
                &calls,
            )
        }

        /// Verify to the end, with the driver's answers.
        fn verified(&self, says: &Says<'_>) -> Verified {
            let subject = self.subject(check_place(EPIC, 1));
            for _ in 0..4 {
                let stand = self.with(says, |merged, calls| {
                    let stand = merged.verify(&subject, calls, &|_| Ok(()));
                    if let Ok(Err(Stand::Asked(all))) = &stand {
                        for one in all {
                            let answer = driver(one);
                            let taken = merged.answer(&subject.place, &one.name, &answer);
                            taken.expect("answered");
                        }
                    }
                    stand
                });
                if let Ok(done) = stand.expect("a stand") {
                    return done;
                }
            }
            panic!("it never ends");
        }

        fn read(&self) -> Read {
            self.records().read().expect("the records")
        }

        fn course(&self, read: &Read) -> Vec<Action> {
            let review = going_on::Review {
                cycle: 1,
                rounds: &read.rounds,
                findings: &read.findings,
                verified: &read.verified,
                table: &StateTable {
                    steps: self.steps.clone(),
                    ..StateTable::default()
                },
                moved: &BTreeSet::new(),
                late: &[],
                late_checked: &read.late_checked,
                ended: None,
            };
            review.course().expect("a course").due
        }
    }

    /// Acceptance 7 and 8 of #9567. The peer sees that the repair falls short, the
    /// generic reviewer doesn't. What it raises anew is judged once, and changes
    /// nothing about the repair.
    #[test]
    fn a_failed_repair_stays_open_beside_a_new_defect() {
        let cycle = Cycle::new();
        let read = cycle.read();
        assert_eq!(cycle.course(&read), [Action::Verify { cycle: 1 }]);
        let sorted = Mutex::new(0);
        let says = |call: &CallId, stage: &Path| match call.duty {
            Duty::Check => {
                let is_peer = call.reviewer.as_str() == "epic-peer";
                let settled = fs::read_to_string(stage.join("settled.md")).expect("settled");
                assert!(settled.contains("## repair-1. blocking"), "{settled}");
                checks(stage, |name| !(is_peer && name == "repair-1"), is_peer)
            }
            duty => {
                *sorted.lock().expect("sorted") += usize::from(duty == Duty::Sort);
                agrees(call, stage)
            }
        };
        let done = cycle.verified(&says);
        assert_eq!(*sorted.lock().expect("sorted"), 1);
        let one = &done.conditions[0];
        assert_eq!((one.done, one.why.as_str()), (false, "line 1 of repair-1"));
        assert_eq!(done.repairs[0].boundaries.len(), 0);
        assert_eq!((done.new.critical, done.new.blocking), (0, 1));

        // Another session finds it all on record, and nobody is called again.
        assert_eq!(cycle.verified(&nobody), done);
        let read = cycle.read();
        assert_eq!((read.rounds.len(), read.verified.len()), (1, 1));
        let check: &Findings = &read.findings[1];
        let names: Vec<String> = (check.findings.iter())
            .map(|it| format!("{} {}", check.reference(it.number).name(), it.defect))
            .collect();
        assert_eq!(
            names,
            ["C1-V-F1 C1-repairs-repairs-R1-B001", "C1-V-F2 C1-R1-B001"]
        );
        assert_eq!(check.findings[1].severity, Severity::Blocking);
        assert_eq!(cycle.course(&read), [Action::Freeze { cycle: 2 }]);
    }

    /// Without a new claim nobody is asked but the two checkers. A boundary that one
    /// of them sees counts.
    #[test]
    fn a_boundary_that_a_checker_sees_counts() {
        let cycle = Cycle::new();
        let says = |call: &CallId, stage: &Path| {
            assert_eq!(call.duty, Duty::Check);
            let is_peer = call.reviewer.as_str() == "epic-peer";
            checks(stage, |name| is_peer || name != "boundary-1", false)
        };
        let done = cycle.verified(&says);
        assert!(done.conditions[0].done);
        assert_eq!(done.repairs[0].boundaries, ["line 1 of boundary-1"]);
        assert_eq!(done.new, New::default());
        // Something else can't be put in its place.
        let mut other = cycle.subject(check_place(EPIC, 1));
        other.repairs[0].prs.push("a/app!14".to_owned());
        let why = cycle.with(&nobody, |merged, calls| {
            merged.verify(&other, calls, &|_| Ok(()))
        });
        assert!(why.expect_err("another").contains("something else"));
    }

    /// Acceptance 10: what landed late has a check by the peer alone, on record.
    #[test]
    fn late_work_is_checked_by_the_peer() {
        let cycle = Cycle::new();
        let subject = cycle.late();
        let says = |call: &CallId, stage: &Path| match call.duty {
            Duty::Check => {
                assert_eq!(call.reviewer.as_str(), "epic-peer");
                let note = fs::read_to_string(stage.join("note.md")).expect("note");
                assert!(note.contains("a/app!13"), "{note}");
                checks(stage, |_| panic!("nothing to judge"), true)
            }
            _ => agrees(call, stage),
        };
        let mut done = None;
        for _ in 0..4 {
            let stand = cycle.with(&says, |merged, calls| {
                let stand = merged.late(&subject, calls, &|_| Ok(()));
                if let Ok(Err(Stand::Asked(all))) = &stand {
                    for one in all {
                        let taken = merged.answer(&subject.place, &one.name, &driver(one));
                        taken.expect("answered");
                    }
                }
                stand.expect("a stand")
            });
            done = stand.ok();
        }
        let done = done.expect("done");
        assert_eq!(done.prs, ["a/app!13"]);
        let harm = &done.harms[0];
        assert_eq!((harm.severity, harm.private), (Severity::Blocking, false));
        assert_eq!(harm.why, "a loss\nRequired: refuse it");
        assert_eq!(cycle.read().late_checked, [done]);
    }

    /// A caller that lets nothing begin starts neither checker.
    #[test]
    fn a_refused_check_starts_nobody() {
        let cycle = Cycle::new();
        let subject = cycle.subject(check_place(EPIC, 1));
        let stand = cycle.with(&nobody, |merged, calls| {
            let calls = Calls {
                begin: &|batch| {
                    assert_eq!(batch.len(), 2);
                    Ok(Some("the tripwire".to_owned()))
                },
                ..*calls
            };
            merged.verify(&subject, &calls, &|_| Ok(()))
        });
        let held = Held::Refused("the tripwire".to_owned());
        assert_eq!(stand, Ok(Err(Stand::Held(held))));
        assert_eq!(cycle.read().verified.len(), 0);
    }

    /// A defect whose repair held is back in the next cycle, in the same words and
    /// after the project got another name. Nobody judges it again, it adds nothing
    /// to the score, and it is to be repaired again.
    #[test]
    fn a_defect_that_is_back_is_a_finding_again() {
        let mut cycle = Cycle::new();
        let holds = |_: &CallId, stage: &Path| checks(stage, |_| true, false);
        assert!(cycle.verified(&holds).conditions[0].done);
        cycle.epic = cycle.epic.moved();
        let again = |_: &CallId, stage: &Path| {
            let found = finds(stage, true);
            brought(Ran::Answered, found.answer.replace(TREE, "b~app@main"))
        };
        let stand = cycle.epic.goes((&[], ledger()), &alone, &again);
        assert!(matches!(stand, Ok(Stand::Done(_))), "{stand:?}");
        assert_eq!(cycle.epic.launched(), ["epic-generic whole"]);

        let read = cycle.read();
        let last = read.rounds.last().expect("a round");
        assert_eq!((last.new, last.back.len()), (New::default(), 1));
        let findings = read.findings.last().expect("findings");
        assert_eq!(findings.findings.len(), 1);
        assert_eq!(findings.reference(1).to_string(), "b/app C2-R1-F1");
        assert_eq!(read.verified[0].repairs[0].prs, ["b/app!12"]);
    }
}
