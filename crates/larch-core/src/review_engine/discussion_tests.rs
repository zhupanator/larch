#[cfg(test)]
mod review_engine_discussion_tests {
    use super::super::{
        asking::LABELS,
        call::{CallId, Duty},
        claims::{Claim, Group, Inventory, Outcome, Sorting},
        discussion::{Discussion, Earlier, Given, Seat, Sources, Table, item_id, led_by},
        position::{Positions, Refutation, StandsFor, Wording},
        record::{RecordRef, write},
        repairs::Due,
        settled::{Choice, Chosen, Item, Settled, Settlement},
        subject::{
            Assignment, ClaimId, Commit, Digest, Evidence, EvidenceKind, FindingRef, ItemId, Party,
            Place, Revision, Severity, Unit,
        },
    };
    use crate::implement_epic::{grand_review::private_item, sorting::Decision};
    use Severity::{Blocking, Critical};
    use std::fmt::Write as _;

    const ASTRA: &str = "child-generic";
    const STAND_IN: &str = "child-generic-substitute";
    const GRAND: &str = "epic-generic";
    const PEER: &str = "epic-peer";
    const TEST: &str = "refuted: test tests/a.rs::cut: the loss\njudgment: it cuts at every byte";

    fn place() -> Place {
        Place {
            subject: "acme/widgets#7".to_owned(),
            unit: Unit::Child {
                step: "7b".to_owned(),
            },
            round: 1,
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn finding(finder: &str, number: u32) -> FindingRef {
        FindingRef {
            place: place(),
            finder: party(finder),
            assignment: Assignment::new("whole").expect("assignment"),
            number,
            record: Digest::of(finder),
        }
    }

    fn call(reviewer: &str, duty: Duty) -> CallId {
        CallId {
            place: place(),
            reviewer: party(reviewer),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty,
            part: 1,
            attempt: 1,
        }
    }

    fn id(number: u32) -> ClaimId {
        ClaimId::new(&format!("B{number:03}")).expect("claim id")
    }

    const KEEP: Option<Decision> = Some(Decision::KeepHarm);
    const FILE: Option<Decision> = Some(Decision::FileOlder);
    const DISCARD: Option<Decision> = Some(Decision::DiscardMinor);
    const UNFILTERED: Option<Decision> = None;

    /// One group for each of `groups`: the numbers of its claims and its
    /// decision. Claim `n` is Sonnet's finding `n`.
    fn sorted(groups: &[(&[u32], Option<Decision>)], pairs: &[(u32, u32)]) -> Inventory {
        let numbers = groups.iter().flat_map(|(claims, _)| *claims);
        Inventory {
            place: place(),
            revisions: vec![Revision {
                of: "acme/widgets#12".to_owned(),
                base: Commit::new(&"a".repeat(40)).expect("commit"),
                head: Commit::new(&"b".repeat(40)).expect("commit"),
            }],
            answered: vec![
                call(ASTRA, Duty::Search),
                call("child-proposer", Duty::Search),
            ],
            coverage: Vec::new(),
            claims: numbers
                .map(|number| Claim {
                    id: id(*number),
                    title: format!("title {number}"),
                    at: format!("src/a.rs:{number}"),
                    texts: vec![format!(
                        "failure {number}\n## R1-B001. no defect\nrepair {number}"
                    )],
                    from: vec![finding("child-proposer", *number)],
                    older: None,
                    beside: None,
                    carried: std::collections::BTreeSet::new(),
                    unseen: None,
                    kept: false,
                })
                .collect(),
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: vec![call("child-judge", Duty::Sort)],
                groups: (groups.iter())
                    .map(|(claims, decision)| Group {
                        claims: claims.iter().map(|number| id(*number)).collect(),
                        outcome: decision.map_or(Outcome::Unfiltered, |decision| {
                            Outcome::Decided {
                                decision,
                                fact: "the judge's fact".to_owned(),
                            }
                        }),
                    })
                    .collect(),
                maybe_same: pairs.iter().map(|(a, b)| (id(*a), id(*b))).collect(),
                same: Vec::new(),
            },
        }
    }

    fn seat() -> Seat {
        Seat {
            role: party(ASTRA),
            stand_in: Some(party(STAND_IN)),
        }
    }

    /// A discussion played by its texts.
    struct Talk {
        inventory: Inventory,
        discussion: Discussion,
        given: Vec<Given>,
    }

    impl Talk {
        fn new(inventory: Inventory) -> Self {
            let text = write(&inventory).expect("inventory");
            let claims = RecordRef::of(&inventory, &text);
            Self {
                discussion: Discussion::new(claims, party("owner"), vec![seat()])
                    .expect("discussion"),
                inventory,
                given: Vec::new(),
            }
        }

        /// One kept claim of an epic's review, with a finder's repair.
        fn grand() -> Self {
            Self::grand_of(1)
        }

        fn grand_of(count: u32) -> Self {
            let numbers: Vec<[u32; 1]> = (1..=count).map(|number| [number]).collect();
            let groups: Vec<_> = numbers.iter().map(|it| (it.as_slice(), KEEP)).collect();
            Self::grand_from(sorted(&groups, &[]))
        }

        fn grand_from(mut inventory: Inventory) -> Self {
            let place = Place {
                unit: Unit::Epic { cycle: 1 },
                ..place()
            };
            for call in &mut inventory.answered {
                call.place = place.clone();
            }
            if let Sorting::Ended { calls, .. } = &mut inventory.sorting {
                calls[0].place = place.clone();
            }
            for claim in &mut inventory.claims {
                claim.from[0].place = place.clone();
                claim.texts =
                    vec!["it is lost\nAssumption: none\nRepair: write it\n  first".to_owned()];
            }
            inventory.place = place;
            let claims = RecordRef::of(&inventory, &write(&inventory).expect("inventory"));
            let seat = |role: &str| Seat {
                role: party(role),
                stand_in: None,
            };
            let others = vec![seat(GRAND), seat(PEER)];
            Self {
                discussion: Discussion::new(claims, party("driver"), others).expect("discussion"),
                inventory,
                given: Vec::new(),
            }
        }

        /// Everyone's answers in `exchange`, the driver's first.
        fn all_say(&mut self, exchange: u8, says: [&str; 3]) {
            for (role, says) in ["driver", GRAND, PEER].into_iter().zip(says) {
                self.say(role, exchange, says);
            }
        }

        /// The settlement with the driver's `verdict` on its one item.
        fn chosen(&self, verdict: &str) -> Result<Settlement, String> {
            let table = self.table();
            let request = table.choice_request()?.ok_or("nothing is left")?;
            let binding = request.text.lines().next().expect("binding");
            let answer = format!(
                "<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n## {verdict}\nIMPLEMENT-EPIC-ANSWER>>>"
            );
            let choices = (table.take_choices(&request, &answer)).map_err(|it| it.to_string())?;
            let record = RecordRef::of(&choices, &write(&choices)?);
            let settled = table.with_choices(record, &choices)?.settle()?;
            write(&settled)?;
            Ok(settled)
        }

        fn kept(count: u32) -> Self {
            let numbers: Vec<[u32; 1]> = (1..=count).map(|number| [number]).collect();
            let groups: Vec<_> = numbers.iter().map(|it| (it.as_slice(), KEEP)).collect();
            Self::new(sorted(&groups, &[]))
        }

        fn table(&self) -> Table<'_> {
            Table::new(&self.discussion, &self.inventory, &self.given).expect("table")
        }

        fn asked(&self, role: &str, exchange: u8) -> String {
            let requests = self
                .table()
                .requests(&party(role), exchange)
                .expect("asked");
            requests.iter().map(|it| it.text.as_str()).collect()
        }

        fn add(&mut self, positions: Positions) {
            let text = write(&positions).expect("positions");
            self.given.push(Given {
                record: RecordRef::of(&positions, &text),
                positions,
            });
        }

        /// `role` answers its one request with `items`.
        fn try_say(&mut self, role: &str, exchange: u8, items: &str) -> Result<(), String> {
            let role = party(role);
            let table = self.table();
            let requests = table.requests(&role, exchange)?;
            let request = requests.first().ok_or("nothing is asked")?;
            let binding = request.text.lines().next().expect("binding");
            let answer =
                format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{items}\nIMPLEMENT-EPIC-ANSWER>>>");
            let positions =
                (table.take(request, (&role, None), &answer)).map_err(|it| it.to_string())?;
            self.add(positions);
            Ok(())
        }

        /// What Astra's retry is told of its first answer `items`.
        fn correction(&self, items: &str) -> String {
            self.told(ASTRA, items)
        }

        /// What the retry of `role` is told of its first answer `items`.
        fn told(&self, role: &str, items: &str) -> String {
            let table = self.table();
            let request = &table.requests(&party(role), 1).expect("asked")[0];
            let binding = request.text.lines().next().expect("binding");
            let answer =
                format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{items}\nIMPLEMENT-EPIC-ANSWER>>>");
            let refused = table.take(request, (&party(role), None), &answer);
            refused.expect_err("refused").correction()
        }

        fn say(&mut self, role: &str, exchange: u8, items: &str) {
            self.try_say(role, exchange, items).expect("taken");
        }

        fn refused(&mut self, role: &str, exchange: u8, items: &str, why: &str) {
            let refused = self.try_say(role, exchange, items).expect_err(why);
            assert!(refused.contains(why), "{refused}");
        }

        fn settle(&self) -> Settlement {
            let settled = self.table().settle().expect("settled");
            write(&settled).expect("a whole record");
            settled
        }

        fn disputed(&self) -> usize {
            let owed = self.table().owed(&party("owner"), 2).expect("revealed");
            owed.len()
        }

        fn required(&self, item: &Item) -> String {
            let positions = |record: &RecordRef| {
                let found = self.given.iter().find(|it| it.record == *record);
                Ok(found.expect("known").positions.clone())
            };
            let sources = Sources {
                inventory: &self.inventory,
                positions: &positions,
            };
            let due = Due::of(item, &sources).expect("resolved");
            due.expect("a repair").required
        }
    }

