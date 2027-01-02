#[cfg(test)]
pub mod review_engine_verifying_tests {
    use super::super::{
        driving::Brought,
        grand::{Calls, Held, MAP, Stand},
        grand_tests::review_engine_grand_tests::{
            Epic, Says, TREE, alone, brought, finds, leave, nobody, runs_on, verdict,
        },
        keeping_tests::review_engine_keeping_tests::ledger,
        records::{Read, Records},
        verifying::Merged,
    };
    use larch_core::{
        implement_epic::{
            epic_check::{Confirmed, Owed, Subject},
            epic_snapshot::{Carried, Handed, TreePath, map::Map},
            going_on::{self, Action, LateChecked, Repaired, Verified, check_place, late_place},
            grand_review::{Findings, New},
            repair_children::{Searched, noted},
            table::{StateTable, Step, StepKind, StepState},
        },
        review_engine::{
            call::{CallId, Duty},
            conversation::Ran,
            left::{Cause, Open},
            material::{Origin, PrChange},
            record::{take, write},
            repairs::Due,
            subject::{Commit, ItemId, Place, Revision, Severity},
        },
    };
    use larch_test_support::git;
    use std::{
        collections::{BTreeMap, BTreeSet},
        fmt::Write as _,
        fs,
        path::{Path, PathBuf},
        sync::Mutex,
    };

    const EPIC: &str = "a/app#1";
    const REPAIR: &str = "a/app!12";
    /// A new claim, its title and its text.
    pub const LOCK: &str = "The lock stays\nat: a~app@main/src/a.rs:2\nA stop leaves the lock\nAssumption: none\nRepair: drop it\n";
    /// The claim of the first round, in the same words.
    const LOST: &str = "it is lost\nat: a~app@main/src/a.rs:1\nSituation: a stop\nExpected: it is there\nActual: it is gone\nAssumption: none\nRepair: write it first\n";

    /// The claims that a brief asks a voice about.
    fn claims(stage: &Path) -> Vec<String> {
        let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
        let heads = brief.lines().filter_map(|line| line.strip_prefix("## B"));
        heads.map(|line| format!("B{}", &line[..3])).collect()
    }

    /// Both voices want every claim repaired.
    pub fn agrees(call: &CallId, stage: &Path) -> Brought {
        says_of_all(call, stage, "repair | moderate | src/a.rs:1 loses it")
    }

    /// A reviewer finds something, and the voices say `word` of each claim.
    fn says_of_all(call: &CallId, stage: &Path, word: &str) -> Brought {
        match call.duty {
            Duty::Search => finds(stage, true),
            Duty::Position => {
                let lines = claims(stage);
                let lines: Vec<_> = lines.iter().map(|it| format!("{it} | {word}")).collect();
                verdict(&lines.join("\n"))
            }
            Duty::Discuss | Duty::Check | Duty::Confirm => panic!("{call}"),
        }
    }

    /// A checker's answer: each repair as `done` says of its name, and the claim
    /// `new`, unless it is empty.
    pub fn checks(stage: &Path, done: impl Fn(&str) -> bool, new: &str) -> Brought {
        let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
        let form = brief
            .rsplit_once("<<<IMPLEMENT-EPIC-ANSWER")
            .expect("a form")
            .1;
        let mut is_done = true;
        let mut answer = String::from("<<<IMPLEMENT-EPIC-ANSWER");
        for line in form.lines() {
            if line.starts_with("heads: ") {
                let _ = write!(answer, "\n{line}\n");
            }
            let name = line.strip_prefix("## ").and_then(|it| it.split_once(". "));
            if let Some((name, _)) = name.filter(|(name, _)| !name.starts_with("new")) {
                let word = if done(name) { "done" } else { "not done" };
                let _ = writeln!(answer, "## {name}. {word}: line 1 of {name}");
                is_done = done(name);
            }
            if let Some((case, _)) = line.split_once(": <holds or fails>") {
                let word = if is_done { "holds" } else { "fails" };
                let _ = writeln!(answer, "{case}: {word}: line 1");
            }
        }
        let mut count = 0;
        if !new.is_empty() {
            count = 1 + new.matches("## new ").count();
            let _ = write!(answer, "## new 1. {new}");
        }
        let _ = write!(answer, "new: {count}\nIMPLEMENT-EPIC-ANSWER>>>");
        brought(Ran::Answered, answer)
    }

