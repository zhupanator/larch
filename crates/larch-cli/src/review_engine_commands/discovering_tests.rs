//! The panel of an epic's review (#9564).
#[cfg(test)]
mod review_engine_discovering_tests {
    use super::super::{
        child_rounds_tests::review_engine_child_rounds_tests::settled,
        discovering::discover,
        driving::{Brought, CONVERSATION, Ledger, Out},
        grand::{Calls, Discovered, Discovering, Held, description_file, material},
        grand_tests::review_engine_grand_tests::{Epic, TREE, assignment, brought, party, runs_on},
        keeping::Keeper,
        keeping_tests::review_engine_keeping_tests::ledger,
        searching::first_call,
    };
    use larch_core::{
        implement_epic::{
            epic_snapshot::{
                Carried, Child, Handed, LaterEdit, Touched, TreePath,
                map::{Drawn, Interface, Judged, Kind, Map},
            },
            grand_result::unseen,
        },
        review_engine::{
            call::{CallId, Duty},
            claims::{Claim, Examined, Group, Inventory, Sorting},
            conversation::{Conversation, Launch, Ran, RunsOn},
            costs::{conversation, rows},
            evidence::{AnswerFile, Findings},
            ledger::{Answer, Status},
            left::{Gap, Open},
            panel::Reviewer,
            record::write,
            subject::{Commit, Digest, ItemId, Obligation, Place, Severity},
            verdict::Side,
        },
    };
    use larch_test_support::git;
    use std::{
        collections::BTreeMap,
        fmt::Write as _,
        fs,
        path::Path,
        sync::{Condvar, Mutex},
        time::Duration,
    };

    const SPECIALISTS: [&str; 5] = [
        "epic-data",
        "epic-requirements",
        "epic-security",
        "epic-state",
        "epic-tests",
    ];

    /// An epic of three areas with a file each, and what was asked of whom.
    struct Panel {
        epic: Epic,
        map: Map,
        /// Each launch: who, at what, by which model and effort.
        launched: Mutex<Vec<String>>,
        /// The batches that were let begin.
        batches: Mutex<Vec<Vec<String>>>,
        /// What the driver was asked and says.
        driver: Mutex<BTreeMap<String, String>>,
        asked: Mutex<Vec<(String, String)>>,
    }

    /// What a reviewer does with its brief.
    type Says<'a> = dyn Fn(&CallId, &Launch, &Path) -> Brought + Sync + 'a;

    fn path(area: u8) -> TreePath {
        TreePath::new(&format!("{TREE}/part{area}/a.rs")).expect("path")
    }

    impl Panel {
        /// Each area has `lines` changed lines, in two files.
        fn new(lines: usize, carried: Vec<Carried>) -> Self {
            let mut epic = Epic::new();
            let trees = epic.folder.path().join("cycle-1/trees").join(TREE);
            fs::write(trees.join("AGENTS.md"), "Be strict.\n").expect("rules");
            let change = &mut epic.snapshot.gathered.changes[0];
            change.paths.clear();
            for area in 1..=3 {
                let own = trees.join(format!("part{area}"));
                fs::create_dir_all(&own).expect("area");
                for name in ["a.rs", "b.rs"] {
                    fs::write(own.join(name), "one\ntwo\n").expect("file");
                    change.paths.push(Touched {
                        path: TreePath::new(&format!("{TREE}/part{area}/{name}")).expect("path"),
                        lines: lines / 2,
                    });
                }
            }
            git(&trees, &["add", "-A"]);
            git(&trees, &["commit", "-q", "-m", "parts"]);
            let head = git(&trees, &["rev-parse", "HEAD"]);
            epic.snapshot.revisions[0].head = Commit::new(&head).expect("commit");
            // Another child changed the third area, so the interface lies between two.
            let mut other = epic.snapshot.gathered.changes[0].clone();
            other.paths = (epic.snapshot.gathered.changes[0].paths).split_off(4);
            (other.pr, other.child) = ("a/app#12".to_owned(), "a/app#3".to_owned());
            other.step = "s2".to_owned();
            epic.snapshot.gathered.children.push(Child {
                name: other.child.clone(),
                steps: vec![other.step.clone()],
            });
            epic.snapshot.gathered.changes.push(other);
            let change = &epic.snapshot.gathered.changes[0];
            let changes = epic.folder.path().join("cycle-1/changes");
            fs::create_dir_all(&changes).expect("changes");
            for change in &epic.snapshot.gathered.changes {
                fs::write(changes.join(change.patch()), "+two\n").expect("patch");
            }
            // Somebody else changed the epic's line in the second area since.
            let later = LaterEdit {
                tree: TREE.to_owned(),
                commit: Commit::new(&"e".repeat(40)).expect("commit"),
                relation: "edits".to_owned(),
                pr: None,
                same_lines: vec![change.pr.clone()],
                paths: vec![Touched {
                    path: path(2),
                    lines: 1,
                }],
            };
            fs::write(changes.join(later.patch()), "-two\n").expect("patch");
            epic.snapshot.later = vec![later];
            epic.snapshot.gathered.carried = carried;
            epic.id = Digest::of(&write(&epic.snapshot).expect("snapshot"));

            let mut judged: Judged =
                serde_json::from_str(&epic.judged(Status::Satisfied)).expect("judged");
            for (area, entry) in (1..).zip(&mut judged.ledger.obligations) {
                entry.code_evidence = Answer::Found(vec![format!("{}:1", path(area))]);
                entry.test_evidence = entry.code_evidence.clone();
            }
            // Nobody but the judge can tell what an item of no step is about.
            let carried = epic.snapshot.gathered.carried.iter();
            for item in carried.filter(|it| it.step.is_none()) {
                let none = Answer::None(String::new());
                judged.about.insert(item.id.to_string(), none);
            }
            for about in judged.about.values_mut() {
                *about = Answer::None("it is about nothing here".to_owned());
            }
            judged.interfaces = Answer::Found(vec![Interface {
                name: "run".to_owned(),
                kind: Kind::Command,
                producers: Answer::Found(vec![path(3)]),
                consumers: Answer::Found(vec![path(1)]),
                said: Vec::new(),
            }]);
            judged.areas = (1..=3)
                .map(|area| Drawn {
                    name: assignment(&format!("drawn-{area}")),
                    title: format!("Part {area}"),
                    within: vec![format!("{TREE}/part{area}")],
                })
                .collect();
            let map = Map::of(&epic.snapshot, &epic.id, judged).expect("a map");
            Self {
                epic,
                map,
                launched: Mutex::default(),
                batches: Mutex::default(),
                driver: Mutex::default(),
                asked: Mutex::default(),
            }
        }