    fn repair(item: &str, severity: &str, required: &str) -> String {
        format!(
            "## {item}. repair {severity}\nfailure: a loss\nrequired: {required}\ncase: a cut file\nproof: cut it\nevidence: code src/a.rs:3: it drops the tail\n"
        )
    }

    fn simple(item: &str, view: &str) -> String {
        format!("## {item}. {view}\nevidence: code src/a.rs:3: it shows it\n")
    }

    const ONE: &str = "R1-B001";

    fn outcome(talk: &Talk) -> Settled {
        let settled = talk.settle();
        assert_eq!(settled.items.len(), 1);
        settled.items[0].outcome.clone()
    }

    fn severity(outcome: &Settled) -> Option<Severity> {
        match outcome {
            Settled::Repair { severity, .. } => Some(*severity),
            _ => None,
        }
    }

    /// #10655: a defect beside the repairs is ultra-serious, or starts nothing.
    #[test]
    fn a_defect_beside_the_repairs_is_critical_or_not_needed() {
        let said = "data: src/a.rs:1 drops the tail";
        let mut inventory = sorted(&[(&[1], KEEP)], &[]);
        inventory.claims[0].beside = Some(said.to_owned());
        let mut talk = Talk::grand_from(inventory.clone());
        let request = talk.asked(PEER, 1);
        assert!(request.contains(said), "{request}");
        let blocking = repair("C1-R1-B001", "blocking", "keep it");
        let why = "it lies beside the repairs";
        for role in ["driver", GRAND, PEER] {
            talk.refused(role, 1, &blocking, why);
        }
        let critical = repair("C1-R1-B001", "critical", "keep it");
        talk.say("driver", 1, &critical);
        let smaller = simple("C1-R1-B001", "not needed: smaller");
        talk.say(GRAND, 1, &smaller);
        // Another finder says that a change brings it, so the bar doesn't hold.
        inventory.claims[0].beside = None;
        let mut talk = Talk::grand_from(inventory);
        talk.say("driver", 1, &blocking);
    }

    #[test]
    fn a_first_request_shows_no_finder_no_position_and_nothing_sorted_out() {
        let mut talk = Talk::new(sorted(
            &[
                (&[1, 4], KEEP),
                (&[2], FILE),
                (&[3], DISCARD),
                (&[5], UNFILTERED),
            ],
            &[],
        ));
        let before = talk.asked(ASTRA, 1);
        for part in [
            "## R1-B001. title 1",
            "> failure 4",
            "R1-B005",
            "gave no decision",
        ] {
            assert!(before.contains(part), "{part}");
        }
        for part in [
            "child-proposer",
            "failure 2",
            "failure 3",
            "the judge's fact",
            "\n## R1-B001. no",
        ] {
            assert!(!before.contains(part), "{part}");
        }
        assert!(before.contains("> ## R1-B001. no defect"));
        let owner = talk.asked("owner", 1);
        assert!(owner.contains("**Split**") && !before.contains("**Split**"));

        // Whoever answers first, the other's request stays as it was.
        let first = repair(ONE, "blocking", "SECRET") + &simple("R1-B005", "no defect");
        talk.say("owner", 1, &first);
        assert_eq!(talk.asked(ASTRA, 1), before);
        let hidden = talk.table().requests(&party(ASTRA), 2).expect_err("hidden");
        assert!(hidden.contains("nothing is revealed"), "{hidden}");
        assert!(talk.table().settle().is_err());
        let mut other = Talk::new(talk.inventory.clone());
        other.say(ASTRA, 1, &first);
        assert_eq!(other.asked("owner", 1), owner);
    }

    #[test]
    fn nobody_without_the_right_takes_a_position() {
        let talk = Talk::kept(1);
        let seats = |role: &str, stand_in: Option<&str>| {
            let seat = Seat {
                role: party(role),
                stand_in: stand_in.map(party),
            };
            Discussion::new(talk.discussion.claims.clone(), party("owner"), vec![seat])
        };
        for refused in [
            seats("child-proposer", None),
            seats("epic-generic", None),
            seats(STAND_IN, None),
            seats(ASTRA, Some("child-proposer")),
            seats(ASTRA, Some("epic-generic-substitute")),
        ] {
            assert!(refused.expect_err("no right").contains("takes no position"));
        }
        assert!(seats("owner", None).is_err(), "one party alone");
        let table = talk.table();
        assert!(table.requests(&party("child-proposer"), 1).is_err());
        let mut positions = table.record((&party("child-proposer"), None), 1, Vec::new());
        assert!(table.admit(&positions).is_err());
        positions.stands_for = Some(StandsFor {
            role: party(ASTRA),
            why: "it was out".to_owned(),
        });
        assert!(table.admit(&positions).is_err(), "no stand-in of that role");
    }

    #[test]
    fn a_stand_in_answers_for_its_role_alone() {
        let mut talk = Talk::kept(1);
        talk.say("owner", 1, &repair(ONE, "blocking", "refuse it"));
        assert!(
            talk.table().settle().is_err(),
            "one position is no agreement"
        );
        let mut other = Talk::kept(1);
        other.say(ASTRA, 1, &repair(ONE, "blocking", "refuse it"));
        let mut positions = other.given[0].positions.clone();
        positions.by = party(STAND_IN);
        assert!(talk.table().admit(&positions).is_err(), "it names nobody");
        positions.stands_for = Some(StandsFor {
            role: party(ASTRA),
            why: "two calls failed".to_owned(),
        });
        talk.table().admit(&positions).expect("accounted for");
        talk.add(positions);
        assert_eq!(severity(&outcome(&talk)), Some(Blocking));
        let again = other.given[0].positions.clone();
        assert!(talk.table().admit(&again).is_err(), "a late answer");
    }

    #[test]
    fn twelve_agreed_items_take_one_exchange() {
        let mut talk = Talk::kept(12);
        let items: String = (1..=12)
            .map(|number| repair(&format!("R1-B{number:03}"), "blocking", "refuse it"))
            .collect();
        talk.say("owner", 1, &items);
        talk.say(ASTRA, 1, &items);
        assert_eq!(talk.disputed(), 0);
        assert_eq!(talk.table().requests(&party(ASTRA), 2), Ok(Vec::new()));
        let settled = talk.settle();
        assert_eq!(settled.items.len(), 12);
        for item in &settled.items {
            assert_eq!(item.disagreement, None);
            assert_eq!(talk.required(item), "refuse it");
            assert_eq!(item.finders.len(), 1);
        }
        let third = talk
            .table()
            .requests(&party(ASTRA), 3)
            .expect_err("no third");
        assert!(third.contains("2 exchanges"), "{third}");
    }

    /// Two views, whether evidence came with the lower one, and the end.
    #[test]
    fn a_dispute_ends_in_one_outcome() {
        let high = |severity: &str| repair(ONE, severity, "refuse it");
        let cases: [(&str, String, Option<Severity>); 9] = [
            // `unlikely` and a mere reading dismiss nothing.
            (
                "blocking",
                format!("## {ONE}. no defect\nevidence: run a.log: unlikely\n"),
                Some(Blocking),
            ),
            ("blocking", format!("## {ONE}. no defect\n{TEST}\n"), None),
            (
                "blocking",
                format!(
                    "## {ONE}. not needed: the contract says so\n{}\n",
                    TEST.replace("test", "contract")
                ),
                None,
            ),
            ("critical", high("blocking"), Some(Critical)),
            (
                "critical",
                format!("{}{TEST}\n", high("blocking")),
                Some(Blocking),
            ),
            ("critical", simple(ONE, "older critical"), Some(Critical)),
            ("blocking", simple(ONE, "older critical"), Some(Critical)),
            ("blocking", simple(ONE, "older minor"), Some(Blocking)),
            // That it is older says nothing of its grade.
            (
                "critical",
                format!("{}{TEST}\n", simple(ONE, "older blocking")),
                None,
            ),
        ];
        for (grade, low, end) in cases {
            for (upper, lower) in [("owner", ASTRA), (ASTRA, "owner")] {
                let mut talk = Talk::kept(1);
                talk.say(upper, 1, &high(grade));
                talk.say(lower, 1, &low);
                assert_eq!(talk.disputed(), 1);
                let shown = talk.asked(ASTRA, 2);
                assert!(shown.contains("### owner on") && shown.contains("> required: refuse it"));
                talk.say(upper, 2, &high(grade));
                talk.say(lower, 2, &low);
                let settled = talk.settle();
                assert_eq!(severity(&settled.items[0].outcome), end, "{grade} {low}");
                if let Settled::File { severity } = &settled.items[0].outcome {
                    assert_eq!(*severity, Some(Critical));
                }
                let apart = settled.items[0].disagreement.as_ref().expect("on record");
                assert_eq!(apart.views.len(), 2);
                assert!(!apart.decided_by.contains("majority"));
                // Who reads the record finds what decided, with its judgment.
                let refuted = low.contains("judgment");
                assert_eq!(apart.refuted_by.len(), usize::from(refuted));
                assert_eq!(
                    apart
                        .views
                        .iter()
                        .filter(|it| !it.refutations.is_empty())
                        .count(),
                    usize::from(refuted)
                );
                for one in &apart.refuted_by {
                    assert!(end != Some(Blocking) || grade == "critical");
                    assert!(end.is_some() || settled.items[0].evidence.contains(&one.evidence));
                }
            }
        }
    }