    /// An epic whose first round confirmed one blocking defect.
    struct Cycle {
        epic: Epic,
        map: Map,
        root: PathBuf,
        steps: Vec<Step>,
        /// The late PRs with the paths that each changed, where there are several.
        late: BTreeMap<String, BTreeSet<TreePath>>,
        /// What the reviews of what is checked left without a repair.
        leaves: Vec<Carried>,
    }

    impl Cycle {
        fn new() -> Self {
            Self::settled_by(&agrees)
        }

        fn settled_by(says: &Says<'_>) -> Self {
            let epic = Epic::mapped();
            let stand = epic.goes((&[], ledger()), &alone, says);
            let Ok(Stand::Done(result)) = stand else {
                panic!("{stand:?}");
            };
            assert_eq!(result.new.blocking, 1);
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
                late: BTreeMap::new(),
                leaves: Vec::new(),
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
                paths: BTreeMap::new(),
                place,
                revisions: vec![self.revision()],
                repairs: vec![Repaired {
                    step: "s2".to_owned(),
                    prs: vec![REPAIR.to_owned()],
                    boundaries: Vec::new(),
                    private: false,
                }],
                owed: vec![Owed {
                    finding: "a/app C1-R1-F1".parse().expect("a name"),
                    step: "s2".to_owned(),
                    disputed: None,
                }],
                prs: Vec::new(),
                left: Vec::new(),
                leaves: self.leaves.clone(),
                described: BTreeMap::from([(REPAIR.to_owned(), "# It holds\n".to_owned())]),
                kept: false,
                only_repairs: false,
            }
        }