        fn place(&self, round: u8) -> Place {
            Place {
                round,
                ..self.epic.snapshot.place.clone()
            }
        }

        fn round(
            &self,
            (earlier, ledger): (&[Inventory], Ledger<'_>),
            runs_on: &(dyn Fn(&Reviewer) -> Result<RunsOn, Out> + Sync),
            says: &Says<'_>,
        ) -> Result<Discovered, String> {
            let place = self.place(u8::try_from(earlier.len()).expect("few") + 1);
            let folder = self.epic.folder.path().join("cycle-1");
            let dir = folder.join(format!("round-{}", place.round));
            fs::create_dir_all(&dir).expect("round");
            let root = self.epic.folder.path().join("reviews");
            let calls = Calls {
                runs_on,
                holds: &|_| Ok(true),
                ledger,
                lost: &[],
                begin: &|batch| {
                    let names = batch.iter().map(name).collect();
                    self.batches.lock().expect("batches").push(names);
                    Ok(None)
                },
                launch: &|call, launch, stage| {
                    let setup = &launch.runs_on.setup;
                    let effort = setup.effort.as_deref().unwrap_or_default();
                    let told = format!("{} {} {effort}", name(call), setup.model);
                    self.launched.lock().expect("launched").push(told);
                    Ok(says(call, launch, stage))
                },
            };
            let material =
                material(&self.epic.snapshot, &self.map, &BTreeMap::new()).expect("material");
            discover(&Discovering {
                place: &place,
                dir: &dir,
                trees: &folder.join("trees"),
                changes: &folder.join("changes"),
                snapshot: &self.epic.snapshot,
                map: &self.map,
                scope: "The files.",
                material: &material,
                earlier,
                keeper: &Keeper {
                    root: &root,
                    subject: &self.epic.snapshot.place.subject,
                    unit: &self.epic.unit,
                },
                panel: &self.epic.panel,
                calls: &calls,
                ask: &|name, text| {
                    let asked = (name.to_owned(), text.to_owned());
                    self.asked.lock().expect("asked").push(asked);
                    Ok(self.driver.lock().expect("driver").get(name).cloned())
                },
            })
        }

        fn goes(&self, says: &Says<'_>) -> Discovered {
            self.round((&[], ledger()), &runs_on, says)
                .expect("a round")
        }

        /// The driver's answer to the question `name`.
        fn tell(&self, name: &str, answer: &str) {
            let (name, answer) = (name.to_owned(), answer.to_owned());
            self.driver.lock().expect("driver").insert(name, answer);
        }

        fn launched(&self) -> Vec<String> {
            let mut all = std::mem::take(&mut *self.launched.lock().expect("launched"));
            all.sort();
            all
        }

        /// The digest of the generic reviewer's kept answer in the first round.
        fn kept(&self, own: &str) -> Digest {
            let root = self.epic.folder.path().join("reviews");
            let keeper = Keeper {
                root: &root,
                subject: &self.epic.snapshot.place.subject,
                unit: &self.epic.unit,
            };
            let call = first_call(&self.place(1), &party("epic-generic"), &assignment(own), 1);
            let kept: Option<Findings> = keeper.kept(&AnswerFile::of(&call)).expect("kept");
            Digest::of(&write(&kept.expect("an answer")).expect("written"))
        }

        /// The conversation of a reviewer in an assignment of the first round.
        fn conversation(&self, reviewer: &str, own: &str) -> Conversation {
            let root = self.epic.folder.path().join("reviews");
            let keeper = Keeper {
                root: &root,
                subject: &self.epic.snapshot.place.subject,
                unit: &self.epic.unit,
            };
            let dir = keeper.conversation(&party(reviewer), &assignment(own));
            let text = fs::read_to_string(dir.join(CONVERSATION)).expect("a conversation");
            conversation(CONVERSATION, &text).expect("read")
        }
    }