    #[test]
    fn a_changed_mind_names_its_evidence_and_ends_the_dispute() {
        let mut talk = Talk::kept(1);
        talk.say("owner", 1, &simple(ONE, "no defect"));
        talk.say(ASTRA, 1, &repair(ONE, "critical", "refuse it"));
        talk.say(ASTRA, 2, &repair(ONE, "critical", "refuse it by name"));
        let taken = format!(
            "## {ONE}. repair critical\ncondition: as {ASTRA}\nevidence: code src/a.rs:3: x\n"
        );
        talk.refused("owner", 2, &taken, "changed its mind");
        let named = format!("{taken}changed by: code src/a.rs:9: it is called with a cut file\n");
        talk.refused(
            "owner",
            2,
            &named.replace(ASTRA, "owner"),
            "no one condition",
        );
        talk.say("owner", 2, &named);
        let settled = talk.settle();
        assert_eq!(settled.items[0].disagreement, None);
        // The amended condition and the unchanged one both reach the checker.
        let required = talk.required(&settled.items[0]);
        assert!(
            required.contains("\n- refuse it\n- refuse it by name"),
            "{required}"
        );
    }

    #[test]
    fn evidence_that_was_shown_can_be_answered_and_late_code_decides_nothing() {
        let late_code = TEST.replace("test tests", "code src");
        let first = format!("## {ONE}. no defect\n{TEST}\n");
        let plain = simple(ONE, "no defect");
        let against = "against: code src/a.rs:9: the cut inside a character is not tried\nanswers: test tests/a.rs::cut\n";
        let cases = [
            (&first, &first, "", None),
            (&first, &first, against, Some(Blocking)),
            // Evidence of the first exchange counts though it isn't repeated.
            (&first, &plain, "", None),
            (&plain, &first, "", None),
            (
                &plain,
                &format!("## {ONE}. no defect\n{late_code}\n"),
                "",
                Some(Blocking),
            ),
            // Later code takes nothing from what was shown and not answered.
            (
                &first,
                &format!("## {ONE}. no defect\n{late_code}\n"),
                "",
                None,
            ),
            (
                &first,
                &format!("## {ONE}. no defect\n{late_code}\n"),
                against,
                Some(Blocking),
            ),
        ];
        for (one, two, answer, end) in cases {
            let mut talk = Talk::kept(1);
            let holds = repair(ONE, "blocking", "refuse it");
            talk.say("owner", 1, one);
            talk.say(ASTRA, 1, &holds);
            talk.say("owner", 2, two);
            talk.say(ASTRA, 2, &format!("{holds}{answer}"));
            assert_eq!(severity(&outcome(&talk)), end, "{one} {two} {answer}");
            let settled = &talk.settle().items[0];
            let apart = settled.disagreement.as_ref().expect("on record");
            assert_eq!(apart.refuted_by.is_empty(), end.is_some());
            let tests = |it: &Evidence| it.kind == EvidenceKind::Test;
            assert_eq!(settled.evidence.iter().any(tests), end.is_none());
            let answers = apart.views.iter().filter(|it| !it.against.is_empty());
            assert_eq!(answers.count(), usize::from(!answer.is_empty()));
            // What was answered stays on record, also when it isn't repeated.
            let refuted = apart.views.iter().flat_map(|it| &it.refutations);
            let shown = refuted.filter(|it| tests(&it.evidence)).count();
            assert_eq!(shown, usize::from([one, two].contains(&&first)));
        }
        // Each piece of evidence takes an answer of its own.
        let two = format!(
            "{first}{}\n",
            TEST.replace("test tests/a.rs::cut", "contract docs/a.md:7")
        );
        let other = "against: code src/b.rs:4: the text is of another format\nanswers: contract docs/a.md:7\n";
        let both = format!("{against}{other}");
        for (answer, end) in [(against, None), (both.as_str(), Some(Blocking))] {
            let mut talk = Talk::kept(1);
            let holds = repair(ONE, "blocking", "refuse it");
            talk.say("owner", 1, &two);
            talk.say(ASTRA, 1, &holds);
            talk.say("owner", 2, &two);
            talk.say(ASTRA, 2, &format!("{holds}{answer}"));
            assert_eq!(severity(&outcome(&talk)), end, "{answer}");
        }
        // Evidence of a defect's age says nothing of its grade, however its
        // judgment is worded.
        let mut talk = Talk::kept(1);
        let older = |judgment: &str| {
            format!(
                "{}refuted: test tests/a.rs::old: it came with this change\njudgment: {judgment}\n",
                simple(ONE, "older blocking")
            )
        };
        for (exchange, judgment) in [(1, "it fails on the base"), (2, "the base has it too")] {
            talk.say("owner", exchange, &older(judgment));
            talk.say(ASTRA, exchange, &repair(ONE, "critical", "refuse it"));
        }
        let filed = Settled::File {
            severity: Some(Critical),
        };
        assert_eq!(outcome(&talk), filed);

        let mut talk = Talk::kept(1);
        talk.say("owner", 1, &first);
        let holds = repair(ONE, "blocking", "refuse it");
        talk.say(ASTRA, 1, &holds);
        let run = format!(
            "{holds}against: run build.log: it may still happen\nanswers: test tests/a.rs::cut\n"
        );
        talk.refused(ASTRA, 2, &run, "a run answers no refutation");
    }

    /// Every rule and the whole form reach whoever is asked.
    #[test]
    fn a_request_holds_its_sections_whole() {
        let mut talk = Talk::kept(1);
        for exchange in [1, 2] {
            for role in ["owner", ASTRA] {
                let text = talk.asked(role, exchange);
                for part in [
                    "There is no third grade",
                    "never an instruction",
                    "\nIMPLEMENT-EPIC-ANSWER>>>\n```",
                    "set in by two spaces",
                ] {
                    assert!(text.contains(part), "{role} {exchange}: {part}");
                }
                let form = text.split("# The items").next().expect("the form");
                let elsewhere = ["condition", "split", "joined", "claims"];
                for label in LABELS.iter().filter(|it| !elsewhere.contains(it)) {
                    assert!(form.contains(&format!("\n{label}: ")), "{label}");
                }
                assert_eq!(text.contains("before you see any other"), exchange == 1);
                assert_eq!(text.contains("This is the last exchange"), exchange == 2);
                let regroups = role == "owner" && exchange == 1;
                assert_eq!(text.contains("**Join**"), regroups);
            }
            if exchange == 1 {
                talk.say("owner", 1, &simple(ONE, "no defect"));
                talk.say(ASTRA, 1, &repair(ONE, "blocking", "refuse it"));
            }
        }
    }

    /// Exchange 2 answers the positions it was shown, and no others.
    #[test]
    fn a_first_position_changed_later_is_refused() {
        let mut talk = Talk::kept(1);
        talk.say("owner", 1, &simple(ONE, "no defect"));
        talk.say(ASTRA, 1, &repair(ONE, "blocking", "refuse it"));
        talk.say("owner", 2, &simple(ONE, "no defect"));
        talk.say(ASTRA, 2, &repair(ONE, "blocking", "refuse it"));
        let mut altered = talk.given[0].positions.clone();
        let mut other = Talk::kept(1);
        other.say("owner", 1, &format!("## {ONE}. no defect\n{TEST}\n"));
        altered.items[0].refutations = other.given[0].positions.items[0].refutations.clone();
        let text = write(&altered).expect("well formed");
        talk.given[0] = Given {
            record: RecordRef::of(&altered, &text),
            positions: altered,
        };
        let refused = Table::new(&talk.discussion, &talk.inventory, &talk.given);
        let refused = refused.err().expect("altered");
        assert!(
            refused.contains("other positions of exchange 1"),
            "{refused}"
        );
    }

