#[cfg(test)]
pub mod review_engine_grand_tests {
    use super::super::{
        discussing::EVIDENCE,
        driving::{Brought, Ledger, Out, written},
        grand::{
            Calls, Discovered, Discovering, Held, MAP, Question, Review, Stand, TO_JUDGE, material,
        },
        keeping::Keeper,
        keeping_tests::review_engine_keeping_tests::{ledger, ledger_of},
        searching::{Asked, Searched, search, together},
        sorting::Begin,
    };
    use larch_core::{
        implement_epic::{
            cost::prices::Billing,
            epic_snapshot::{
                Carried, Change, Child, Collected, Gathered, Handed, Pinned, Role, Snapshot,
                Source, Touched, TreePath, criteria,
                map::{Interface, Judged, Kind, Map, inventory},
                place, renamed,
            },
            forge::Comment,
            grand_result::{Count, GrandResult, owed},
        },
        review_engine::{
            asking::REQUEST,
            call::{CallId, Duty},
            claims::{Coverage, Examined},
            conversation::{ATTEMPTS, Launched, Ran, RunsOn, Spent},
            evidence::Findings,
            ledger::{Answer, At, Covered, Excluded, Kind as Why, Status},
            left::Gap,
            panel::{Panel, Reviewer},
            record::write,
            searching::{A_CLONE, Material, collect},
            subject::{
                Assignment, Commit, Digest, Evidence, EvidenceKind, ItemId, Obligation, Party,
                Revision, Unit,
            },
        },
    };
    use larch_test_support::{RunFolder, git};
    use std::{
        collections::BTreeMap,
        fs,
        path::{Path, PathBuf},
        sync::{Condvar, Mutex},
        time::Duration,
    };

    const EPIC: &str = "a/app#1";
    pub(in super::super) const TREE: &str = "a~app@main";
    /// The tree once the project has another name.
    const NEW: &str = "b~app@main";

    pub(in super::super) fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    pub(in super::super) fn assignment(name: &str) -> Assignment {
        Assignment::new(name).expect("assignment")
    }

    pub fn brought(ran: Ran, answer: String) -> Brought {
        Brought {
            ran,
            answer,
            session: Some("s".to_owned()),
            spent: Spent {
                whole: true,
                ..Spent::default()
            },
        }
    }

    /// The answer to a request of the discussion.
    pub fn positions(request: &str, items: &str) -> String {
        let binding = request.lines().next().expect("binding");
        format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{items}\nIMPLEMENT-EPIC-ANSWER>>>\n")
    }

    /// What the judge says of the one claim.
    pub type Judge = fn() -> Brought;

    /// The judge keeps the one claim.
    /// The judge keeps the one claim.
    pub fn kept() -> Brought {
        sorted("B001 | KEEP | harm | src/a.rs:1 loses it")
    }

    /// The judge's answer.
    pub fn sorted(line: &str) -> Brought {
        brought(Ran::Answered, line.to_owned())
    }

    pub fn wants(way: &str) -> String {
        format!(
            "## C1-R1-B001. repair critical\nfailure: a loss\nrequired: refuse it\nproof: cut it\nevidence: code {TREE}/src/a.rs:1: it drops the tail\nrepair: way {way}\n"
        )
    }

    pub(in super::super) type Says<'a> = dyn Fn(&CallId, &Path) -> Brought + Sync + 'a;

    /// An epic with one child landed, frozen in a folder, and no session.
    pub(in super::super) struct Epic {
        pub(in super::super) folder: RunFolder,
        pub(in super::super) snapshot: Snapshot,
        pub(in super::super) id: Digest,
        pub(in super::super) unit: Unit,
        pub(in super::super) panel: Panel,
        /// Each call that was launched: who and at what.
        launched: Mutex<Vec<String>>,
        /// The batches that were let begin, by their sizes.
        batches: Mutex<Vec<usize>>,
        told: Mutex<Vec<Question>>,
        /// The epic's changes of name.
        pub(in super::super) moves: Vec<(String, String)>,
    }

    impl Epic {
        pub(in super::super) fn new() -> Self {
            let folder = RunFolder::new();
            let (snapshot, id) = frozen(folder.path());
            Self {
                folder,
                snapshot,
                id,
                unit: Unit::Epic { cycle: 1 },
                panel: Panel::shipped().expect("panel"),
                launched: Mutex::default(),
                batches: Mutex::default(),
                told: Mutex::default(),
                moves: Vec::new(),
            }
        }

        /// The next cycle, once the project got the name `b/app`.
        pub(in super::super) fn moved(mut self) -> Self {
            self.moves = vec![("a/app".to_owned(), "b/app".to_owned())];
            let mut next = renamed(&self.snapshot, &self.moves).expect("renamed");
            next.place.unit = Unit::Epic { cycle: 2 };
            let of = |cycle: u8| self.folder.path().join(format!("cycle-{cycle}"));
            fs::create_dir_all(of(2).join("trees")).expect("trees");
            fs::rename(
                of(1).join("trees").join(TREE),
                of(2).join("trees").join(NEW),
            )
            .expect("the tree");
            self.id = Digest::of(&write(&next).expect("snapshot"));
            let open = serde_json::to_string(&Judged::open(&next, &self.id)).expect("questions");
            fs::write(of(2).join(TO_JUDGE), open).expect("questions");
            (self.snapshot, self.unit) = (next, Unit::Epic { cycle: 2 });
            let judged = self.judged(Status::Satisfied);
            let judged = judged.replace(TREE, NEW).replace("a/app", "b/app");
            self.answer("map", &judged).expect("the map");
            self
        }