    fn name(call: &CallId) -> String {
        format!("{} {}", call.reviewer, call.assignment)
    }

    fn file(stage: &Path, name: &str) -> String {
        fs::read_to_string(stage.join(name)).unwrap_or_else(|why| panic!("{name}: {why}"))
    }

    /// The answer of a reviewer with `found` findings, which examines each thing
    /// that `examines` lets pass by its line in `assigned.md`.
    fn finds(stage: &Path, found: usize, examines: &dyn Fn(&str) -> bool) -> Brought {
        let brief = file(stage, "brief.md");
        let mut lines = brief.lines();
        let heads = lines.find_map(|line| line.trim().strip_prefix("heads: "));
        let heads = heads.expect("the heads");
        let mut body = String::new();
        for number in 1..=found {
            let _ = write!(
                body,
                "### {number}. loss {number}\nat: {TREE}/part1/a.rs:1\nSituation: a stop\nExpected: it is there\nActual: it is gone\nAssumption: none\nRepair: write it first\n"
            );
        }
        if found == 0 {
            body += "result: none\n";
        }
        let assigned = file(stage, "assigned.md");
        let owed = assigned.split_once("## Examine\n").map_or("", |it| it.1);
        if !owed.is_empty() {
            body += "## Examined\n";
        }
        for line in owed.lines() {
            let number = line.split_once(": ").and_then(|it| it.0.parse::<u8>().ok());
            if let Some(number) = number.filter(|_| examines(line)) {
                let _ = write!(
                    body,
                    "{number}: holds\ncode {TREE}/part1/a.rs:1: it is written\ntest {TREE}/part1/b.rs:1-2: it is cut off\n"
                );
            }
        }
        let answer = format!(
            "<<<IMPLEMENT-EPIC-ANSWER\nheads: {heads}\n{body}read: part1/a.rs\nfindings: {found}\nIMPLEMENT-EPIC-ANSWER>>>"
        );
        brought(Ran::Answered, answer)
    }

    fn all_well(_: &CallId, _: &Launch, stage: &Path) -> Brought {
        finds(stage, 0, &|_| true)
    }

    /// Wait until `due` calls are out.
    fn all_out(begun: &Mutex<usize>, more: &Condvar, due: usize) {
        *begun.lock().expect("begun") += 1;
        more.notify_all();
        let limit = Duration::from_secs(60);
        let all = more.wait_timeout_while(begun.lock().expect("begun"), limit, |it| *it < due);
        assert!(all.is_ok_and(|(all, _)| *all >= due), "not at once");
    }

    fn nobody(call: &CallId, _: &Launch, _: &Path) -> Brought {
        panic!("{call}")
    }

    fn searched(end: Discovered) -> Inventory {
        match end {
            Discovered::Searched(it) => *it,
            other => panic!("{other:?}"),
        }
    }

    fn incomplete(end: Discovered) -> Vec<Gap> {
        match end {
            Discovered::Held(Held::Incomplete(gaps)) => gaps,
            other => panic!("{other:?}"),
        }
    }

    fn interface() -> Obligation {
        Obligation::Interface("run".to_owned())
    }

    /// Acceptance 1 and 2: eight calls are out at the same time, each with its
    /// model and effort, and a specialist's findings all come through.
    #[test]
    fn three_areas_are_searched_by_eight_calls_at_once() {
        let panel = Panel::new(200, Vec::new());
        let (begun, more) = (Mutex::new(0), Condvar::new());
        let says = |call: &CallId, _: &Launch, stage: &Path| {
            assert_eq!(call.duty, Duty::Search);
            all_out(&begun, &more, 8);
            let brief = file(stage, "brief.md");
            let rules = file(stage, &format!("rules/{TREE}/AGENTS.md"));
            assert_eq!(rules, "Be strict.\n");
            // Each has the patches of its own paths.
            let patch = if call.assignment == assignment("area-3") {
                "`epic/changes/a~app+12.patch`"
            } else {
                "`epic/changes/a~app+11.patch`"
            };
            for part in [
                "The patches of the landed changes",
                "holds the frozen trees after the epic",
                patch,
                "`epic/map.json`",
            ] {
                assert!(brief.contains(part), "{call}: {part}\n{brief}");
            }
            assert!(!brief.contains("A later round"));
            let generic = call.reviewer == party("epic-generic");
            assert_eq!(brief.contains("## All rules"), generic, "{call}");
            assert_eq!(brief.contains("## Your focus"), !generic, "{call}");
            assert_eq!(brief.contains("two owners"), generic, "{call}");
            // The later edit goes to those who read its file, as somebody else's.
            let later = format!("epic/changes/later-{}.patch", "e".repeat(40));
            let reads = !generic || call.assignment == assignment("area-2");
            assert_eq!(brief.contains(&later), reads, "{call}\n{brief}");
            assert_eq!(stage.join(&later).exists(), reads, "{call}");
            let changes = file(stage, "epic/changes.md");
            for part in [
                "not the epic's work",
                "edits, removes lines of a/app#11",
                &later,
            ] {
                assert!(changes.contains(part), "{part}\n{changes}");
            }
            let assigned = file(stage, "assigned.md");
            assert_eq!(assigned.contains("part2/a.rs`: 100"), {
                !generic || call.assignment == assignment("area-2")
            });
            finds(stage, if generic { 1 } else { 7 }, &|_| true)
        };
        let inventory = searched(panel.goes(&says));
        let generic = |own| format!("epic-generic {own} gpt-6.3-astra high");
        let mut wanted: Vec<String> = ["area-1", "area-2", "area-3"].map(generic).into();
        let sonnet = panel.epic.panel.reviewer(&party("epic-data")).expect("it");
        let sonnet = &sonnet.setup.model;
        assert!(sonnet.contains("sonnet"), "{sonnet}");
        wanted.extend(SPECIALISTS.map(|it| format!("{it} areas {sonnet} high")));
        wanted.sort();
        assert_eq!(panel.launched(), wanted);
        assert_eq!(panel.batches.lock().expect("batches")[0].len(), 8);
        let raised: usize = inventory.claims.iter().map(|it| it.from.len()).sum();
        assert_eq!(raised, 3 + 5 * 7);
        assert!(panel.asked.lock().expect("asked").is_empty());
        // All of it is on record, so nobody is asked again.
        assert_eq!(searched(panel.goes(&nobody)), inventory);
    }