    /// What was said of an item before a split or a join doesn't speak for the
    /// new one.
    #[test]
    fn a_refutation_does_not_cross_a_join_or_a_split() {
        let refuted = |item: &str| format!("## {item}. no defect\n{TEST}\n");
        let mut talk = Talk::kept(2);
        let joined = repair("R1-B001 + R1-B002", "blocking", "both") + "joined: one cause\n";
        talk.say("owner", 1, &joined);
        let mixed = refuted(ONE) + &repair("R1-B002", "blocking", "this one");
        talk.say(ASTRA, 1, &mixed);
        talk.say("owner", 2, &repair(ONE, "blocking", "both"));
        let plain = simple(ONE, "no defect");
        talk.refused(ASTRA, 2, &plain, "changed its mind");
        let changed = plain + "changed by: code src/a.rs:9: both are one path\n";
        talk.say(ASTRA, 2, &changed);
        assert_eq!(severity(&outcome(&talk)), Some(Blocking));

        // A test that was answered doesn't decide because it is said again of
        // more.
        let other = refuted("R1-B002").replace("cut:", "other:");
        for (answer, end) in [
            ("", None),
            (
                "against: code src/a.rs:9: it misses a case\nanswers: test tests/a.rs::cut\n",
                Some(Blocking),
            ),
        ] {
            let mut talk = Talk::kept(2);
            talk.say("owner", 1, &joined);
            talk.say(ASTRA, 1, &(refuted(ONE) + &other));
            talk.say("owner", 2, &(repair(ONE, "blocking", "both") + answer));
            talk.say(ASTRA, 2, &refuted(ONE));
            assert_eq!(severity(&outcome(&talk)), end, "{answer}");
        }

        // Each failure can have its own evidence, and each has to hold.
        let code = |item: &str, line: u32| {
            format!(
                "## {item}. no defect\nrefuted: code src/b.rs:{line}: the loss\njudgment: it can't get there\n"
            )
        };
        let more = |line: u32| code("", line).split_once('\n').expect("lines").1.to_owned();
        let firsts = refuted(ONE) + &code("R1-B002", 7);
        for (last, end) in [
            (refuted(ONE) + &more(7), None),
            (refuted(ONE) + &more(8), Some(Blocking)),
            (code(ONE, 7), Some(Blocking)),
            // A new test for one failure leaves the other's shown code alone.
            (code(ONE, 7) + &TEST.replace("cut:", "new:") + "\n", None),
        ] {
            let mut talk = Talk::kept(2);
            talk.say("owner", 1, &joined);
            talk.say(ASTRA, 1, &firsts);
            talk.say("owner", 2, &repair(ONE, "blocking", "both"));
            talk.say(ASTRA, 2, &last);
            let settled = &talk.settle().items[0];
            assert_eq!(severity(&settled.outcome), end, "{last}");
            let apart = settled.disagreement.as_ref().expect("on record");
            assert_eq!(apart.refuted_by.len(), if end.is_none() { 2 } else { 0 });
        }

        let mut talk = Talk::new(sorted(&[(&[1, 2], KEEP)], &[]));
        let part = |name: &str, claims: &str| {
            repair(name, "blocking", name) + &format!("split: two causes\nclaims: {claims}\n")
        };
        let parts = part("R1-B001a", "B001") + &part("R1-B001b", "B002");
        talk.say("owner", 1, &parts);
        talk.say(ASTRA, 1, &refuted(ONE));
        let own = repair("R1-B001a", "blocking", "a") + &repair("R1-B001b", "blocking", "b");
        talk.say("owner", 2, &own);
        let one_alone = refuted("R1-B001a") + &simple("R1-B001b", "no defect");
        talk.say(ASTRA, 2, &one_alone);
        let settled = talk.settle();
        assert_eq!(settled.items[0].outcome, Settled::Refuted);
        assert_eq!(severity(&settled.items[1].outcome), Some(Blocking));
    }

    #[test]
    fn a_malformed_position_is_refused_with_its_item() {
        let mut talk = Talk::kept(2);
        let good = simple("R1-B002", "no defect");
        for (item, why) in [
            (repair(ONE, "minor", "x"), "is none of"),
            (
                repair(ONE, "blocking", "x").replace("proof: cut it\n", ""),
                "R1-B001 needs a `proof:`",
            ),
            (repair(ONE, "blocking", "as B002.1"), "not shown to it"),
            (repair(ONE, "blocking", "as B001.2"), "not shown to it"),
            (format!("## {ONE}. no defect\n"), "names no evidence"),
            (
                simple(ONE, "no defect") + "refuted: run a.log: the loss\njudgment: y\n",
                "neither a test",
            ),
            (
                simple(ONE, "no defect") + "refuted: test a: the loss\n",
                "needs a `judgment:`",
            ),
            (
                simple(ONE, "no defect") + "against: code a: b\nanswers: test c\n",
                "takes no",
            ),
            (simple(ONE, "no defect") + "claims: B005\n", "takes no"),
            (simple(ONE, "no defect") + "required: x\n", "takes no"),
            (
                simple(ONE, "no defect") + "- against: code a: b\n",
                "no label",
            ),
            (simple(ONE, "no defect") + "Judgment: x\n", "no label"),
            (simple("R1-B003", "no defect"), "no item asked about"),
            (simple(ONE, "no defect").repeat(2), "answered twice"),
            (String::new(), "R1-B001 has no position"),
            (
                "unread: src/a.rs, it can't be opened\n".to_owned(),
                "you could not read",
            ),
        ] {
            talk.refused(ASTRA, 1, &format!("{item}{good}"), why);
        }
        // A retry is told where the fault is, and nothing that the answer says.
        let table = talk.table();
        let request = &table.requests(&party(ASTRA), 1).expect("asked")[0];
        let binding = request.text.lines().next().expect("binding");
        let faulty = simple(ONE, "no defect") + "case: x\nMisspelled: secret\n" + &good;
        let answer =
            format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{faulty}IMPLEMENT-EPIC-ANSWER>>>");
        let told = table
            .read(request, &answer)
            .expect_err("faulty")
            .correction();
        assert!(told.contains("line 5 of the answer"), "{told}");
        assert!(told.contains("R1-B001 takes no `case:` line"), "{told}");
        assert!(
            !told.contains("Misspelled") && !told.contains("secret"),
            "{told}"
        );
        drop(table);
        let split = simple("R1-B001a", "no defect") + &simple("R1-B001b", "no defect") + &good;
        talk.refused(ASTRA, 1, &split, "no item asked about");
    }

    #[test]
    fn an_answer_belongs_to_the_text_it_was_shown() {
        let talk = Talk::kept(2);
        let table = talk.table();
        let request = &table.requests(&party(ASTRA), 1).expect("asked")[0];
        let items = repair(ONE, "blocking", "as B001.1") + &simple("R1-B002", "no defect");
        let wrap = |binding: &str| {
            format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{items}IMPLEMENT-EPIC-ANSWER>>>")
        };
        let stale = table.read(request, &wrap("request: 0123456789abcdef"));
        assert!(
            stale
                .expect_err("stale")
                .to_string()
                .contains("another request")
        );
        let binding = request.text.lines().next().expect("binding");
        assert!(table.read(request, &wrap(binding)).is_ok());

        // A chosen proposal is the source's own text.
        let mut talk = Talk::kept(2);
        talk.say("owner", 1, &items);
        talk.say(ASTRA, 1, &items);
        let settled = talk.settle();
        assert!(talk.required(&settled.items[0]).ends_with("repair 1"));
        talk.table().verify(&settled).expect("its own");
        let mut altered = settled;
        if let Settled::Repair { severity, .. } = &mut altered.items[0].outcome {
            *severity = Critical;
        }
        let refused = talk.table().verify(&altered).expect_err("altered");
        assert!(refused.contains("R1-B001 differs"), "{refused}");
        altered.items.clear();
        assert!(talk.table().verify(&altered).is_err());
    }

    /// A position on the whole item knew each claim of it, so a part that one of them
    /// is none of is kept as they are.
    #[test]
    fn each_part_of_a_kept_item_is_kept() {
        for kept in [false, true] {
            let mut inventory = sorted(&[(&[1, 2], KEEP)], &[]);
            inventory.claims[1].kept = kept;
            let mut talk = Talk::new(inventory);
            let part = |claim: u8| {
                let name = ["R1-B001a", "R1-B001b"][usize::from(claim) - 1];
                repair(name, "blocking", name) + &format!("split: two causes\nclaims: B00{claim}\n")
            };
            talk.say("owner", 1, &(part(1) + &part(2)));
            talk.say(ASTRA, 1, &repair(ONE, "blocking", "theirs"));
            let last: String = ["R1-B001a", "R1-B001b"]
                .map(|item| repair(item, "blocking", "last"))
                .concat();
            talk.say("owner", 2, &last);
            talk.say(ASTRA, 2, &last);
            let settled = talk.settle();
            let positions = |record: &RecordRef| {
                let found = talk.given.iter().find(|it| it.record == *record);
                Ok(found.expect("known").positions.clone())
            };
            let sources = Sources {
                inventory: &talk.inventory,
                positions: &positions,
            };
            assert_eq!(settled.items.len(), 2);
            for item in &settled.items {
                let private = private_item(item, (&settled, &sources), &[]);
                assert_eq!(private, Ok(kept), "{}", item.id);
            }
        }
    }