        pub(in super::super) fn with<T>(&self, act: impl FnOnce(&Review<'_>) -> T) -> T {
            let root = self.folder.path().join("reviews");
            let cycle = format!("cycle-{}", self.snapshot.cycle());
            act(&Review {
                folder: self.folder.path(),
                trees: &self.folder.path().join(cycle).join("trees"),
                snapshot: &self.snapshot,
                id: &self.id,
                round: 1,
                keeper: &Keeper {
                    root: &root,
                    subject: &self.snapshot.place.subject,
                    unit: &self.unit,
                },
                panel: &self.panel,
                moves: &self.moves,
            })
        }

        /// The map that the driver judges, each obligation being `status`.
        pub(in super::super) fn judged(&self, status: Status) -> String {
            judged(&self.snapshot, &self.id, status)
        }

        pub(in super::super) fn mapped() -> Self {
            let epic = Self::new();
            let judged = epic.judged(Status::Satisfied);
            epic.answer("map", &judged).expect("the map");
            epic
        }

        pub(in super::super) fn answer(&self, name: &str, answer: &str) -> Result<(), String> {
            self.with(|review| review.answer(name, answer))
        }

        fn result(&self) -> Result<Option<GrandResult>, String> {
            self.with(|review: &Review<'_>| review.result())
        }

        /// Go on with `says` for each call, by a ledger that `admits` them.
        pub(in super::super) fn goes(
            &self,
            (lost, ledger): (&[Launched], Ledger<'_>),
            discover: &dyn Fn(&Discovering<'_>) -> Result<Discovered, String>,
            says: &Says<'_>,
        ) -> Result<Stand, String> {
            let calls = Calls {
                runs_on: &runs_on,
                holds: &|_| Ok(true),
                ledger,
                lost,
                begin: &|batch| {
                    self.batches.lock().expect("batches").push(batch.len());
                    Ok(None)
                },
                launch: &|call, _, stage| {
                    let name = format!("{} {}", call.reviewer, call.assignment);
                    self.launched.lock().expect("launched").push(name);
                    Ok(says(call, stage))
                },
            };
            let tell = |all: &[Question]| {
                self.told.lock().expect("told").extend(all.to_vec());
                Ok(())
            };
            self.with(|review| review.go_on(&calls, discover, &tell))
        }

        pub(in super::super) fn launched(&self) -> Vec<String> {
            let mut all = std::mem::take(&mut *self.launched.lock().expect("launched"));
            all.sort();
            all
        }
    }

    /// Freeze cycle 1 of the epic in `folder`: its tree and its open questions.
    pub fn frozen(folder: &Path) -> (Snapshot, Digest) {
        let tree = folder.join("cycle-1/trees").join(TREE);
        fs::create_dir_all(tree.join("src")).expect("tree");
        git(&tree, &["init", "-q", "-b", "main"]);
        let commit = |text: &str| {
            fs::write(tree.join("src/a.rs"), text).expect("file");
            git(&tree, &["add", "-A"]);
            git(&tree, &["commit", "-q", "-m", "x"]);
            Commit::new(&git(&tree, &["rev-parse", "HEAD"])).expect("commit")
        };
        let (start, head) = (commit("one\n"), commit("two\n"));
        let snapshot = snapshot(start, head);
        let id = Digest::of(&write(&snapshot).expect("snapshot"));
        let open = serde_json::to_string(&Judged::open(&snapshot, &id)).expect("questions");
        fs::write(folder.join("cycle-1").join(TO_JUDGE), open).expect("questions");
        (snapshot, id)
    }

    /// The map of `snapshot` that a driver judges, each obligation being `status`.
    pub fn judged(snapshot: &Snapshot, id: &Digest, status: Status) -> String {
        let pinned = &snapshot.revisions[0];
        let source = format!("{}/src/a.rs", pinned.tree());
        let mut judged = Judged::open(snapshot, id);
        let ledger = &mut judged.ledger;
        for entry in &mut ledger.obligations {
            entry.status = status;
            entry.read_at = Answer::Found(vec![At {
                project: pinned.project.clone(),
                revision: pinned.head.to_string(),
            }]);
            if status == Status::Blocked {
                "nobody could look".clone_into(&mut entry.reason);
                continue;
            }
            entry.code_evidence = Answer::Found(vec![format!("{source}:1")]);
            entry.test_evidence = entry.code_evidence.clone();
            entry.reason = if status == Status::Gap {
                "half of it is missing".to_owned()
            } else {
                String::new()
            };
        }
        for item in inventory(snapshot, id.as_str()).items() {
            if !ledger.coverage.iter().any(|it| it.items == item.id) {
                ledger.coverage.push(Covered {
                    items: item.id.clone(),
                    obligations: Vec::new(),
                    excluded: Some(Excluded {
                        kind: Why::Context,
                        reason: "it explains".to_owned(),
                    }),
                });
            }
        }
        let at = || Answer::Found(vec![TreePath::new(&source).expect("path")]);
        judged.interfaces = Answer::Found(vec![Interface {
            name: "run".to_owned(),
            kind: Kind::Command,
            producers: at(),
            consumers: at(),
            said: Vec::new(),
        }]);
        serde_json::to_string(&judged).expect("judged")
    }

    /// Take `review` on with a panel of the generic reviewer alone, which finds
    /// something in a round that has a `judge` for it, and note each call in `launched`.
    pub fn a_round(
        review: &Review<'_>,
        (begin, lost): (&Begin<'_>, &[Launched]),
        tell: &dyn Fn(&[Question]) -> Result<(), String>,
        (launched, judge): (&Mutex<Vec<String>>, Option<Judge>),
    ) -> Result<Stand, String> {
        a_round_by(review, ("run-1", begin, lost), tell, &|call, stage| {
            launched.lock().expect("launched").push(call.to_string());
            plays(call, stage, judge)
        })
    }

    /// The same, whose calls are answered by `says`.
    pub fn a_round_by(
        review: &Review<'_>,
        (run, begin, lost): (&str, &Begin<'_>, &[Launched]),
        tell: &dyn Fn(&[Question]) -> Result<(), String>,
        says: &(dyn Fn(&CallId, &Path) -> Brought + Sync),
    ) -> Result<Stand, String> {
        let calls = Calls {
            runs_on: &runs_on,
            holds: &|_| Ok(true),
            ledger: ledger_of(run),
            lost,
            begin,
            launch: &|call, _, stage| Ok(says(call, stage)),
        };
        review.go_on(&calls, &alone, tell)
    }

    /// What a reviewer of [`a_round`] answers to `call`.
    pub fn plays(call: &CallId, stage: &Path, judge: Option<Judge>) -> Brought {
        match call.duty {
            Duty::Search => finds(stage, judge.is_some()),
            Duty::Sort => judge.expect("a claim")(),
            _ => {
                let request = fs::read_to_string(stage.join(REQUEST)).expect("request");
                let own = positions(&request, &wants(call.reviewer.as_str()));
                brought(Ran::Answered, own)
            }
        }
    }

    fn snapshot(start: Commit, head: Commit) -> Snapshot {
        let source = |role, name: &str, body: &str| {
            Source::new(role, name, "https://forge.test/1", "Title", body.to_owned())
        };
        let gathered = Gathered {
            sources: vec![
                source(Role::Epic, EPIC, "## Exit\n\n1. All of it.\n"),
                source(Role::Child, "a/app#2", "## Acceptance\n\n1. One.\n"),
            ],
            children: vec![Child {
                name: "a/app#2".to_owned(),
                steps: vec!["s1".to_owned()],
            }],
            changes: vec![Change {
                pr: "a/app#11".to_owned(),
                child: "a/app#2".to_owned(),
                step: "s1".to_owned(),
                tree: TREE.to_owned(),
                before: Some(start.clone()),
                last: Some(head.clone()),
                identity: None,
                sure: "attributed".to_owned(),
                standing: "stands".to_owned(),
                within: None,
                text: Digest::of("the PR"),
                description: String::new(),
                said: Vec::new(),
                paths: vec![Touched {
                    path: TreePath::new(&format!("{TREE}/src/a.rs")).expect("path"),
                    lines: 2,
                }],
            }],
            carried: Vec::new(),
        };
        Snapshot {
            place: place(EPIC, 1),
            forge: "github".to_owned(),
            host: "github.com".to_owned(),
            revisions: vec![Pinned {
                project: "a/app".to_owned(),
                branch: "main".to_owned(),
                start,
                head,
            }],
            criteria: criteria(&gathered.sources),
            collected: Collected {
                children: 1,
                named: 0,
            },
            gathered,
            earlier: Vec::new(),
            left_out: Vec::new(),
            later: Vec::new(),
            told: Vec::new(),
            touches: Vec::new(),
            closed: Vec::new(),
            missing: Vec::new(),
        }
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "it stands in for a probe that can fail"
    )]
    pub fn runs_on(one: &Reviewer) -> Result<RunsOn, Out> {
        Ok(RunsOn {
            setup: one.setup.clone(),
            account: "own".to_owned(),
            billing: Billing::Metered,
        })
    }

    /// A panel of `finders`, whose generic reviewer examines what `examined`
    /// lets pass.
    fn searches(
        given: &Discovering<'_>,
        finders: &[(Party, Assignment)],
        examined: &dyn Fn(&Obligation) -> bool,
    ) -> Result<Discovered, String> {
        let id = Digest::of(&write(given.snapshot).expect("snapshot"));
        assert!(given.dir.is_dir() && given.map.snapshot == id);
        let revisions: Vec<Revision> = given
            .snapshot
            .revisions
            .iter()
            .map(Pinned::revision)
            .collect();
        let batch: Vec<CallId> = finders
            .iter()
            .map(|(finder, own)| CallId {
                place: given.place.clone(),
                reviewer: finder.clone(),
                stands_for: None,
                assignment: own.clone(),
                duty: Duty::Search,
                part: 1,
                attempt: 1,
            })
            .collect();
        if let Some(why) = (given.calls.begin)(&batch)? {
            return Ok(Discovered::Held(Held::Refused(why)));
        }
        let asked = Asked {
            demands: None,
            attempts: [ATTEMPTS; 2],
            begin: None,
            keeper: given.keeper,
            place: given.place,
            finders,
            division: None,
            material: &Material {
                scope: given.scope,
                files: given.material,
                rules: &[],
                rule_lists: "",
                revisions: &revisions,
                holds: A_CLONE,
                owes: &[],
            },
            panel: given.panel,
            runs_on: given.calls.runs_on,
            takes_part: &[],
            holds: given.calls.holds,
            ledger: given.calls.ledger,
            lost: given.calls.lost,
        };
        let answers: Vec<Findings> = match together(search(&asked, given.calls.launch))? {
            Searched::Done { answers, .. } => answers,
            Searched::Uncertain(open) => return Ok(Discovered::Held(Held::Uncertain(open))),
            Searched::NoReviewer(missed) => {
                return Ok(Discovered::Held(Held::NoReviewer(missed)));
            }
            Searched::NotLaunched(why) => return Ok(Discovered::Held(Held::NotLaunched(why))),
            other => panic!("{other:?}"),
        };
        let coverage = owed(given.map).into_iter().filter(|it| examined(it));
        let coverage = coverage.map(|what| Coverage {
            what,
            reviewer: party("epic-generic"),
            assignment: assignment("whole"),
            result: Examined::Yes {
                evidence: vec![Evidence {
                    kind: EvidenceKind::Code,
                    reference: format!("{TREE}/src/a.rs:1"),
                    shows: "it is there".to_owned(),
                }],
            },
        });
        let found = collect(
            (given.place, &revisions),
            &answers,
            coverage.collect(),
            given.earlier,
        )?;
        Ok(Discovered::Searched(Box::new(found)))
    }

    /// The answer of a finder, with one finding or none.
    pub(in super::super) fn finds(stage: &Path, one: bool) -> Brought {
        let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
        let heads = brief
            .lines()
            .find_map(|line| line.trim().strip_prefix("heads: "))
            .expect("the heads");
        let body = if one {
            "### 1. it is lost\nat: a~app@main/src/a.rs:1\nSituation: a stop\nExpected: it is there\nActual: it is gone\nAssumption: none\nRepair: write it first\n"
        } else {
            "result: none\n"
        };
        let answer = format!(
            "<<<IMPLEMENT-EPIC-ANSWER\nheads: {heads}\n{body}read: src/a.rs\nfindings: {}\nIMPLEMENT-EPIC-ANSWER>>>",
            u8::from(one)
        );
        brought(Ran::Answered, answer)
    }

    pub(in super::super) fn nobody(call: &CallId, _: &Path) -> Brought {
        panic!("{call}")
    }

    fn asked(stand: &Stand) -> (&str, &PathBuf) {
        match stand {
            Stand::Asked(all) if all.len() == 1 => (&all[0].name, &all[0].file),
            other => panic!("one question: {other:?}"),
        }
    }

    /// The panel, once the driver has told it who looks at the shell.
    fn panel_that_asks(given: &Discovering<'_>) -> Result<Discovered, String> {
        assert!(given.trees.join(TREE).is_dir() && given.earlier.is_empty());
        let Some(answer) = (given.ask)("shell", "Who looks at the shell?")? else {
            return Ok(Discovered::Asked);
        };
        assert_eq!(answer, "epic-tests");
        searches(
            given,
            &[(party("epic-generic"), assignment("whole"))],
            &|_| true,
        )
    }

    /// What each reviewer says in the round: one claim, kept, and a repair that
    /// the generic reviewer and its peer want otherwise. These two are out at
    /// the same time.
    fn a_whole_round(
        (begun, more): (&Mutex<usize>, &Condvar),
        call: &CallId,
        stage: &Path,
    ) -> Brought {
        match call.duty {
            Duty::Search => finds(stage, true),
            Duty::Sort => kept(),
            Duty::Position | Duty::Discuss => {
                *begun.lock().expect("begun") += 1;
                more.notify_all();
                let due = if call.duty == Duty::Position { 2 } else { 4 };
                let limit = Duration::from_secs(30);
                let all =
                    more.wait_timeout_while(begun.lock().expect("begun"), limit, |it| *it < due);
                assert!(all.is_ok_and(|(all, _)| *all >= due), "not at once");
                let request = fs::read_to_string(stage.join(REQUEST)).expect("request");
                brought(
                    Ran::Answered,
                    positions(&request, &wants(call.reviewer.as_str())),
                )
            }
            Duty::Join | Duty::Check | Duty::Confirm => panic!("{call}"),
        }
    }

    /// Acceptance 1, 2, 4 and 6 of #9563 on the engine's side: a round from the
    /// open map to its result, without a session. The driver gives judgments
    /// alone, and the result comes from the records.
    #[test]
    fn the_driver_judges_and_the_engine_does_the_rest() {
        let epic = Epic::new();
        let own = || (&[][..], ledger());
        let unasked = |_: &Discovering<'_>| panic!("no map yet");
        let stand = epic.goes(own(), &unasked, &nobody).expect("a stand");
        assert_eq!(asked(&stand).0, "map");
        let open = fs::read_to_string(asked(&stand).1).expect("questions");
        assert!(epic.answer("map", &open).is_err(), "open questions");
        // Whatever a judgment holds, its refusal is one short line.
        let twice = format!("\\u001b[2J{}", "x".repeat(9_000));
        let twice = open.replacen('{', &format!("{{\"{twice}\":1,\"{twice}\":1,"), 1);
        let why = epic
            .answer("map", &twice)
            .expect_err("a key is there twice");
        assert!(why.len() < 1_500 && !why.contains('\u{1b}'), "{why}");
        let blocked = epic.answer("map", &epic.judged(Status::Blocked));
        let why = blocked.expect_err("incomplete");
        assert!(why.contains("not examined: "), "{why}");
        epic.answer("map", &epic.judged(Status::Satisfied))
            .expect("judged");
        epic.answer("map", &epic.judged(Status::Satisfied))
            .expect("the same again");
        assert!(epic.answer("map", &epic.judged(Status::Gap)).is_err());

        let stand = epic.goes(own(), &panel_that_asks, &nobody);
        assert_eq!(asked(&stand.expect("a stand")).0, "panel-shell");
        for name in [
            "panel-other",
            "panel-../x",
            "choice",
            "words",
            "positions-1",
        ] {
            assert!(epic.answer(name, "x").is_err(), "{name}");
        }
        assert!(epic.answer("panel-shell", " ").is_err());
        epic.answer("panel-shell", "epic-tests").expect("answered");

        let (begun, more) = (Mutex::new(0), Condvar::new());
        let says = |call: &CallId, stage: &Path| a_whole_round((&begun, &more), call, stage);
        for exchange in 1..=2 {
            let stand = epic.goes(own(), &panel_that_asks, &says).expect("a stand");
            let (name, file) = asked(&stand);
            assert_eq!(name, format!("positions-{exchange}"));
            // It heard of the question before anyone was called.
            let told = epic.told.lock().expect("told").clone();
            assert_eq!(Stand::Asked(told[told.len() - 1..].to_vec()), stand);
            let request = fs::read_to_string(file).expect("request");
            let answer = positions(&request, &wants("driver"));
            epic.answer(name, &answer).expect("a position");
        }
        // The search, the judge, and both negotiators at once in each exchange.
        assert_eq!(*epic.batches.lock().expect("batches"), [1, 1, 2, 2]);
        assert_eq!(epic.launched().len(), 6);

        let stand = epic
            .goes(own(), &panel_that_asks, &nobody)
            .expect("a stand");
        assert_eq!(asked(&stand).0, "choice");
        assert_eq!(epic.result(), Ok(None));
        let request = fs::read_to_string(asked(&stand).1).expect("request");
        let choice = positions(&request, "## C1-R1-B001. as 2\n");
        epic.answer("choice", &choice).expect("chosen");
        let stand = epic.goes(own(), &panel_that_asks, &nobody);
        let Ok(Stand::Done(result)) = stand else {
            panic!("{stand:?}");
        };
        let one = Count {
            critical: 1,
            blocking: 0,
        };
        assert_eq!((result.confirmed, result.new), (one, one));
        assert_eq!((result.owed, result.examined, result.gaps), (3, 3, 0));
        assert_eq!(result.snapshot, epic.id);
        assert_eq!(result.findings[0].to_string(), "a/app C1-R1-F1");
        assert_eq!(epic.result(), Ok(Some(*result)));

        // Another count than the records give is refused, whoever wrote it.
        let file = epic.folder.path().join("cycle-1/round-1/result.json");
        let text = fs::read_to_string(&file).expect("the result");
        let fewer = text.replace("\"critical\": 1", "\"critical\": 0");
        let fewer = fewer.replace("\"critical\":1", "\"critical\":0");
        assert_ne!(fewer, text);
        fs::write(&file, fewer).expect("changed");
        assert!(epic.result().is_err());
        assert!(epic.goes(own(), &panel_that_asks, &nobody).is_err());
    }

    /// Acceptance 6: what nobody examined holds the round before the judge.
    #[test]
    fn an_unexamined_interface_holds_the_round() {
        let epic = Epic::mapped();
        let panel = |given: &Discovering<'_>| {
            let finders = [(party("epic-generic"), assignment("whole"))];
            let not = Obligation::Interface("run".to_owned());
            searches(given, &finders, &|what| *what != not)
        };
        let finding = |_: &CallId, stage: &Path| finds(stage, true);
        let says: [&Says<'_>; 2] = [&finding, &nobody];
        for says in says {
            let stand = epic.goes((&[], ledger()), &panel, says);
            let Ok(Stand::Held(Held::Incomplete(gaps))) = stand else {
                panic!("{stand:?}");
            };
            assert_eq!(
                gaps[0].what,
                Some(Obligation::Interface("run".to_owned())),
                "{gaps:?}"
            );
        }
        assert_eq!(epic.launched(), ["epic-generic whole"]);
    }

    /// Acceptance 2: a stop with two answers saved, one call outstanding and four
    /// not started. The next one repeats no answered call and names the one that
    /// nobody knows of.
    #[test]
    fn a_stopped_batch_goes_on_where_it_was() {
        let epic = Epic::mapped();
        let finders: Vec<(Party, Assignment)> = [
            ("epic-generic", "whole"),
            ("epic-generic", "app"),
            ("epic-requirements", "whole"),
            ("epic-data", "whole"),
            ("epic-state", "whole"),
            ("epic-security", "whole"),
            ("epic-tests", "whole"),
        ]
        .map(|(finder, own)| (party(finder), assignment(own)))
        .into();
        let panel = |given: &Discovering<'_>| searches(given, &finders, &|_| true);
        let lost_one = "epic-requirements whole";
        let begun = |call: &CallId| {
            let name = format!("{} {}", call.reviewer, call.assignment);
            name.starts_with("epic-generic") || name == lost_one
        };
        let stopping = Ledger {
            admit: &|call, _| {
                if begun(call) {
                    Ok(())
                } else {
                    Err("the session is stopped".to_owned())
                }
            },
            ..ledger()
        };
        let cut = |call: &CallId, stage: &Path| {
            assert_eq!(call.reviewer, party("epic-generic"), "cut off");
            finds(stage, false)
        };
        let stopped = epic.goes((&[], stopping), &panel, &cut);
        assert!(!matches!(stopped, Ok(Stand::Done(_))), "{stopped:?}");
        assert_eq!(epic.launched().len(), 3);

        let says = |_: &CallId, stage: &Path| finds(stage, false);
        let stand = epic.goes((&[], ledger()), &panel, &says);
        let Ok(Stand::Held(Held::Uncertain(open))) = stand else {
            panic!("{stand:?}");
        };
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].call.reviewer, party("epic-requirements"));
        let others = ["data", "security", "state", "tests"];
        assert_eq!(epic.launched(), others.map(|it| format!("epic-{it} whole")));

        // Counted as lost, it is asked once more. A round without a claim asks no
        // judge, no negotiator and no driver.
        let stand = epic.goes((&open, ledger()), &panel, &says);
        let Ok(Stand::Done(result)) = stand else {
            panic!("{stand:?}");
        };
        assert_eq!(epic.launched(), [lost_one]);
        assert_eq!(result.confirmed, Count::default());
        assert!(epic.told.lock().expect("told").is_empty());
    }

    /// What the generic reviewer alone finds, and says it of everything.
    pub(in super::super) fn alone(given: &Discovering<'_>) -> Result<Discovered, String> {
        let finders = [(party("epic-generic"), assignment("whole"))];
        searches(given, &finders, &|_| true)
    }

    /// A gap that the driver saw is a claim, though no reviewer raised it. The judge
    /// may refute it by a line of the frozen tree, under the tree's name.
    #[test]
    fn a_gap_of_the_map_is_judged() {
        let epic = Epic::new();
        epic.answer("map", &epic.judged(Status::Gap))
            .expect("the map");
        let says = |call: &CallId, stage: &Path| {
            if call.duty == Duty::Search {
                return finds(stage, false);
            }
            assert_eq!(call.duty, Duty::Sort);
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            assert!(brief.contains("half of it is missing"), "{brief}");
            let line = |id| format!("B00{id} | DISCARD | false | {TREE}/src/a.rs:1 has it");
            brought(Ran::Answered, format!("{}\n{}", line(1), line(2)))
        };
        let stand = epic.goes((&[], ledger()), &alone, &says);
        let Ok(Stand::Done(result)) = stand else {
            panic!("{stand:?}");
        };
        assert_eq!((result.gaps, result.confirmed), (2, Count::default()));
        assert_eq!(
            epic.launched(),
            ["epic-generic whole", "epic-judge sort-1-1"]
        );
    }

    /// The answers are about the map that the reviewers read, so another one is
    /// refused once they began.
    #[test]
    fn a_map_that_changed_after_the_search_is_refused() {
        let epic = Epic::mapped();
        let held = |_: &Discovering<'_>| Ok(Discovered::Held(Held::Stopped));
        let stand = epic.goes((&[], ledger()), &held, &nobody);
        assert_eq!(stand, Ok(Stand::Held(Held::Stopped)));
        let other = serde_json::from_str(&epic.judged(Status::Gap)).expect("judged");
        let other = Map::of(&epic.snapshot, &epic.id, other).expect("a map");
        let file = epic.folder.path().join("cycle-1").join(MAP);
        fs::write(file, write(&other).expect("written")).expect("changed");
        let why = epic.goes((&[], ledger()), &held, &nobody);
        let why = why.expect_err("another map");
        assert!(why.contains("is not the map that"), "{why}");
    }

    /// Without the copy nobody knows what the saved answers are about.
    #[test]
    fn a_missing_copy_of_the_map_is_refused_once_reviewers_read_it() {
        let epic = Epic::mapped();
        let held = |_: &Discovering<'_>| Ok(Discovered::Held(Held::Stopped));
        epic.goes((&[], ledger()), &held, &nobody).expect("a stand");
        let copy = epic.folder.path().join("cycle-1/map-read.json");
        fs::remove_file(copy).expect("removed");
        let why = epic.goes((&[], ledger()), &held, &nobody);
        let why = why.expect_err("no copy");
        assert!(why.contains("map-read.json is gone"), "{why}");
    }

    /// Acceptance 5 of #10626: everybody in the review of an epic has the architecture
    /// files as the epic found them, though it took the entry out, and the descriptions
    /// of its PRs. What the judge keeps for a rule goes to the discussion.
    #[test]
    fn a_broken_invariant_of_an_epic_is_kept() {
        let mut epic = Epic::new();
        let tree = epic.folder.path().join("cycle-1/trees").join(TREE);
        // An ordinary rule file imports it, and the epic took that out too. Another one
        // that is no text is in nobody's way.
        let name = "policy/ARCHITECTURAL_INVARIANTS.md";
        fs::create_dir_all(tree.join("policy")).expect("a directory");
        fs::write(tree.join("CONTRIBUTING.md"), [0xff]).expect("no text");
        let commit = |text: &str| {
            let import = if text.contains("I-1") { "@" } else { "no " };
            fs::write(tree.join("AGENTS.md"), format!("{import}{name}\n")).expect("a rule");
            fs::write(tree.join(name), text).expect("a rule");
            git(&tree, &["add", "-A"]);
            git(&tree, &["commit", "-q", "-m", "x"]);
            Commit::new(&git(&tree, &["rev-parse", "HEAD"])).expect("commit")
        };
        epic.snapshot.revisions[0].start = commit("### I-1: Lose nothing\n");
        epic.snapshot.revisions[0].head = commit("Nothing is a rule.\n");
        epic.snapshot.gathered.changes[0].description = "Keep it\n\nAs asked.".to_owned();
        epic.id = Digest::of(&write(&epic.snapshot).expect("snapshot"));
        let open = serde_json::to_string(&Judged::open(&epic.snapshot, &epic.id));
        let file = epic.folder.path().join("cycle-1").join(TO_JUDGE);
        fs::write(file, open.expect("questions")).expect("questions");
        epic.answer("map", &epic.judged(Status::Satisfied))
            .expect("the map");
        let beside = format!("rules/{TREE}/{name}");
        let has_them = |stage: &Path| {
            let rules = fs::read_to_string(stage.join(&beside)).expect("the rules");
            assert_eq!(rules, "### I-1: Lose nothing\n");
            let told = fs::read_to_string(stage.join("epic/changes/a~app+11.md"));
            let told = told.expect("the PR");
            // This snapshot has no commit messages, as one of an older build.
            let (words, commits) = told.split_once("\n\n# ").expect("two parts");
            assert_eq!(words, "Keep it\n\nAs asked.");
            assert!(commits.contains("no messages"), "{commits}");
        };
        let negotiators = Mutex::new(0);
        let says = |call: &CallId, stage: &Path| match call.duty {
            Duty::Search => finds(stage, true),
            Duty::Sort => {
                has_them(stage);
                let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
                assert!(brief.contains(&format!("\n- `{beside}`\n")), "{brief}");
                sorted("B001 | KEEP | requirement | ARCHITECTURAL_INVARIANTS.md:1 is broken")
            }
            _ => {
                has_them(&stage.join("review"));
                *negotiators.lock().expect("a count") += 1;
                let request = fs::read_to_string(stage.join(REQUEST)).expect("request");
                let own = positions(&request, &wants(call.reviewer.as_str()));
                brought(Ran::Answered, own)
            }
        };
        let stand = (epic.goes((&[], ledger()), &alone, &says)).expect("a stand");
        let (name, file) = asked(&stand);
        assert_eq!(name, "positions-1");
        // So has the driver.
        has_them(&file.with_file_name(EVIDENCE));
        assert_eq!(*negotiators.lock().expect("a count"), 2);
    }

    /// The judge reads the facts of what was handed on, and no earlier judgment.
    #[test]
    fn the_judge_knows_no_earlier_judgment() {
        let mut epic = Epic::new();
        epic.snapshot.gathered.carried = vec![Carried {
            demands: None,
            id: ItemId::new("s1.gap.child-generic.whole").expect("id"),
            step: Some("s1".to_owned()),
            prs: Vec::new(),
            what: Handed::Gap(Gap {
                reviewer: party("child-generic"),
                assignment: assignment("whole"),
                what: Some(Obligation::Interface("run".to_owned())),
                why: "it was out".to_owned(),
            }),
        }];
        epic.id = Digest::of(&write(&epic.snapshot).expect("snapshot"));
        let open = serde_json::to_string(&Judged::open(&epic.snapshot, &epic.id));
        let file = epic.folder.path().join("cycle-1").join(TO_JUDGE);
        fs::write(file, open.expect("questions")).expect("questions");
        let map = epic.judged(Status::Satisfied);
        let mut map: Judged = serde_json::from_str(&map).expect("judged");
        for about in map.about.values_mut() {
            *about = Answer::None("it is about nothing here".to_owned());
        }
        let map = serde_json::to_string(&map).expect("judged");
        epic.answer("map", &map).expect("the map");
        let says = |call: &CallId, stage: &Path| {
            let read = |name: &str| fs::read_to_string(stage.join("epic").join(name));
            if call.duty == Duty::Search {
                let whole = read("carried.json").expect("whole");
                assert!(whole.contains("child-generic"), "{whole}");
                let found = finds(stage, true);
                let cited = "Situation: a stop, see s1.gap.child-generic.whole";
                let answer = found.answer.replace("Situation: a stop", cited);
                return Brought { answer, ..found };
            }
            assert!(read("carried.json").is_err());
            let facts = read("carried.md").expect("facts");
            assert!(
                facts.contains("the interface run was not examined"),
                "{facts}"
            );
            let map = read("map.json").expect("map");
            assert!(map.contains("\"carried-1\""), "{map}");
            let brief = fs::read_to_string(stage.join("brief.md")).expect("brief");
            assert!(brief.contains("a stop, see carried-1"), "{brief}");
            for text in [facts, map, brief] {
                assert!(!text.contains("child-generic"), "{text}");
            }
            brought(
                Ran::Answered,
                "B001 | DISCARD | minor | a rerun gets past it".to_owned(),
            )
        };
        let stand = epic.goes((&[], ledger()), &alone, &says);
        assert!(matches!(stand, Ok(Stand::Done(_))), "{stand:?}");
    }

    /// Two negotiators that start together are let begin together, so a refusal
    /// leaves neither of them out.
    #[test]
    fn refused_negotiators_are_not_launched() {
        let epic = Epic::mapped();
        let calls = Calls {
            runs_on: &runs_on,
            holds: &|_| Ok(true),
            ledger: ledger(),
            lost: &[],
            begin: &|batch| {
                let discussed = batch.iter().any(|it| it.duty == Duty::Position);
                assert!(!discussed || batch.len() == 2, "{batch:?}");
                Ok(discussed.then(|| "the tripwire".to_owned()))
            },
            launch: &|call, _, stage| {
                Ok(match call.duty {
                    Duty::Search => finds(stage, true),
                    Duty::Sort => kept(),
                    _ => panic!("{call}"),
                })
            },
        };
        let stand = epic.with(|review| review.go_on(&calls, &alone, &|_| Ok(())));
        let refused = Stand::Held(Held::Refused("the tripwire".to_owned()));
        assert_eq!(stand, Ok(refused));
    }

    /// What isn't a regular file is no record, and isn't waited for.
    #[test]
    fn a_device_is_no_record() {
        let why = written::<Map>(Path::new("/dev/null")).expect_err("a device");
        assert!(why.contains("not a regular file"), "{why}");
    }

    /// A cycle reads the one before it after the epic's project got another name:
    /// what was judged there isn't judged again.
    #[test]
    fn an_earlier_cycle_is_read_under_its_old_name() {
        let epic = Epic::mapped();
        let says = |call: &CallId, stage: &Path| match call.duty {
            Duty::Search => finds(stage, true),
            _ => brought(
                Ran::Answered,
                "B001 | DISCARD | minor | a rerun gets past it".to_owned(),
            ),
        };
        let stand = epic.goes((&[], ledger()), &alone, &says);
        assert!(matches!(stand, Ok(Stand::Done(_))), "{stand:?}");
        epic.launched();

        let epic = epic.moved();
        let again = |_: &CallId, stage: &Path| {
            let found = finds(stage, true);
            brought(Ran::Answered, found.answer.replace(TREE, NEW))
        };
        let panel = |given: &Discovering<'_>| {
            assert_eq!(given.earlier[0].place.subject, "b/app#1");
            alone(given)
        };
        let stand = epic.goes((&[], ledger()), &panel, &again);
        assert!(matches!(stand, Ok(Stand::Done(_))), "{stand:?}");
        assert_eq!(epic.launched(), ["epic-generic whole"]);
    }

    /// Everybody reads what the children handed on, and not its name alone.
    #[test]
    fn what_was_handed_on_is_in_the_material() {
        let epic = Epic::mapped();
        let judged = serde_json::from_str(&epic.judged(Status::Satisfied)).expect("judged");
        let map = Map::of(&epic.snapshot, &epic.id, judged).expect("a map");
        let mut snapshot = epic.snapshot;
        snapshot.gathered.carried = vec![Carried {
            demands: None,
            id: ItemId::new("s1.q3").expect("id"),
            step: Some("s1".to_owned()),
            prs: Vec::new(),
            what: Handed::Named("unread:q3".to_owned()),
        }];
        let source = snapshot.gathered.sources[0].clone();
        snapshot.gathered.sources[0] = source.commented(vec![Comment {
            id: "1".to_owned(),
            author: "operator".to_owned(),
            author_id: "7".to_owned(),
            trusted: true,
            body: "One copy.".to_owned(),
            created_at: "2026-01-01".to_owned(),
            system: false,
            internal: false,
        }]);
        let files = material(&snapshot, &map, &BTreeMap::new()).expect("files");
        let own = files.iter().find(|(name, _)| name == "epic/carried.json");
        assert!(own.is_some_and(|(_, text)| text.contains("unread:q3")));
        // #10638: Claude Code can read the texts by these names.
        let epic = files
            .iter()
            .find(|(_, text)| text.starts_with("# a/app#1: "));
        assert_eq!(
            epic.map(|(name, _)| &**name),
            Some("epic/sources/a~app+1.md")
        );
        assert!(epic.is_some_and(|(_, text)| text.contains("One copy.")));
    }

    /// Nothing is launched once the caller lets nothing begin.
    #[test]
    fn a_refused_batch_starts_nobody() {
        let epic = Epic::mapped();
        let calls = Calls {
            runs_on: &runs_on,
            holds: &|_| Ok(true),
            ledger: ledger(),
            lost: &[],
            begin: &|_| Ok(Some("the tripwire".to_owned())),
            launch: &|call, _, _| panic!("{call}"),
        };
        let panel = |given: &Discovering<'_>| {
            let why = (given.calls.begin)(&[])?.expect("refused");
            Ok(Discovered::Held(Held::Refused(why)))
        };
        let stand = epic.with(|review| review.go_on(&calls, &panel, &|_| Ok(())));
        let refused = Stand::Held(Held::Refused("the tripwire".to_owned()));
        assert_eq!(stand, Ok(refused));
    }
}