    /// Nobody is asked to review a patch that the brief lacks, and what was answered
    /// without a gap stays.
    #[test]
    fn a_patch_that_is_gone_holds_the_round_by_name() {
        let panel = Panel::new(10, Vec::new());
        let change = panel.epic.snapshot.gathered.changes[0].patch();
        let patch = (panel.epic.folder.path().join("cycle-1/changes")).join(&change);
        let was = fs::read_to_string(&patch).expect("the patch");
        fs::remove_file(&patch).expect("gone");
        let Discovered::Held(Held::Refused(why)) = panel.goes(&all_well) else {
            panic!("the round is not held");
        };
        assert!(why.contains(&change), "{why}");
        assert_eq!(panel.launched(), Vec::<String>::new());
        fs::write(&patch, was).expect("the patch");
        searched(panel.goes(&all_well));
        assert_ne!(panel.launched(), Vec::<String>::new());
        fs::remove_file(&patch).expect("gone");
        searched(panel.goes(&all_well));
        assert_eq!(panel.launched(), Vec::<String>::new());
    }

    /// #10751: what an answer leaves out of its list is asked once more, in the same
    /// conversation, and the findings of both are counted on.
    #[test]
    fn a_skipped_interface_is_asked_once_more_in_its_conversation() {
        let panel = Panel::new(200, Vec::new());
        let says = |call: &CallId, launch: &Launch, stage: &Path| {
            let first = call.assignment == assignment("area-1") && call.part == 1;
            assert_eq!(launch.resume.is_some(), call.part == 2, "{call}");
            if call.part == 2 {
                assert_eq!(name(call), "epic-generic area-1");
                let assigned = file(stage, "assigned.md");
                assert!(assigned.contains("1: The interface `run`"), "{assigned}");
                assert!(!assigned.contains("\n2: "), "{assigned}");
                assert!(assigned.contains("still open, since: the answer says nothing"));
                // Both sides, though the conversation has one area.
                for side in [path(1), path(3)] {
                    assert!(assigned.contains(side.as_str()), "{assigned}");
                }
                let brief = file(stage, "brief.md");
                assert!(brief.contains("Don't make your search again"), "{brief}");
            }
            let found = usize::from(call.assignment == assignment("area-1"));
            finds(stage, found, &|line| !first || !line.contains("`run`"))
        };
        let inventory = searched(panel.goes(&says));
        assert_eq!(panel.launched().len(), 9);
        let of: Vec<_> = (inventory.coverage.iter())
            .filter(|it| it.what == interface() && it.reviewer == party("epic-generic"))
            .map(|it| {
                (
                    it.assignment.as_str(),
                    matches!(it.result, Examined::Yes { .. }),
                )
            })
            .collect();
        assert_eq!(of, [("area-1", true)], "the last word counts");
        let raised = inventory.claims.iter().flat_map(|it| &it.from);
        assert_eq!(raised.count(), 2);
        // Nothing is asked again on the way back.
        assert_eq!(searched(panel.goes(&nobody)), inventory);
    }

    /// #10748: what a specialist leaves out goes to nobody again, and the round is
    /// complete, since the generic reviewer examined it.
    #[test]
    fn what_a_specialist_leaves_out_is_asked_of_nobody() {
        let panel = Panel::new(200, Vec::new());
        let says = |call: &CallId, _: &Launch, stage: &Path| {
            let skips = call.reviewer == party("epic-data");
            finds(stage, 0, &|line| !skips || !line.contains("`run`"))
        };
        let found = searched(panel.goes(&says));
        assert_eq!(panel.launched().len(), 8);
        let own = found.coverage.iter().filter(|it| it.what == interface());
        let own = own.map(|it| {
            (
                it.reviewer.as_str(),
                matches!(it.result, Examined::Yes { .. }),
            )
        });
        assert_eq!(
            own.collect::<BTreeMap<_, _>>(),
            BTreeMap::from([("epic-data", false), ("epic-generic", true)])
        );
    }