        fn late(&self) -> Subject {
            Subject {
                repairs: Vec::new(),
                owed: Vec::new(),
                prs: if self.late.is_empty() {
                    vec!["a/app!13".to_owned()]
                } else {
                    self.late.keys().cloned().collect()
                },
                paths: self.late.clone(),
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
                files: ["src/a.rs", "db/b.rs"]
                    .map(|it| (Origin::Own, it.to_owned()))
                    .into(),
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
                    described: &self.subject(check_place(EPIC, 1)).described,
                },
                &calls,
            )
        }

        /// Verify to the end.
        fn verified(&self, says: &Says<'_>) -> Verified {
            let subject = self.subject(check_place(EPIC, 1));
            let stand = self.with(says, |merged, calls| merged.verify(&subject, calls));
            stand.expect("a stand").expect("the end")
        }

        /// Check the late work to the end.
        fn late_to_the_end(&self, says: &Says<'_>) -> LateChecked {
            let subject = self.late();
            let stand = self.with(says, |merged, calls| merged.late(&subject, calls));
            stand.expect("a stand").expect("the end")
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
                searched: &Searched::default(),
                late: &[],
                late_checked: &read.late_checked,
                ended: None,
            };
            review.course().expect("a course").due
        }
    }

    /// Behavior 6 of #10626: the check of a repair and the two voices have
    /// the rules above what the repair alone touched, and the text of its PR.
    #[test]
    fn a_check_reads_the_rules_where_the_repair_went() {
        let mut cycle = Cycle::new();
        let tree = cycle.epic.folder.path().join("cycle-1/trees").join(TREE);
        let name = "db/ARCHITECTURAL_GUIDELINES.md";
        fs::create_dir(tree.join("db")).expect("db");
        fs::write(tree.join(name), "### G-1: Say why\n").expect("a rule");
        git(&tree, &["add", "-A"]);
        git(&tree, &["commit", "-q", "-m", "x"]);
        let there = Commit::new(&git(&tree, &["rev-parse", "HEAD"])).expect("commit");
        let pinned = &mut cycle.epic.snapshot.revisions[0];
        (pinned.start, pinned.head) = (there.clone(), there);
        let duties = Mutex::new(BTreeSet::new());
        let says = |call: &CallId, stage: &Path| {
            duties
                .lock()
                .expect("duties")
                .insert(format!("{:?}", call.duty));
            let review = match call.duty {
                Duty::Position => stage.to_path_buf(),
                _ => stage.join("review"),
            };
            for (file, text) in [
                (format!("rules/{TREE}/{name}"), "### G-1: Say why\n"),
                ("epic/changes/a~app+12.md".to_owned(), "# It holds\n"),
            ] {
                let read = fs::read_to_string(review.join(&file));
                assert_eq!(read.expect("beside the brief"), text, "{call}: {file}");
            }
            if call.duty == Duty::Position {
                let repair = fs::read_to_string(stage.join("epic/repairs/own-1.patch"));
                assert_eq!(repair.expect("what the repairs changed"), "+two\n");
            }
            match call.duty {
                Duty::Check => checks(stage, |_| true, LOCK),
                _ => agrees(call, stage),
            }
        };
        cycle.verified(&says);
        let duties = duties.into_inner().expect("duties");
        for duty in ["Check", "Position"] {
            assert!(duties.contains(duty), "{duties:?}");
        }
    }

    /// #10655: the checkers and the voices of a check of repairs alone are told so by larch
    /// itself, whatever a PR says of its own. What an earlier larch froze is asked as then.
    #[test]
    fn a_check_of_repairs_alone_is_told_which_round_it_is() {
        for only in [false, true] {
            let cycle = Cycle::new();
            let mut subject = cycle.subject(check_place(EPIC, 2));
            subject.only_repairs = only;
            let frozen = write(&subject).expect("written");
            assert_eq!(frozen.contains("only_repairs"), only);
            assert!(!subject.note().contains("Which kind of round"));
            let duties = Mutex::new(BTreeSet::new());
            let says = |call: &CallId, stage: &Path| {
                let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
                let told = match call.duty {
                    Duty::Check => "## Which kind of round this is",
                    Duty::Position => "only repairs and what they changed",
                    _ => panic!("{call}"),
                };
                assert_eq!(brief.contains(told), only, "{call}: {brief}");
                duties.lock().expect("duties").insert(call.duty);
                if call.duty == Duty::Position {
                    return agrees(call, stage);
                }
                let due = fs::read_to_string(stage.join("settled.md")).expect("settled");
                assert_eq!(due.contains("exit criteria of the epic"), only, "{due}");
                let reach = if only { "\nchange: src/a.rs:2\n" } else { "\n" };
                checks(
                    stage,
                    |_| true,
                    &LOCK.replacen("\nA stop", &format!("{reach}A stop"), 1),
                )
            };
            let stand = cycle.with(&says, |merged, calls| merged.verify(&subject, calls));
            assert!(matches!(stand, Ok(Ok(_))), "{stand:?}");
            assert_eq!(duties.into_inner().expect("duties").len(), 2);
        }
    }

    /// Acceptance 7 and 8 of #9567. The peer sees that the repair falls short, the
    /// generic reviewer doesn't. What it raises anew is settled once, and changes
    /// nothing about the repair.
    #[test]
    fn a_failed_repair_stays_open_beside_a_new_defect() {
        let cycle = Cycle::new();
        let read = cycle.read();
        assert_eq!(cycle.course(&read), [Action::Verify { cycle: 1 }]);
        let settled = Mutex::new(0);
        let says = |call: &CallId, stage: &Path| match call.duty {
            Duty::Check => {
                let is_peer = call.reviewer.as_str() == "epic-peer";
                let due = fs::read_to_string(stage.join("settled.md")).expect("settled");
                assert!(due.contains("## repair-1. blocking"), "{due}");
                checks(
                    stage,
                    |name| !(is_peer && name == "repair-1"),
                    if is_peer { LOCK } else { "" },
                )
            }
            duty => {
                *settled.lock().expect("settled") += usize::from(duty == Duty::Position);
                agrees(call, stage)
            }
        };
        let done = cycle.verified(&says);
        assert_eq!(
            *settled.lock().expect("settled"),
            2,
            "one verdict of each voice"
        );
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

    /// What a checker saw of one case counts as its reason does: it is told on, and decides
    /// whether the defect is private.
    #[test]
    fn what_fails_of_a_case_is_told_with_the_repair() {
        for (shown, is_private) in [
            ("the second page is lost", false),
            ("it shows an attacker the credential", true),
        ] {
            let cycle = Cycle::new();
            let mut subject = cycle.subject(check_place(EPIC, 1));
            subject.only_repairs = true;
            let says = |call: &CallId, stage: &Path| {
                assert_eq!(call.duty, Duty::Check);
                let is_peer = call.reviewer.as_str() == "epic-peer";
                let mut told = checks(stage, |name| !(is_peer && name == "repair-1"), "");
                let fails = format!("case 2: fails: {shown}");
                told.answer = told.answer.replace("case 1: fails:", "case 1: holds:");
                told.answer = told.answer.replace("case 2: fails: line 1", &fails);
                told
            };
            let stand = cycle.with(&says, |merged, calls| merged.verify(&subject, calls));
            let done = stand.expect("a stand").expect("the end");
            let why = format!("line 1 of repair-1\ncase 2: fails: {shown}");
            assert_eq!(
                (done.conditions[0].done, &done.conditions[0].why),
                (false, &why)
            );
            let findings = cycle.read().findings;
            let last = findings.last().and_then(|it| it.findings.last());
            assert_eq!(last.expect("still open").private, is_private);
        }
    }

    /// Without a new claim nobody is asked but the two checkers. A boundary that one
    /// of them sees counts.
    #[test]
    fn a_boundary_that_a_checker_sees_counts() {
        let cycle = Cycle::new();
        let says = |call: &CallId, stage: &Path| {
            assert_eq!(call.duty, Duty::Check);
            let is_peer = call.reviewer.as_str() == "epic-peer";
            checks(stage, |name| is_peer || name != "boundary-1", "")
        };
        let done = cycle.verified(&says);
        assert!(done.conditions[0].done);
        assert_eq!(done.repairs[0].boundaries, ["line 1 of boundary-1"]);
        assert_eq!(done.new, New::default());
        // Something else can't be put in its place.
        let mut other = cycle.subject(check_place(EPIC, 1));
        other.repairs[0].prs.push("a/app!14".to_owned());
        let why = cycle.with(&nobody, |merged, calls| merged.verify(&other, calls));
        assert!(why.expect_err("another").contains("something else"));
    }

    /// Acceptance 10: what landed late has a check by the generic reviewer alone, on
    /// record.
    #[test]
    fn late_work_is_checked_by_the_generic_reviewer() {
        let mut cycle = Cycle::new();
        // No snapshot has what its review left.
        cycle.leaves = vec![leave("s3.leave.R1-B002", "An empty name passes")];
        let done = cycle.late_to_the_end(&|call, stage| match call.duty {
            Duty::Check => {
                assert_eq!(call.reviewer.as_str(), "epic-generic");
                let note = fs::read_to_string(stage.join("note.md")).expect("note");
                assert!(note.contains("a/app!13"), "{note}");
                assert!(note.contains("`review/epic/left.md`"), "{note}");
                let brief = fs::read_to_string(stage.join("brief.md")).expect("the brief");
                let again = brief
                    .split_once("\n## What to raise again\n")
                    .expect("it may")
                    .1;
                assert!(again.contains("unless you have new evidence"), "{again}");
                let left = stage.join("review/epic/left.md");
                let left = fs::read_to_string(left).expect("what was left");
                assert!(left.contains("src/a.rs:9 refuses it"), "{left}");
                checks(stage, |_| panic!("nothing to judge"), LOCK)
            }
            _ => agrees(call, stage),
        });
        assert_eq!(done.prs, ["a/app!13"]);
        let harm = &done.harms[0];
        assert_eq!((harm.severity, harm.private), (Severity::Blocking, false));
        assert!(
            harm.why
                .starts_with("The lock stays (a~app@main/src/a.rs:2)\nA stop leaves the lock")
        );
        assert!(harm.why.contains("\nRequired: None of this happens"));
        assert_eq!(cycle.read().late_checked, [done]);
    }

    /// A defect in a file of what is kept private is private too, whoever raises it.
    #[test]
    fn a_check_that_lands_on_a_private_item_is_private() {
        let mut cycle = Cycle::new();
        cycle.epic.snapshot.gathered.carried = vec![Carried {
            prs: Vec::new(),
            id: ItemId::new("kept-private.s1.F1").expect("an item"),
            step: Some("s1".to_owned()),
            demands: None,
            what: Handed::Open(Open {
                item: ItemId::new("s1.F1").expect("an item"),
                severity: Severity::Critical,
                why: "it is cut, as src/a.rs and src/b.rs show".to_owned(),
                changed: Vec::new(),
            }),
        }];
        let done = cycle.late_to_the_end(&|call, stage| match call.duty {
            Duty::Check => checks(stage, |_| true, LOCK),
            _ => agrees(call, stage),
        });
        assert!(done.harms[0].private);
    }

    /// So is one in the file of a private defect of an earlier round.
    #[test]
    fn a_check_that_lands_beside_a_private_defect_is_private() {
        let word = "repair | moderate | src/a.rs:1 shows an attacker the credential";
        let cycle = Cycle::settled_by(&|call, stage| says_of_all(call, stage, word));
        let done = cycle.late_to_the_end(&|call, stage| match call.duty {
            Duty::Check => checks(stage, |_| true, LOCK),
            _ => agrees(call, stage),
        });
        assert!(done.harms[0].private);
        // Also of an earlier focused check.
        let cycle = Cycle::new();
        cycle.late_to_the_end(&|call, stage| match call.duty {
            Duty::Check => checks(stage, |_| true, LOCK),
            _ => says_of_all(call, stage, word),
        });
        let next = Subject {
            place: late_place(EPIC, 2),
            ..cycle.late()
        };
        let door = LOCK.replace("leaves the lock", "shuts the door");
        let says = |call: &CallId, stage: &Path| match call.duty {
            Duty::Check => checks(stage, |_| true, &door),
            _ => agrees(call, stage),
        };
        let stand = cycle.with(&says, |merged, calls| merged.late(&next, calls));
        assert!(stand.expect("a stand").expect("the end").harms[0].private);
        let other = Cycle::new();
        let done = other.late_to_the_end(&|call, stage| match call.duty {
            Duty::Check => checks(stage, |_| true, LOCK),
            _ => agrees(call, stage),
        });
        assert!(!done.harms[0].private);
    }

    /// A late PR undoes a repair that held. Nobody judges the defect again, and it is
    /// serious under its first name.
    #[test]
    fn a_defect_that_late_work_brings_back_is_serious() {
        let cycle = Cycle::new();
        let holds = |_: &CallId, stage: &Path| checks(stage, |_| true, "");
        assert!(cycle.verified(&holds).conditions[0].done);
        let done = cycle.late_to_the_end(&|call, stage| {
            assert_eq!(call.duty, Duty::Check);
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            assert!(
                brief.contains("- it is lost, at a~app@main/src/a.rs:1"),
                "{brief}"
            );
            checks(stage, |_| true, LOST)
        });
        let [harm] = &done.harms[..] else {
            panic!("{done:?}")
        };
        assert_eq!(harm.defect.as_str(), "C1-R1-B001");
        assert_eq!((harm.severity, harm.private), (Severity::Blocking, false));
        assert!(
            harm.why
                .starts_with("it is lost (a~app@main/src/a.rs:1)\nSituation: a stop")
        );
        assert!(harm.why.contains("\nRequired: None of this happens"));
        assert_eq!(cycle.late_to_the_end(&nobody), done);
    }

    /// What a focused check found first is back too when a later one repeats it, with
    /// the condition that it was settled with. A check that goes on gives the same.
    #[test]
    fn a_defect_of_a_focused_check_that_is_back_is_serious() {
        let cycle = Cycle::new();
        let first = cycle.late_to_the_end(&|call, stage| match call.duty {
            Duty::Check => checks(stage, |_| true, LOCK),
            _ => agrees(call, stage),
        });
        let next = Subject {
            place: late_place(EPIC, 2),
            ..cycle.late()
        };
        let says = |call: &CallId, stage: &Path| {
            assert_eq!(call.duty, Duty::Check);
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            let again = "- The lock stays, at a~app@main/src/a.rs:2";
            assert!(brief.contains(again), "{brief}");
            checks(stage, |_| true, LOCK)
        };
        for says in [&says as &Says<'_>, &nobody] {
            let stand = cycle.with(says, |merged, calls| merged.late(&next, calls));
            let done = stand.expect("a stand").expect("the end");
            assert_eq!(done.harms, first.harms);
        }
        assert_eq!(first.harms.len(), 1);
    }

    /// Beside the repeat the checker raises the defect in other words, and that claim is
    /// turned down. The repeat counts all the same.
    #[test]
    fn a_claim_turned_down_hides_no_defect_that_is_back() {
        let cycle = Cycle::new();
        let holds = |_: &CallId, stage: &Path| checks(stage, |_| true, "");
        cycle.verified(&holds);
        let no = format!("leave | slight | {TREE}/src/a.rs:1 heals it");
        let done = cycle.late_to_the_end(&|call, stage| match call.duty {
            Duty::Check => checks(stage, |_| true, &format!("{LOST}## new 2. {LOCK}")),
            _ => says_of_all(call, stage, &no),
        });
        let harms: Vec<&str> = done.harms.iter().map(|it| it.defect.as_str()).collect();
        assert_eq!(harms, ["C1-R1-B001"]);
    }

    /// A new defect is of the one late PR that changed the file where it lies, and of
    /// nobody's where none or several did.
    #[test]
    fn a_late_defect_is_of_the_change_that_brought_it() {
        let says = |call: &CallId, stage: &Path| match call.duty {
            Duty::Check => checks(stage, |_| true, LOCK),
            _ => agrees(call, stage),
        };
        let [app, lib] = ["a/app!13", "a/lib!14"].map(str::to_owned);
        let (own, other) = ("a~app@main/src/a.rs", "a~app@main/src/a.rs.md");
        for (of_app, of_lib, expected) in [
            (own, other, vec![app.clone()]),
            (other, own, vec![lib.clone()]),
            (own, own, Vec::new()),
            (other, other, Vec::new()),
        ] {
            let path = |it: &str| [TreePath::new(it).expect("a path")].into();
            let mut cycle = Cycle::new();
            cycle.late = [(app.clone(), path(of_app)), (lib.clone(), path(of_lib))].into();
            let harms = cycle.late_to_the_end(&says).harms;
            assert_eq!(harms[0].prs, expected);
        }
        // A defect of both is of neither, whichever it names first. So is one in a file
        // whose name could be that of two.
        let both = ["a~app@main/src/a.rs", "a~lib@main/src/b.rs"];
        let [long, short] = ["a~app@main/docs/In, Out.md", "a~app@main/docs/In"];
        let [apart, single] = ["a~app@main/src/z.rs", "a~app@main/src/y.rs"];
        for (places, changed, expected) in [
            (format!("{}:1, `{}:2-3`", both[0], both[1]), both, &[][..]),
            (format!("{}:1, `{}:2-3`", both[1], both[0]), both, &[]),
            (format!("{}:12,{}:34", both[0], both[1]), both, &[]),
            (format!("{}:34,{}:12", both[1], both[0]), both, &[]),
            (format!("{long}:12"), [long, short], &[]),
            (
                format!("{long}:12"),
                [long, apart],
                std::slice::from_ref(&app),
            ),
            (
                format!("{short}:12"),
                [long, short],
                std::slice::from_ref(&lib),
            ),
            (format!("`{long}`:12"), [long, short], &[]),
            (
                format!("`{long}`:12"),
                [long, apart],
                std::slice::from_ref(&app),
            ),
            (format!("b{long}:12"), [long, apart], &[]),
            (
                format!("{apart}:1,  `{long}:12`"),
                [long, single],
                std::slice::from_ref(&app),
            ),
            (format!("{short}.md:12"), [short, apart], &[]),
            (format!("`{short}:80`:12"), [short, apart], &[]),
            (format!("{short}:80:12"), [short, apart], &[]),
            (
                format!("{short}:2-3, {long}:1"),
                [short, apart],
                std::slice::from_ref(&app),
            ),
            (format!("{apart}:1, {long}:12"), [long, short], &[]),
        ] {
            let found = Confirmed {
                defect: ItemId::new("late-1-R1-B001").expect("item"),
                known: false,
                private: false,
                title: "it is lost".to_owned(),
                due: Due {
                    cause: Cause::Item(ItemId::new("late-1-R1-B001").expect("item")),
                    severity: Severity::Blocking,
                    failure: "it is lost".to_owned(),
                    required: "it is there".to_owned(),
                    cases: Vec::new(),
                    proof: "read it".to_owned(),
                    evidence: Vec::new(),
                },
                older: false,
                at: vec![places],
            };
            let path = |it: &str| [TreePath::new(it).expect("a path")].into();
            let mut cycle = Cycle::new();
            cycle.late = [
                (app.clone(), path(changed[0])),
                (lib.clone(), path(changed[1])),
            ]
            .into();
            assert_eq!(cycle.late().late_harm(found).prs, expected);
        }
    }

    /// Both checks raise the same, and either can end while the other is stopped.
    /// Neither one notices.
    #[test]
    fn two_checks_side_by_side_go_on_as_they_began() {
        let says = |call: &CallId, stage: &Path| match call.duty {
            Duty::Check => checks(stage, |_| true, LOCK),
            _ => agrees(call, stage),
        };
        let stops = |call: &CallId, stage: &Path| match call.duty {
            Duty::Check => checks(stage, |_| true, LOCK),
            _ => brought(Ran::Stopped, String::new()),
        };
        for late_first in [true, false] {
            let cycle = Cycle::new();
            let verify = cycle.subject(check_place(EPIC, 1));
            let late = cycle.late();
            let stopped = cycle.with(&stops, |merged, calls| {
                if late_first {
                    merged.late(&late, calls).map(Result::err)
                } else {
                    merged.verify(&verify, calls).map(Result::err)
                }
            });
            assert_eq!(stopped, Ok(Some(Stand::Held(Held::Stopped))));
            assert_eq!(
                cycle.read().late_checked.len() + cycle.read().verified.len(),
                0
            );
            if late_first {
                assert_eq!(cycle.verified(&says).new.blocking, 1);
                assert_eq!(cycle.late_to_the_end(&says).harms.len(), 1);
            } else {
                assert_eq!(cycle.late_to_the_end(&says).harms.len(), 1);
                assert_eq!(cycle.verified(&says).new.blocking, 1);
            }
            cycle.verified(&nobody);
            cycle.late_to_the_end(&nobody);
        }
    }

    /// A checker rejects a repair, and says the same once more as a claim of its own.
    /// What that is settled as replaces nothing.
    #[test]
    fn a_claim_settled_as_the_failed_defect_changes_no_condition() {
        let cycle = Cycle::new();
        let done = cycle.verified(&|call, stage| match call.duty {
            Duty::Check => checks(stage, |name| name != "repair-1", LOCK),
            _ => verdict(&format!(
                "B001 | repair | moderate | {TREE}/src/a.rs:1 loses it\nB001 | KNOWN | C1-R1-B001 | the same lock"
            )),
        });
        assert!(!done.conditions[0].done);
        assert_eq!(done.new, New::default());
        let read = cycle.read();
        let [one] = &read.findings[1].findings[..] else {
            panic!("one repair")
        };
        assert_eq!(one.known_as().as_str(), "C1-R1-B001");
        let was = &read.findings[0].findings[0];
        let (one, was) = (one.told.as_ref(), was.told.as_ref());
        let (one, was) = (one.expect("told"), was.expect("told"));
        assert_eq!(
            (&one.due.required, &one.repair),
            (&was.due.required, &was.repair)
        );
        assert_eq!(cycle.course(&read), [Action::Freeze { cycle: 2 }]);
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
            merged.verify(&subject, &calls)
        });
        let held = Held::Refused("the tripwire".to_owned());
        assert_eq!(stand, Ok(Err(Stand::Held(held))));
        // It hasn't begun, so it still reads what finishes meanwhile.
        let began = cycle.records().dir(&subject.place).join("began.json");
        assert!(!began.exists());
        assert_eq!(cycle.read().verified.len(), 0);
    }

    /// A defect whose repair held is back in the next cycle, in the same words and
    /// after the project got another name. Nobody judges it again, it adds nothing
    /// to the score, and it is to be repaired again.
    #[test]
    fn a_defect_that_is_back_is_a_finding_again() {
        let mut cycle = Cycle::new();
        let holds = |_: &CallId, stage: &Path| checks(stage, |_| true, "");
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