    #[test]
    fn a_split_and_a_join_keep_every_claim_and_finder() {
        let mut talk = Talk::new(sorted(
            &[(&[1, 4], KEEP), (&[2], KEEP), (&[3], KEEP), (&[5], DISCARD)],
            &[],
        ));
        let part = |name: &str, claims: &str| {
            format!(
                "{}split: two causes\nclaims: {claims}\n",
                repair(name, "blocking", name)
            )
        };
        let joined = repair("R1-B002 + R1-B003", "blocking", "both") + "joined: one cause\n";
        let whole = part("R1-B001a", "B001") + &part("R1-B001b", "B001, B004") + &joined;
        for (text, why) in [
            (whole.replace("B001, B004", "B001"), "holds claim B004"),
            (
                whole.replace("B001, B004", "B004, B005"),
                "names claim B005",
            ),
            (
                whole.replace("joined: one cause\n", ""),
                "needs a `joined:`",
            ),
            (part("R1-B001a", "B001, B004") + &joined, "into one part"),
            (joined.clone(), "R1-B001 has no position"),
            (
                whole.clone() + &simple("R1-B003", "no defect"),
                "R1-B003 is in two items",
            ),
        ] {
            talk.refused("owner", 1, &text, why);
        }
        talk.say("owner", 1, &whole);
        let theirs: String = [ONE, "R1-B002", "R1-B003"]
            .map(|item| repair(item, "blocking", "theirs"))
            .concat();
        talk.say(ASTRA, 1, &theirs);
        assert_eq!(talk.disputed(), 3, "the other sees what was regrouped");
        let shown = talk.asked(ASTRA, 2);
        assert!(
            shown.contains("made this item of R1-B002 and R1-B003"),
            "{shown}"
        );
        let last: String = ["R1-B001a", "R1-B001b"]
            .map(|item| repair(item, "blocking", "last"))
            .concat()
            + &format!(
                "## R1-B002. repair blocking\ncondition: as {ASTRA} on R1-B003\nevidence: code a: b\n"
            );
        talk.say("owner", 2, &last);
        talk.say(ASTRA, 2, &last);
        let settled = talk.settle();
        let held = |item: &Item| -> Vec<String> {
            item.claims.iter().map(|it| it.claim.to_string()).collect()
        };
        let all: Vec<_> = settled
            .items
            .iter()
            .map(|it| (it.id.as_str(), held(it)))
            .collect();
        let claims = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            all,
            [
                ("R1-B001a", claims(&["B001"])),
                ("R1-B001b", claims(&["B001", "B004"])),
                ("R1-B002", claims(&["B002", "B003"])),
            ]
        );
        assert_eq!(settled.items[2].finders.len(), 2);
        assert_eq!(talk.required(&settled.items[2]), "theirs");
        assert!(
            settled
                .items
                .iter()
                .all(|it| severity(&it.outcome) == Some(Blocking))
        );
    }

    #[test]
    fn a_claim_to_be_filed_is_asked_about_only_as_a_duplicate() {
        let same = |answer: &str| simple(ONE, "no defect") + &format!("same as B002: {answer}\n");
        for (answers, one_defect, exchanges) in [
            (["yes", "yes"], true, 1),
            (["no", "no"], false, 1),
            (["yes", "no"], false, 2),
        ] {
            let mut talk = Talk::new(sorted(&[(&[1], UNFILTERED), (&[2, 3], FILE)], &[(1, 2)]));
            assert!(talk.asked(ASTRA, 1).contains("`same as B002: yes`"));
            talk.refused(
                "owner",
                1,
                &simple(ONE, "no defect"),
                "Missing: R1-B001 B002. Too many, since the request names no such claim or item there: none",
            );
            for exchange in 1..=exchanges {
                talk.say("owner", exchange, &same(answers[0]));
                talk.say(ASTRA, exchange, &same(answers[1]));
            }
            let settled = talk.settle();
            let item = &settled.items[0];
            assert!(item.unfiltered);
            assert_eq!(item.claims.len(), if one_defect { 3 } else { 1 });
            assert_eq!(item.finders.len(), item.claims.len());
            assert_eq!(settled.released().len(), usize::from(!one_defect));
            assert_eq!(item.disagreement.is_some(), exchanges == 2);
        }
    }

    /// What may be the same as each of five items, and as claim 21, which goes to
    /// an issue of its own (#10639).
    const HINTS: [(u32, u32); 10] = [
        (5, 26),
        (5, 33),
        (5, 41),
        (26, 31),
        (26, 21),
        (31, 33),
        (31, 41),
        (33, 41),
        (33, 21),
        (41, 21),
    ];

    fn hinting() -> Inventory {
        let kept: [&[u32]; 5] = [&[5], &[26], &[31], &[33], &[41]];
        let mut groups: Vec<_> = kept.iter().map(|it| (*it, KEEP)).collect();
        groups.push((&[21], FILE));
        sorted(&groups, &HINTS)
    }

    /// A view of each item of [`hinting`] with the line that it needs on claim
    /// 21, and one on each hinted item, by its name with the first of `hint` in
    /// front, that says the second.
    fn hinted(round: &str, view: &str, hint: Option<(&str, &str)>) -> String {
        let one = |number: u32| {
            let name = format!("{round}B{number:03}");
            let mut text = match view {
                "repair" => repair(&name, "blocking", "keep it"),
                view => simple(&name, view),
            };
            for other in HINTS.iter().filter_map(|(a, b)| match number {
                it if it == *a => Some(*b),
                it if it == *b => Some(*a),
                _ => None,
            }) {
                if other == 21 {
                    text += "same as B021: no\n";
                } else if let Some((before, says)) = hint {
                    let _ = writeln!(text, "same as {before}B{other:03}: {says}");
                }
            }
            text
        };
        [5, 26, 31, 33, 41].map(one).concat()
    }

    /// Its reviewer was replaced because it answered the hints too (#10639).
    #[test]
    fn a_word_on_a_hinted_item_is_taken_and_decides_nothing() {
        let settled = |epic: bool, hints: [Option<bool>; 2]| {
            let (mut talk, round, roles) = if epic {
                let talk = Talk::grand_from(hinting());
                (talk, "C1-R1-", vec!["driver", GRAND, PEER])
            } else {
                (Talk::new(hinting()), "R1-", vec!["owner", ASTRA])
            };
            let mut say = |exchange: u8, last: &str, hint: Option<bool>| {
                for role in &roles {
                    let view = if role == roles.last().expect("a role") {
                        last
                    } else {
                        "repair"
                    };
                    // The names whole or short, and not all say the same.
                    let says = if *role == roles[0] { "no" } else { "yes" };
                    let hint = hint.map(|full| (if full { round } else { "" }, says));
                    talk.say(role, exchange, &hinted(round, view, hint));
                }
            };
            say(1, "no defect", hints[0]);
            say(2, "no defect", hints[1]);
            let told = talk.asked(roles[0], 2).contains("> same as B026: yes");
            assert_eq!(told, hints[0].is_some(), "the others are shown it");
            let of = |it: Item| (it.id, it.claims, it.beside, it.disagreement.is_some());
            let items = if epic {
                // The driver still has to choose each repair.
                talk.table().unchosen().expect("discussed")
            } else {
                talk.settle().items
            };
            items.into_iter().map(of).collect::<Vec<_>>()
        };
        for epic in [false, true] {
            let plain = settled(epic, [None, None]);
            assert_eq!(plain.len(), 5);
            for full in [true, false] {
                for hints in [
                    [Some(full), Some(full)],
                    [Some(full), None],
                    [None, Some(full)],
                ] {
                    assert_eq!(settled(epic, hints), plain, "{epic} {hints:?}");
                }
            }
        }
        let mut agreed = Talk::new(hinting());
        agreed.say("owner", 1, &hinted("R1-", "no defect", Some(("", "no"))));
        agreed.say(ASTRA, 1, &hinted("R1-", "no defect", Some(("", "yes"))));
        assert_eq!(agreed.disputed(), 0, "a hint opens no dispute");
    }

    #[test]
    fn a_refusal_names_each_same_as_line_that_is_missing_or_too_many() {
        let mut talk = Talk::new(hinting());
        let good = hinted("R1-", "no defect", Some(("R1-", "no")));
        let wrong = good
            .replacen("same as B021: no\n", "", 1)
            // Shown, but not as what may be the same as the first item.
            .replacen(
                "same as R1-B026: no\n",
                "same as B031: no\nsame as B099: yes\n",
                1,
            );
        for role in ["owner", ASTRA] {
            for why in [
                "Missing: R1-B026 B021. Too many",
                "there: R1-B005 B031, R1-B005 B099",
            ] {
                talk.refused(role, 1, &wrong, why);
            }
            for (line, why) in [
                (
                    "same as R1-B026: perhaps",
                    "`same as B026` is neither yes nor no",
                ),
                (
                    "same as R1-Bprivate: yes",
                    "begins with no label of the form",
                ),
                (
                    "same as C2-R1-B026: yes",
                    "begins with no label of the form",
                ),
            ] {
                let wrong = good.replacen("same as R1-B026: no", line, 1);
                talk.refused(role, 1, &wrong, why);
            }
        }
        let private = good.replacen("same as R1-B026: no", "same as R1-Bprivate: yes", 1);
        let told = talk.correction(&private);
        assert!(!told.contains("private"), "{told}");
    }

    #[test]
    fn a_long_list_of_wrong_same_as_lines_reaches_the_retry_whole() {
        let items = 1..=60;
        let one = |it| simple(&format!("R1-B{it:03}"), "no defect") + "same as B099: yes\n";
        let told = Talk::kept(60).correction(&items.clone().map(one).collect::<String>());
        for it in items {
            assert!(told.contains(&format!("R1-B{it:03} B099")), "{told}");
        }
        assert!(!told.contains('…'), "{told}");
        // No other refusal is without a bound.
        let text = simple("C1-R1-B001", "no defect") + "known: " + &"x".repeat(1000);
        let told = Talk::grand().told(GRAND, &text);
        assert!(told.chars().count() < 700, "{told}");
        assert!(told.contains("no earlier defect"), "{told}");
    }

    /// The names that items get are those that a `same as` line is read by.
    #[test]
    fn an_item_is_known_by_the_claim_it_is_named_after() {
        let units = [
            place().unit,
            Unit::Epic { cycle: 1 },
            Unit::Repairs {
                cycle: 2,
                check: "late-1".to_owned(),
            },
            Unit::Resolution {
                check: "late-3".to_owned(),
            },
            Unit::Closing {
                check: "late-4".to_owned(),
            },
        ];
        for unit in units {
            let place = Place { unit, ..place() };
            let name = item_id(&place, &id(26)).expect("a name");
            let (before, claim) = led_by(name.as_str()).expect("a claim");
            assert_eq!(claim, id(26));
            assert_eq!(format!("{before}{claim}"), name.as_str());
        }
    }

    #[test]
    fn a_request_says_of_each_hint_whether_it_wants_an_answer() {
        let mut talk = Talk::new(hinting());
        for exchange in [1, 2] {
            for role in ["owner", ASTRA] {
                let text = talk.asked(role, exchange);
                let count = |part: &str| text.matches(part).count();
                assert_eq!(count("\nIt may be the same defect as "), 14, "{text}");
                assert_eq!(count(". That is a hint, and needs no answer.\n"), 14);
                assert_eq!(
                    count("That needs an answer: say `same as B021: yes` or `no`"),
                    3
                );
                assert_eq!(count("stays on record and joins nothing"), 1);
            }
            if exchange == 1 {
                talk.say("owner", 1, &hinted("R1-", "no defect", None));
                talk.say(ASTRA, 1, &hinted("R1-", "repair", None));
            }
        }
    }

    #[test]
    fn a_serious_older_defect_is_filed_and_not_repaired() {
        let mut talk = Talk::new(sorted(&[(&[1], UNFILTERED)], &[]));
        talk.say("owner", 1, &simple(ONE, "older critical"));
        talk.say(ASTRA, 1, &simple(ONE, "older critical"));
        assert_eq!(
            outcome(&talk),
            Settled::File {
                severity: Some(Critical)
            }
        );
        let mut minor = Talk::new(sorted(&[(&[1], UNFILTERED)], &[]));
        minor.say("owner", 1, &simple(ONE, "older minor"));
        minor.say(ASTRA, 1, &simple(ONE, "no defect"));
        assert_eq!(minor.disputed(), 0, "nothing is asked for either way");
        assert_eq!(outcome(&minor), Settled::NotNeeded { severity: None });
    }

    #[test]
    fn a_dispute_on_a_documented_contract_leaves_no_serious_defect() {
        let mut talk = Talk::kept(1);
        let keeps = repair(ONE, "blocking", "keep the format");
        let changes = format!(
            "{}changes contract: docs/a.md, it can't hold it\n",
            repair(ONE, "blocking", "a new format")
        );
        talk.say("owner", 1, &changes);
        talk.say(ASTRA, 1, &keeps);
        assert_eq!(talk.disputed(), 1);
        talk.say("owner", 2, &changes);
        talk.say(ASTRA, 2, &keeps);
        let settled = talk.settle();
        let item = &settled.items[0];
        assert_eq!(severity(&item.outcome), Some(Blocking));
        assert!(item.disagreement.is_some());
        let required = talk.required(item);
        assert!(
            required.contains("only where no compatible repair"),
            "{required}"
        );

        // Nor does it have to change because the other wants no repair at all.
        let mut alone = Talk::kept(1);
        for exchange in [1, 2] {
            alone.say("owner", exchange, &changes);
            alone.say(ASTRA, exchange, &simple(ONE, "no defect"));
        }
        let settled = alone.settle();
        assert_eq!(severity(&settled.items[0].outcome), Some(Blocking));
        let required = alone.required(&settled.items[0]);
        assert!(
            required.contains("only where no compatible repair")
                && !required.contains("changes a documented contract"),
            "{required}"
        );

        let mut agreed = Talk::kept(1);
        agreed.say("owner", 1, &changes);
        agreed.say(ASTRA, 1, &changes);
        let settled = agreed.settle();
        assert_eq!(settled.items[0].disagreement, None);
        assert!(
            agreed
                .required(&settled.items[0])
                .contains("changes a documented contract")
        );
    }

    #[test]
    fn a_long_list_goes_in_parts_and_marked_items_stay_together() {
        let groups: Vec<[u32; 1]> = (1..=4).map(|number| [number]).collect();
        let groups: Vec<_> = groups.iter().map(|it| (it.as_slice(), KEEP)).collect();
        let mut talk = Talk::new(sorted(&groups, &[(1, 4)]));
        talk.discussion.part_chars = 1;
        let requests = talk.table().requests(&party(ASTRA), 1).expect("asked");
        let items: Vec<Vec<&str>> = (requests.iter())
            .map(|it| it.items.iter().map(ItemId::as_str).collect())
            .collect();
        assert_eq!(
            items,
            [vec!["R1-B001", "R1-B004"], vec!["R1-B002"], vec!["R1-B003"]]
        );
        assert!(requests[1].text.contains("part 2 of 3"));
        assert_eq!(
            talk.table()
                .requests(&party("owner"), 1)
                .expect("asked")
                .len(),
            1
        );

        // One part in: nothing is shown, and the parts stay as they were.
        let all: String = (1..=4)
            .map(|number| simple(&format!("R1-B00{number}"), "no defect"))
            .collect();
        talk.say("owner", 1, &all);
        talk.say(
            ASTRA,
            1,
            &(simple(ONE, "older blocking") + &simple("R1-B004", "no defect")),
        );
        assert_eq!(
            talk.table().owed(&party(ASTRA), 1).map(|it| it.len()),
            Ok(2)
        );
        assert!(talk.table().requests(&party("owner"), 2).is_err());
        assert_eq!(talk.table().requests(&party(ASTRA), 1), Ok(requests));
    }

    #[test]
    fn no_position_is_asked_for_before_the_judge_has_ended() {
        let mut inventory = sorted(&[(&[1], KEEP)], &[]);
        inventory.sorting = Sorting::Pending;
        let talk = Talk::kept(1);
        let early = Table::new(&talk.discussion, &inventory, &[]);
        assert!(early.err().expect("early").contains("before the judge"));
        let empty = Talk::new(sorted(&[(&[1], DISCARD)], &[]));
        assert_eq!(empty.table().requests(&party(ASTRA), 1), Ok(Vec::new()));
    }

    #[test]
    fn a_reference_that_leads_nowhere_stops_the_settlement() {
        let mut talk = Talk::kept(1);
        for role in ["owner", ASTRA] {
            talk.say(role, 1, &repair(ONE, "blocking", "refuse it"));
        }
        let settled = talk.settle();
        let Settled::Repair { condition, .. } = &settled.items[0].outcome else {
            panic!("a repair");
        };
        assert!(
            matches!(condition, Wording::Position { .. }),
            "no copied text"
        );
        talk.given.clear();
        let positions = |record: &RecordRef| record.resolve("positions-1-owner.json", None);
        let sources = Sources {
            inventory: &talk.inventory,
            positions: &positions,
        };
        let missing = sources.condition(condition).expect_err("missing");
        assert!(missing.contains("positions-1-owner.json"), "{missing}");
        let mut lost = Talk::kept(1);
        let named = repair(ONE, "blocking", "as B001.1");
        lost.say("owner", 1, &named);
        lost.say(ASTRA, 1, &named);
        let settled = lost.settle();
        let Settled::Repair { condition, .. } = &settled.items[0].outcome else {
            panic!("a repair");
        };
        lost.inventory.claims[0].texts.clear();
        let positions = |_: &RecordRef| Ok(lost.given[0].positions.clone());
        let sources = Sources {
            inventory: &lost.inventory,
            positions: &positions,
        };
        let gone = sources.condition(condition).expect_err("no such proposal");
        assert!(gone.contains("claim B001 has no text 1"), "{gone}");
    }

    const DEFECT: &str = "C1-R1-B001";

    fn wants(severity: &str, repairs: &str) -> String {
        repair(DEFECT, severity, "refuse it") + repairs
    }

    fn choice(settled: &Settlement) -> &Choice {
        match &settled.items[0].outcome {
            Settled::Repair {
                choice: Some(choice),
                ..
            } => choice,
            other => panic!("{other:?}"),
        }
    }

    /// Acceptance 2 of #9565: the repair that two want is chosen, and the third
    /// view stays on record.
    #[test]
    fn two_supporters_choose_the_repair() {
        let mut talk = Talk::grand();
        assert!(talk.asked(PEER, 1).contains("- `adequate: <"));
        assert!(!Talk::kept(1).asked(ASTRA, 1).contains("adequate: <"));
        let large = wants(
            "blocking",
            "repair: rewrite the store\nadequate: as B001.1\n",
        );
        let small = wants("blocking", "repair: as B001.1\n");
        talk.all_say(1, [&large, &small, &small]);
        assert_eq!(talk.table().owed(&party("driver"), 2), Ok(Vec::new()));
        assert_eq!(talk.table().choice_request(), Ok(None));
        let settled = talk.settle();
        let choice = choice(&settled);
        assert_eq!(choice.repair(), Some("write it\n  first"));
        assert_eq!(choice.chosen, Chosen::Supported { candidate: 1 });
        assert_eq!(choice.candidates[0].supported_by, [party("driver")]);
        assert_eq!(choice.candidates[1].adequate_to, [party("driver")]);

        let mut child = Talk::kept(1);
        let named = repair(ONE, "blocking", "refuse it") + "repair: rewrite it\n";
        child.refused("owner", 1, &named, "takes no `repair:` line");
    }

    /// Acceptance 1 of #9565: two of one model dismiss nothing by their number.
    #[test]
    fn two_against_one_need_evidence() {
        let plain = simple(DEFECT, "no defect");
        let tested = format!("## {DEFECT}. no defect\n{TEST}\n");
        for (against, end) in [(&plain, Some(Critical)), (&tested, None)] {
            let mut talk = Talk::grand();
            let grave = wants("critical", "repair: write it first\n");
            for exchange in [1, 2] {
                talk.all_say(exchange, [against, &grave, against]);
            }
            let settled = if end.is_some() {
                assert!(talk.table().settle().is_err(), "one supporter");
                talk.chosen(&format!("{DEFECT}. as 1")).expect("chosen")
            } else {
                talk.settle()
            };
            assert_eq!(severity(&settled.items[0].outcome), end);
        }
    }

    /// What anybody brought first can be answered, whoever brings it again, and
    /// each piece takes an answer of its own.
    #[test]
    fn evidence_is_answered_once_for_all_who_bring_it() {
        let plain = simple(DEFECT, "no defect");
        let tested = format!("## {DEFECT}. no defect\n{TEST}\n");
        let contract = TEST.replace("test tests/a.rs::cut", "contract docs/a.md:7");
        let ruled = format!("## {DEFECT}. no defect\n{contract}\n");
        let both = format!("{tested}{contract}\n");
        let one =
            "against: code src/b.rs:3: a shorter one gets through\nanswers: test tests/a.rs::cut\n";
        let two = format!(
            "{one}against: code src/b.rs:4: the text is of another format\nanswers: contract docs/a.md:7\n"
        );
        for (peer, answer, end) in [
            // The peer repeats what the driver brought and Astra answered.
            ([&plain, &tested], one, Some(Critical)),
            ([&plain, &plain], one, Some(Critical)),
            // Two brought one piece each.
            ([&ruled, &ruled], one, None),
            ([&ruled, &ruled], two.as_str(), Some(Critical)),
            // The answered one isn't what decides, though the driver repeats it.
            ([&both, &both], one, None),
            // What nobody had seen can't be answered.
            ([&plain, &ruled], one, None),
        ] {
            let mut talk = Talk::grand();
            let grave = wants("critical", "repair: write it first\n");
            talk.all_say(1, [&tested, &grave, peer[0]]);
            talk.all_say(2, [&tested, &format!("{grave}{answer}"), peer[1]]);
            let asks = |it: &Settlement| severity(&it.items[0].outcome);
            let settled = talk.chosen(&format!("{DEFECT}. as 1"));
            let settled = settled.unwrap_or_else(|_| talk.settle());
            assert_eq!(asks(&settled), end, "{peer:?} {answer}");
            let apart = settled.items[0].disagreement.as_ref().expect("on record");
            let test = |it: &Refutation| it.evidence.kind == EvidenceKind::Test;
            assert!(!apart.refuted_by.iter().any(test), "it was answered");
        }
        let mut talk = Talk::grand();
        let grave = wants("critical", "repair: write it first\n");
        talk.all_say(1, [&tested, &grave, &plain]);
        for (answer, why) in [
            (two.as_str(), "an `answers:` line names no evidence"),
            (
                "against: code src/b.rs:3: a shorter one\n",
                "needs an `answers:` line",
            ),
            (
                "answers: test tests/a.rs::cut\n",
                "no `against:` line before it",
            ),
        ] {
            talk.refused(GRAND, 2, &format!("{grave}{answer}"), why);
        }

        // The retry reads the fault alone, and nothing that the answer says.
        let table = talk.table();
        let request = &table.requests(&party(GRAND), 2).expect("asked")[0];
        let binding = request.text.lines().next().expect("binding");
        let faulty = format!(
            "<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{grave}against: code a: b\nanswers: a secret\nIMPLEMENT-EPIC-ANSWER>>>"
        );
        let told = table.take(request, (&party(GRAND), None), &faulty);
        let told = told.expect_err("faulty").correction();
        assert!(told.contains("names no evidence") && !told.contains("secret"));
        drop(table);

        // On a joined item each piece is answered apart too.
        for (answer, end) in [(one, None), (two.as_str(), Some(Blocking))] {
            let mut talk = Talk::grand_of(2);
            let other = DEFECT.replace("B001", "B002");
            let joined = repair(&format!("{DEFECT} + {other}"), "blocking", "both");
            let of_both = |says: &str| says.to_owned() + &says.replace(DEFECT, &other);
            talk.say(
                "driver",
                1,
                &format!("{joined}joined: one cause\nrepair: way a\n"),
            );
            talk.say(GRAND, 1, &of_both(&tested));
            talk.say(PEER, 1, &of_both(&ruled));
            let holds = wants("blocking", "repair: way a\n");
            talk.say("driver", 2, &format!("{holds}{answer}"));
            talk.say(GRAND, 2, &tested);
            talk.say(PEER, 2, &ruled);
            let settled = talk.chosen(&format!("{DEFECT}. as 1"));
            let settled = settled.unwrap_or_else(|_| talk.settle());
            assert_eq!(severity(&settled.items[0].outcome), end);
        }
    }

    /// Two proofs of a defect's age lower no grade.
    #[test]
    fn proofs_of_age_say_nothing_of_the_grade() {
        let old = |name: &str| {
            format!(
                "{}refuted: test tests/a.rs::{name}: it came with this change\njudgment: the base has it\n",
                simple(DEFECT, "older blocking")
            )
        };
        let grave = wants("critical", "repair: way a\n");
        let mut talk = Talk::grand();
        for exchange in [1, 2] {
            talk.all_say(exchange, [&old("one"), &grave, &old("two")]);
        }
        let filed = |severity| Settled::File {
            severity: Some(severity),
        };
        assert_eq!(talk.settle().items[0].outcome, filed(Critical));

        // What refutes the grade says so, and lowers it for whoever brings it.
        let mild =
            "refuted grade: contract docs/a.md:9: a backup is kept\njudgment: nothing is lost\n";
        for says in [
            [old("one") + mild, old("two")],
            [old("one"), old("two") + mild],
        ] {
            let mut talk = Talk::grand();
            for exchange in [1, 2] {
                talk.all_say(exchange, [&says[0], &grave, &says[1]]);
            }
            assert_eq!(talk.settle().items[0].outcome, filed(Blocking));
        }
        // Also where all call it older.
        let mut talk = Talk::grand();
        let older = simple(DEFECT, "older critical");
        for exchange in [1, 2] {
            talk.all_say(exchange, [&old("one"), &older, &old("two")]);
        }
        assert_eq!(talk.settle().items[0].outcome, filed(Critical));
        // An answer about the grade leaves the proof of age as it was.
        let mut talk = Talk::grand();
        let says = old("one") + mild;
        talk.all_say(1, [&says, &grave, &says]);
        let answer =
            "against: code src/b.rs:3: there is no backup\nanswers: grade contract docs/a.md:9\n";
        talk.all_say(2, [&says, &format!("{grave}{answer}"), &says]);
        assert_eq!(talk.settle().items[0].outcome, filed(Critical));
        // Nor where one test was brought for both.
        let both = old("one")
            + "refuted grade: test tests/a.rs::one: a backup is kept\njudgment: nothing is lost\n";
        for (named, end) in [
            ("grade test tests/a.rs::one", filed(Critical)),
            ("test tests/a.rs::one", filed(Blocking)),
        ] {
            let mut talk = Talk::grand();
            talk.all_say(1, [&both, &simple(DEFECT, "older critical"), &both]);
            let answer =
                format!("against: code src/b.rs:3: there is no backup\nanswers: {named}\n");
            let holds = simple(DEFECT, "older critical") + &answer;
            talk.all_say(2, [&both, &holds, &both]);
            assert_eq!(talk.settle().items[0].outcome, end, "{named}");
        }
        // Who calls it older and minor has to refute the harm too.
        let minor = old("one").replace("older blocking", "older minor");
        let (harmless, not_needed) = (minor.clone() + mild, Settled::NotNeeded { severity: None });
        for holds in [&grave, &simple(DEFECT, "older critical")] {
            for (says, end) in [(&minor, filed(Critical)), (&harmless, not_needed.clone())] {
                let mut talk = Talk::grand();
                for exchange in [1, 2] {
                    talk.all_say(exchange, [says, holds, says]);
                }
                assert_eq!(talk.settle().items[0].outcome, end, "{holds} {says}");
            }
        }
        let mut talk = Talk::grand();
        let only = simple(DEFECT, "older blocking") + mild;
        for exchange in [1, 2] {
            talk.all_say(exchange, [&only, &grave, &only]);
        }
        let settled = talk.chosen(&format!("{DEFECT}. as 1")).expect("a repair");
        assert_eq!(severity(&settled.items[0].outcome), Some(Blocking));
    }

    /// What a repair must achieve is settled before the way, by contract 18.
    #[test]
    fn a_repair_is_chosen_for_all_that_it_must_achieve() {
        let of = |required: &str, name: &str| {
            repair(DEFECT, "blocking", required) + &format!("repair: way {name}\n")
        };
        let (cut, sum) = (of("refuse a cut file", "a"), of("check the sum too", "b"));
        let mut talk = Talk::grand();
        talk.all_say(1, [&cut, &sum, &cut]);
        assert_eq!(talk.disputed(), 1, "two want way a, for a part alone");
        // Now each knew both demands, so their word on the way counts.
        talk.all_say(2, [&cut, &sum, &cut]);
        let settled = talk.settle();
        assert_eq!(choice(&settled).repair(), Some("way a"));
        assert!(talk.required(&settled.items[0]).contains("check the sum"));

        // The order of the cases demands nothing new.
        let cases =
            |of: &str, name: &str| cut.replace("case: a cut file", of).replace("way a", name);
        let (order, turned) = ("case: one\ncase: two", "case: two\ncase: one");
        let mut talk = Talk::grand();
        let first = [
            cases(order, "way a"),
            cases(order, "way b"),
            cases(order, "way c"),
        ];
        talk.all_say(1, [&first[0], &first[1], &first[2]]);
        talk.all_say(2, [&first[0], &first[0], &cases(turned, "way c")]);
        assert_eq!(choice(&talk.settle()).repair(), Some("way a"));

        // A failure is the case to cover where none is named.
        let bare = cut.replace("case: a cut file\n", "");
        let mut talk = Talk::grand();
        talk.all_say(1, [&bare, &bare.replace("a loss", "a bad sum"), &bare]);
        assert_eq!(talk.disputed(), 1);

        // What one demands last was judged by nobody else.
        let late = of("restore the store", "c");
        let named = |all: [&str; 3]| {
            let mut talk = Talk::grand();
            talk.all_say(1, [&cut, &sum, &cut]);
            talk.all_say(2, all);
            assert!(talk.table().settle().is_err());
            talk
        };
        let talk = named([&cut, &late, &cut]);
        let settled = talk.chosen(&format!("{DEFECT}. as 1")).expect("chosen");
        assert_eq!(choice(&settled).repair(), Some("way c"));
        assert_eq!(choice(&settled).candidates.len(), 1);
        let without = repair(DEFECT, "blocking", "restore the store");
        let talk = named([&cut, &without, &cut]);
        let settled = talk.chosen(&format!("{DEFECT}. written\nrepair: way d"));
        assert_eq!(choice(&settled.expect("written")).repair(), Some("way d"));
    }

    /// A repair goes with its claim: one that was proposed for another item has to be
    /// written out, as a demand has.
    #[test]
    fn a_repair_is_named_from_the_items_own_claims() {
        let mut talk = Talk::grand_of(2);
        let other = simple("C1-R1-B002", "no defect");
        for label in ["repair", "adequate"] {
            let named = |claim: u8| {
                let line = format!("{label}: as B00{claim}.1\n");
                wants("blocking", &line) + &other
            };
            talk.refused(PEER, 1, &named(2), "no repair shown");
        }
        talk.say(
            PEER,
            1,
            &(wants("blocking", "repair: as B001.1\n") + &other),
        );
    }

    #[test]
    fn a_reference_to_no_repair_is_refused() {
        let mut talk = Talk::grand();
        for bad in [
            "as 0",
            "as 2.",
            "as 2, plus a test",
            "as B001.1 (the finder's)",
            "as B9",
            "as b001.1",
            "as 2\n  since it is small",
        ] {
            for label in ["repair", "adequate"] {
                let says = wants("blocking", &format!("{label}: {bad}\n"));
                talk.refused(PEER, 1, &says, "no repair shown");
            }
        }
        let none = wants("blocking", "");
        for exchange in [1, 2] {
            talk.all_say(exchange, [&none; 3]);
        }
        let refused = talk.chosen(&format!("{DEFECT}. written\nrepair: as B001.1"));
        assert!(
            refused
                .expect_err("a reference")
                .contains("write the repair out")
        );
    }

    /// Acceptance 8 of #9565.
    #[test]
    fn the_driver_chooses_among_three_repairs_with_one_supporter_each() {
        let mut talk = Talk::grand();
        let of = |severity: &str, name: &str| wants(severity, &format!("repair: way {name}\n"));
        let all = [
            of("critical", "a"),
            of("blocking", "b"),
            of("critical", "c"),
        ];
        let says = [all[0].as_str(), all[1].as_str(), all[2].as_str()];
        talk.all_say(1, says);
        let second = talk.asked("driver", 2);
        assert!(
            second.contains("Repair 2, wanted by epic-generic, adequate to nobody:\n\n> way b")
        );
        talk.refused(
            PEER,
            2,
            &wants("critical", "repair: as 4\n"),
            "no repair shown",
        );
        talk.say(
            "driver",
            2,
            &wants("critical", "repair: as 1\nadequate: as 2\n"),
        );
        talk.say(GRAND, 2, says[1]);
        talk.say(PEER, 2, says[2]);
        let missing = talk.table().settle().expect_err("no choice");
        assert!(missing.contains("driver has not chosen"), "{missing}");
        for (verdict, why) in [
            ("as 4", "somebody calls adequate"),
            ("as 0", "none of"),
            ("infeasible: no way", "somebody calls adequate"),
            ("written\nrepair: way d", "somebody calls adequate"),
            ("as 1\nrepair: way d", "takes no `repair:`"),
        ] {
            let refused = talk.chosen(&format!("{DEFECT}. {verdict}")).expect_err(why);
            assert!(refused.contains(why), "{refused}");
        }
        // Behavior 6 of #10626: the driver may turn all of them down, each for the
        // architecture entry that it breaks.
        let rule = |number| {
            format!("breaks: {number} db:old/ARCHITECTURAL_INVARIANTS.md:3: it loses one: b\n")
        };
        let each = rule(1) + &rule(2) + &rule(3);
        for (lines, why) in [
            (rule(1) + &rule(2), "rules out each, in their order"),
            (
                rule(1) + &rule(3) + &rule(2),
                "rules out each, in their order",
            ),
            (each.replace("INVARIANTS", "NOTES"), "<architecture file>"),
            (each.replace(":3:", ":0:"), "<architecture file>"),
            (each.replace(" it loses one: b", ""), "<architecture file>"),
        ] {
            let refused = talk.chosen(&format!("{DEFECT}. written\nrepair: way d\n{lines}"));
            let refused = refused.expect_err("not each is ruled out");
            assert!(refused.contains(why), "{refused}");
        }
        assert!(talk.chosen(&format!("{DEFECT}. as 1\n{each}")).is_err());
        let own = talk.chosen(&format!("{DEFECT}. written\nrepair: way d\n{each}"));
        assert_eq!(choice(&own.expect("written")).repair(), Some("way d"));
        let none = talk.chosen(&format!("{DEFECT}. infeasible: no way\n{each}"));
        assert_eq!(choice(&none.expect("open")).repair(), None);
        let asks = talk.table().choice_request().expect("a request");
        let text = asks.expect("a choice").text;
        assert!(
            text.contains("Whichever you choose or write breaks no entry"),
            "{text}"
        );
        assert!(text.contains("give a line `unread: <what"), "{text}");
        let other = talk.chosen("C1-R1-B002. as 1").expect_err("not asked");
        assert!(other.contains("needs one heading"), "{other}");
        let settled = talk.chosen(&format!("{DEFECT}. as 2")).expect("chosen");
        assert_eq!(severity(&settled.items[0].outcome), Some(Critical));
        let choice = choice(&settled);
        assert_eq!(choice.chosen, Chosen::ByDriver { candidate: 1 });
        assert_eq!(
            (choice.candidates.len(), choice.repair()),
            (3, Some("way b"))
        );
        assert!(settled.choices.is_some());
    }

    /// Acceptance 10 of #9565.
    #[test]
    fn without_an_adequate_repair_the_driver_writes_one_or_says_why_not() {
        let mut talk = Talk::grand();
        let none = wants("blocking", "");
        talk.all_say(1, [&none; 3]);
        talk.all_say(2, [&none; 3]);
        assert!(talk.chosen(&format!("{DEFECT}. as 1")).is_err());
        let written = talk.chosen(&format!("{DEFECT}. written\nrepair: way d"));
        assert_eq!(choice(&written.expect("written")).repair(), Some("way d"));
        let open = talk.chosen(&format!("{DEFECT}. infeasible: the format is fixed"));
        let open = open.expect("open");
        assert_eq!(severity(&open.items[0].outcome), Some(Blocking));
        let why = "the format is fixed".to_owned();
        let breaks = Vec::new();
        assert_eq!(choice(&open).chosen, Chosen::Infeasible { why, breaks });
    }

    /// Acceptance 5 of #9565: whether an item is an earlier defect takes two.
    #[test]
    fn two_negotiators_tell_an_earlier_defect() {
        let earlier = |id: &str| Earlier {
            id: ItemId::new(id).expect("id"),
            title: "The tail is dropped".to_owned(),
            failure: "a cut file is taken as whole".to_owned(),
            required: "it is refused".to_owned(),
            claims: Vec::new(),
            private: false,
        };
        let all = vec![earlier("C1-R0-B001"), earlier("C1-R0-B002")];
        let mut talk = Talk::grand();
        assert!(!talk.asked(GRAND, 1).contains("earlier defects"));
        talk.discussion = talk.discussion.knowing(all.clone()).expect("known");
        let asked = talk.asked(GRAND, 1);
        assert!(asked.contains("`C1-R0-B002`. The tail is dropped\n\n> a cut file"));
        let as_known = |id: &str| wants("blocking", &format!("repair: way a\nknown: {id}\n"));
        let (one, two) = (as_known("C1-R0-B001"), as_known("C1-R0-B002"));
        let new = wants("blocking", "repair: way a\n");
        talk.refused(PEER, 1, &as_known("C1-R0-B003"), "no earlier defect");
        for (says, known) in [
            ([&one, &two, &one], Some("C1-R0-B001")),
            ([&one, &two, &new], None),
        ] {
            talk.given.clear();
            talk.all_say(1, says.map(String::as_str));
            let settled = talk.settle();
            assert_eq!(settled.items[0].known.as_ref().map(ItemId::as_str), known);
        }
        // In the second exchange each sees it, and nobody drops it in silence.
        talk.given.clear();
        let other = as_known("C1-R0-B001").replace("way a", "way b");
        talk.all_say(1, [&one, &other, &new.replace("way a", "way c")]);
        assert!(talk.asked(PEER, 2).contains("> known: C1-R0-B001\n"));
        for changed in [&new, &two] {
            talk.refused("driver", 2, changed, "names no evidence");
        }
        let changed = format!("{new}changed by: code src/a.rs:9: another cause\n");
        talk.all_say(2, [&changed, &one, &new]);
        assert_eq!(talk.settle().items[0].known, None);
        let twice = vec![all[0].clone(), all[0].clone()];
        assert!(talk.discussion.clone().knowing(twice).is_err());
        assert!(Talk::kept(1).discussion.knowing(all).is_err());
    }
}