    /// #10748: assignments by the rule of an earlier larch are refused before any call.
    #[test]
    fn assignments_of_an_earlier_rule_are_refused() {
        let panel = Panel::new(200, Vec::new());
        searched(panel.goes(&all_well));
        let plan = panel
            .epic
            .folder
            .path()
            .join("cycle-1/round-1/assignments.json");
        let text = fs::read_to_string(&plan).expect("the assignments");
        let old = text.replacen("\"version\": 3", "\"version\": 2", 1);
        assert_ne!(old, text);
        fs::write(&plan, old).expect("written");
        let why = panel.round((&[], ledger()), &runs_on, &nobody);
        let why = why.expect_err("refused");
        assert!(why.contains("assignments.json"), "{why}");
        assert!(why.contains("an earlier larch wrote it"), "{why}");
    }

    /// Left out again it is on record as unseen by name. The specialist that examined it
    /// fills nothing, and the search goes on. So does a restart, which launches nobody.
    #[test]
    fn an_interface_that_is_never_examined_is_on_record_as_unseen() {
        let panel = Panel::new(200, Vec::new());
        let says = |call: &CallId, _: &Launch, stage: &Path| {
            let generic = call.reviewer == party("epic-generic");
            let mut said = finds(stage, 0, &|line| !generic || !line.contains("`run`"));
            if call.part == 2 {
                let missing = "1: unseen\nthe source of `run` is not in the trees\nread:";
                said.answer = said.answer.replace("read:", missing);
            }
            said
        };
        let found = searched(panel.goes(&says));
        let unseen = unseen(&found, &[party("epic-generic")]);
        assert_eq!(unseen.len(), 1, "{unseen:?}");
        assert_eq!(*unseen[0].0, interface());
        assert!(unseen[0].1.contains("not in the trees"), "{unseen:?}");
        assert_eq!(panel.launched().len(), 9);
        assert_eq!(searched(panel.goes(&nobody)), found);
    }

    /// Nobody answers when asked once more: the first answer is a review, and what it left
    /// out stays open by its name.
    #[test]
    fn a_second_question_that_nobody_answers_holds_up_nothing() {
        let panel = Panel::new(200, Vec::new());
        let says = |call: &CallId, _: &Launch, stage: &Path| {
            if call.part == 2 {
                return brought(Ran::Answered, "no answer".to_owned());
            }
            let generic = call.reviewer == party("epic-generic");
            finds(stage, 0, &|line| !generic || !line.contains("`run`"))
        };
        let found = searched(panel.goes(&says));
        let unseen = unseen(&found, &[party("epic-generic")]);
        assert_eq!(unseen.len(), 1, "{unseen:?}");
        assert_eq!(*unseen[0].0, interface());
    }

    /// An answer whose evidence is nowhere examined nothing.
    #[test]
    fn evidence_that_is_not_in_the_trees_counts_for_nothing() {
        for bad in ["part1/none.rs:1", "part1/a.rs:99", "../../x:1"] {
            let panel = Panel::new(200, Vec::new());
            let says = |call: &CallId, _: &Launch, stage: &Path| {
                let mut said = finds(stage, 0, &|_| true);
                if call.reviewer == party("epic-data") {
                    said.answer = said.answer.replace("part1/a.rs:1:", &format!("{bad}:"));
                }
                said
            };
            let found = searched(panel.goes(&says));
            let own = found.coverage.iter();
            let own = own.filter(|it| it.reviewer == party("epic-data"));
            for one in own {
                let is_no = matches!(&one.result, Examined::No { why } if why.contains(bad));
                assert!(is_no, "{one:?}");
            }
            // The generic reviewer owes it, so nobody is asked again (#10748).
            assert_eq!(panel.launched().len(), 8);
        }
    }

    /// Acceptance 4: a large epic has no more conversations. A stop keeps the answered
    /// ones with what they cost, and all of them are one reviewer's.
    #[test]
    fn a_stopped_search_keeps_its_answers_and_their_costs() {
        let panel = Panel::new(100_000, Vec::new());
        let stopping = Ledger {
            admit: &|call, _| {
                if call.assignment.as_str() == "area-3" {
                    Err("the session is stopped".to_owned())
                } else {
                    Ok(())
                }
            },
            ..ledger()
        };
        let one = |_: &CallId, _: &Launch, stage: &Path| finds(stage, 1, &|_| true);
        let end = panel.round((&[], stopping), &runs_on, &one);
        assert!(
            matches!(end, Ok(Discovered::Held(Held::NotLaunched(_)))),
            "{end:?}"
        );
        assert_eq!(panel.launched().len(), 2 + 5);

        let inventory = searched(panel.goes(&one));
        assert_eq!(panel.launched().len(), 1);
        let raised = inventory.claims.iter().flat_map(|it| &it.from);
        let raised = raised.filter(|it| it.finder == party("epic-generic"));
        assert_eq!(raised.count(), 3);
        let costs = |own: &str| rows(&panel.conversation("epic-generic", own), "s-1", 1);
        let areas = [costs("area-1"), costs("area-2")];
        assert!(areas.iter().all(|it| it.len() == 1), "{areas:?}");
        assert_ne!(areas[0][0].cli_key, areas[1][0].cli_key);
        // By its role and duty both are in one row of the costs.
        assert_eq!(areas[0][0].role, areas[1][0].role);
        assert_eq!(areas[0][0].item, areas[1][0].item);
    }

    /// Acceptance 5: the stand-in of the generic reviewer takes each of its
    /// assignments, and no specialist does.
    #[test]
    fn a_generic_reviewer_that_is_out_has_its_stand_in() {
        let panel = Panel::new(200, Vec::new());
        let out = |one: &Reviewer| match one.role.id {
            "epic-generic" => Err(Out::Unavailable("it is not installed".to_owned())),
            _ => runs_on(one),
        };
        let inventory = panel.round((&[], ledger()), &out, &all_well);
        let inventory = searched(inventory.expect("a round"));
        let stand_ins = inventory.answered.iter();
        let stand_ins = stand_ins.filter(|it| it.stands_for == Some(party("epic-generic")));
        assert_eq!(stand_ins.count(), 3);
        // Each stand-in begins by itself.
        assert_eq!(panel.batches.lock().expect("batches").len(), 1 + 3);

        // Without either there is no review, whatever the others cover.
        let panel = Panel::new(200, Vec::new());
        let none = |one: &Reviewer| {
            if one.role.id.starts_with("epic-generic") {
                Err(Out::Unavailable("it is not installed".to_owned()))
            } else {
                runs_on(one)
            }
        };
        let end = panel.round((&[], ledger()), &none, &all_well);
        assert!(
            matches!(end, Ok(Discovered::Held(Held::NoReviewer(_)))),
            "{end:?}"
        );
        assert_eq!(panel.launched().len(), 5);
        // Back again, it does its own work, and nobody else is asked again.
        searched(panel.goes(&all_well));
        assert_eq!(panel.launched().len(), 3);
    }

    /// Acceptance 5: a missing call of an area, or of a specialist, leaves the
    /// round incomplete though the others cover everything.
    #[test]
    fn a_missing_assignment_is_no_pass() {
        let panel = Panel::new(200, Vec::new());
        let area = |call: &CallId, launch: &Launch, stage: &Path| {
            if call.assignment == assignment("area-2") {
                return brought(Ran::Answered, "no answer".to_owned());
            }
            all_well(call, launch, stage)
        };
        let end = panel.goes(&area);
        assert!(
            matches!(end, Discovered::Held(Held::NoReviewer(_))),
            "{end:?}"
        );

        let panel = Panel::new(200, Vec::new());
        let out = |one: &Reviewer| match one.role.id {
            "epic-tests" => Err(Out::Unavailable("it is over its limit".to_owned())),
            _ => runs_on(one),
        };
        let gaps = panel.round((&[], ledger()), &out, &all_well);
        let gaps = incomplete(gaps.expect("a round"));
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].reviewer, party("epic-tests"));
        assert_eq!(gaps[0].what, None);
        assert!(
            panel
                .launched()
                .iter()
                .all(|it| !it.starts_with("epic-tests "))
        );
        searched(panel.goes(&all_well));
        assert_eq!(panel.launched().len(), 1);
    }

    /// Acceptance 6: a later round has conversations of its own, and the list.
    #[test]
    fn the_next_round_gets_the_list_and_new_conversations() {
        let panel = Panel::new(200, Vec::new());
        let one = |_: &CallId, _: &Launch, stage: &Path| finds(stage, 1, &|_| true);
        let mut first = searched(panel.goes(&one));
        assert_ne!(first.claims.len(), 0);
        first.sorting = Sorting::Ended {
            calls: Vec::new(),
            groups: Vec::new(),
        };
        panel.launched();
        let says = |call: &CallId, launch: &Launch, stage: &Path| {
            assert_eq!(launch.resume, None, "{call}");
            assert!(call.assignment.as_str().starts_with("round-2-"), "{call}");
            let list = file(stage, "epic/earlier.md");
            // A private one goes to the reviewer alone whose findings all are.
            let security = party("epic-security");
            let is_there = |claim: &Claim| {
                let is_private = claim.from.iter().any(|it| it.finder == security);
                list.contains(&claim.title) == (!is_private || call.reviewer == security)
            };
            assert!(first.claims.iter().all(is_there), "{list}");
            assert!(!list.contains("epic-"), "{list}");
            assert!(!list.contains("Kept in an earlier cycle"), "{list}");
            assert!(file(stage, "brief.md").contains("Look elsewhere"));
            finds(stage, 0, &|_| true)
        };
        let earlier = [first.clone()];
        let second = panel.round((&earlier, ledger()), &runs_on, &says);
        assert_eq!(searched(second.expect("a round")).claims.len(), 0);
        assert_eq!(panel.launched().len(), 8);
    }

    /// Where an earlier round found something private in a file, a later finding there is
    /// kept too: its reviewer isn't shown that one, so can't tell that it is the same.
    #[test]
    fn a_finding_beside_a_withheld_one_is_kept() {
        let secret = "an attacker steals the credential";
        let here = "part1/a.rs:1";
        for (side, fact, at, now, is_kept) in [
            (Side::Repair, secret, here, here, true),
            (Side::File, secret, here, here, true),
            (Side::Repair, secret, "part2/a.rs:1", here, false),
            (Side::Repair, "it is lost", here, here, false),
            // What didn't stand is nothing to keep.
            (Side::Leave, secret, here, here, false),
            (
                Side::Repair,
                secret,
                "Makefile:3",
                "[Makefile](Makefile)",
                true,
            ),
            (
                Side::Repair,
                secret,
                "Makefile (the check)",
                "Makefile:3",
                true,
            ),
        ] {
            let panel = Panel::new(200, Vec::new());
            let one = |call: &CallId, _: &Launch, stage: &Path| {
                let is_it = call.reviewer == party("epic-generic");
                finds(stage, usize::from(is_it), &|_| true)
            };
            let mut first = searched(panel.goes(&one));
            at.clone_into(&mut first.claims[0].at);
            let mut outcome = settled(side);
            fact.clone_into(&mut outcome.said[0].verdict.why);
            let claims = vec![first.claims[0].id.clone()];
            first.sorting = Sorting::Ended {
                calls: Vec::new(),
                groups: vec![Group { claims, outcome }],
            };
            let again = |call: &CallId, launch: &Launch, stage: &Path| {
                let mut said = one(call, launch, stage);
                said.answer = said.answer.replace("it is gone", "nothing is left of it");
                let place = format!("at: {TREE}/{here}");
                said.answer = said.answer.replace(&place, &format!("at: {now}"));
                said
            };
            let second = panel.round((&[first], ledger()), &runs_on, &again);
            let found = searched(second.expect("a round"));
            assert_eq!(found.claims.len(), 1);
            assert_eq!(found.claims[0].kept, is_kept, "{fact}, {at}, {now}");
        }
    }

    /// An agreed repair that still fails is settled like any other claim, and keeps the
    /// name of what it is.
    #[test]
    fn a_failed_repair_keeps_the_name_of_its_defect() {
        let gap = Handed::Gap(Gap {
            reviewer: party("child-generic"),
            assignment: assignment("whole"),
            what: None,
            why: "it was out".to_owned(),
        });
        let open = Handed::Open(Open {
            item: ItemId::new("s1.F1").expect("id"),
            severity: Severity::Critical,
            why: "the tail is lost".to_owned(),
            changed: Vec::new(),
        });
        for (what, is_known, name) in [
            (open.clone(), true, "s1.F1"),
            (gap.clone(), false, "s1.F1"),
            (open.clone(), true, "kept-private.s1.F1"),
            (gap, false, "kept-private.s1.F1"),
            (open.clone(), true, "cycle-1.open.C1-R1-B001"),
            // Nothing that a lost review agreed on counts.
            (open, false, "review-1.acme-app-C1-R1-F1"),
        ] {
            let id = ItemId::new(name).expect("id");
            let named = format!("`{name}`");
            let of_step = name.contains("s1.");
            let panel = Panel::new(
                200,
                vec![Carried {
                    prs: Vec::new(),
                    id: id.clone(),
                    step: of_step.then(|| "s1".to_owned()),
                    demands: None,
                    what,
                }],
            );
            panel.tell("specialists", &format!("{name}: state"));
            let says = |call: &CallId, _: &Launch, stage: &Path| {
                let assigned = file(stage, "assigned.md");
                let generic = call.reviewer == party("epic-generic");
                let own = generic && assigned.contains(&named);
                let mut said = finds(stage, usize::from(own), &|_| true);
                if own {
                    let mut lines = assigned.lines();
                    let line = lines.find(|it| it.contains(&named)).expect("it");
                    let number = line.split_once(':').expect("a number").0;
                    let holds = format!("{number}: holds\n");
                    let broken = format!("{number}: broken, finding 1\n");
                    assert!(said.answer.contains(&holds), "{}", said.answer);
                    said.answer = said.answer.replace(&holds, &broken);
                }
                said
            };
            let found = searched(panel.goes(&says));
            assert_eq!(found.claims.len(), 1);
            assert_eq!(found.claims[0].kept, name.starts_with("kept-"), "{name}");
            assert_eq!(found.sorting, Sorting::Pending);
            assert_eq!(!found.claims[0].carried.is_empty(), is_known);
            if is_known {
                assert_eq!(found.claims[0].carried.first(), Some(&id));
                // It names the answer as it is kept.
                let from = &found.claims[0].from[0];
                assert_eq!(from.record, panel.kept(from.assignment.as_str()));
            }
        }
    }

    /// A finding on an item that is kept private stays so, whoever raises it: also a
    /// reviewer that doesn't have the item on its list, and so can't link the two. It
    /// doesn't read the item either.
    #[test]
    fn a_finding_on_a_private_item_is_private_whoever_raises_it() {
        let id = "kept-private.s1.F1";
        let in_file = |file: &str| format!("the tail is lost\ncode {TREE}/{file}:2: it is cut");
        let here = format!("{TREE}/part1/a.rs:1");
        for (why, cites, at, is_kept) in [
            (in_file("part1/a.rs"), false, here.as_str(), true),
            (in_file("part2/a.rs"), false, &here, false),
            (in_file("part2/a.rs"), true, &here, true),
            (in_file("part1/a.rs"), false, "**part1/a.rs:30**", true),
            (in_file("part1/a.rs"), false, "part1/a.rs#L30", true),
        ] {
            let panel = Panel::new(
                200,
                vec![Carried {
                    prs: Vec::new(),
                    id: ItemId::new(id).expect("id"),
                    step: Some("s1".to_owned()),
                    demands: None,
                    what: Handed::Open(Open {
                        item: ItemId::new("s1.F1").expect("id"),
                        severity: Severity::Critical,
                        why: why.clone(),
                        changed: Vec::new(),
                    }),
                }],
            );
            panel.tell("specialists", &format!("{id}: state"));
            let says = |call: &CallId, _: &Launch, stage: &Path| {
                let is_listed = file(stage, "assigned.md").contains(id);
                let handed = file(stage, "epic/carried.json");
                assert_eq!(handed.contains("the tail is lost"), is_listed, "{call}");
                assert_eq!(handed.contains(id), is_listed, "{call}");
                // `loss 1` lies in `part1/a.rs`.
                let is_own = [("epic-generic", "area-3"), ("epic-tests", "areas")]
                    .contains(&(call.reviewer.as_str(), call.assignment.as_str()));
                assert!(!(is_own && is_listed), "{call}");
                let mut said = finds(stage, usize::from(is_own), &|_| true);
                let place = format!("at: {here}");
                said.answer = said.answer.replace(&place, &format!("at: {at}"));
                if cites {
                    let cited = format!("Situation: a stop, see {id}");
                    said.answer = said.answer.replace("Situation: a stop", &cited);
                }
                said
            };
            let found = searched(panel.goes(&says));
            assert_eq!(found.claims.len(), 1);
            assert_eq!(found.claims[0].from.len(), 2);
            assert_eq!(found.claims[0].kept, is_kept, "{why}, {cites}, {at}");
            assert!(found.claims[0].carried.is_empty());
        }
    }

    /// An item that was handed on goes to the generic reviewer and to the
    /// specialist that the driver names, once for the cycle.
    #[test]
    fn the_driver_names_the_specialist_of_a_carried_item() {
        let id = ItemId::new("s1.q3").expect("id");
        let panel = Panel::new(
            200,
            vec![Carried {
                prs: Vec::new(),
                id: id.clone(),
                step: Some("s1".to_owned()),
                demands: None,
                what: Handed::Named("unchecked:q3".to_owned()),
            }],
        );
        assert_eq!(panel.goes(&nobody), Discovered::Asked);
        panel.tell("specialists", "s1.q3: speed\n");
        assert_eq!(panel.goes(&nobody), Discovered::Asked);
        let last = panel.asked.lock().expect("asked").last().cloned();
        let (name, text) = last.expect("a question");
        assert_eq!(name, "specialists-2");
        assert!(text.contains("`s1.q3: speed` is no"), "{text}");
        assert!(text.contains("q3"), "{text}");
        panel.tell("specialists-2", "s1.q3: state\n");
        let first = searched(panel.goes(&all_well));
        let mut by: Vec<&str> = (first.coverage.iter())
            .filter(|it| it.what == Obligation::Carried(id.clone()))
            .map(|it| it.reviewer.as_str())
            .collect();
        by.sort_unstable();
        assert_eq!(by, ["epic-generic", "epic-state"]);

        // The next round of the cycle knows it.
        panel.asked.lock().expect("asked").clear();
        let second = panel.round((&[first], ledger()), &runs_on, &all_well);
        searched(second.expect("a round"));
        assert!(panel.asked.lock().expect("asked").is_empty());
    }

    /// What a PR says of itself shows an item that asks for those words, and shows
    /// nothing of an unchecked repair (I-Gate-1).
    #[test]
    fn a_prs_own_words_show_nothing_of_its_code() {
        let none = "code none: nowhere\ntest none: nowhere\n";
        for (fact, more, is_seen) in [
            (
                "the description of the pull request names no order",
                "",
                true,
            ),
            ("the repair of the lost order was not checked", "", false),
            ("the repair of the lost order was not checked", none, false),
        ] {
            let item = Obligation::Carried(ItemId::new("s1.q3").expect("id"));
            let mut panel = Panel::new(
                200,
                vec![Carried {
                    prs: Vec::new(),
                    id: ItemId::new("s1.q3").expect("id"),
                    step: Some("s1".to_owned()),
                    demands: None,
                    what: Handed::Named(fact.to_owned()),
                }],
            );
            let change = &mut panel.epic.snapshot.gathered.changes[0];
            change.description = "It is repaired".to_owned();
            let pr = description_file(&change.pr);
            panel.tell("specialists", "s1.q3: state\n");
            let says = |_: &CallId, _: &Launch, stage: &Path| {
                let mut said = finds(stage, 0, &|line| !line.contains("The item `"));
                let assigned = file(stage, "assigned.md");
                let own = assigned.lines().find(|it| it.contains("The item `"));
                if let Some((number, _)) = own.and_then(|it| it.split_once(": ")) {
                    let own = format!("{number}: holds\ncontract {pr}:1: it says so\n{more}read: ");
                    said.answer = said.answer.replace("read: ", &own);
                }
                said
            };
            let found = searched(panel.goes(&says));
            let own = found.coverage.iter().filter(|it| it.what == item);
            let own: Vec<bool> = own
                .map(|it| matches!(it.result, Examined::Yes { .. }))
                .collect();
            assert!(
                own.contains(&is_seen) && !own.contains(&!is_seen),
                "{fact}: {own:?}"
            );
        }
    }
}
