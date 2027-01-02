#[cfg(test)]
mod review_engine_settling_tests {
    use super::super::{
        call::{CallId, Duty},
        checked::ultra_serious,
        claims::{Group, Inventory, Outcome, Proposal, Sorting},
        left::Carried,
        record::{RecordRef, write},
        settled::{Contest, Contested, Said, Settled, Settlement},
        settling::{
            Ask, Done, Earlier, Given, Ground, Material, Next, PART, Plan, Question, Table, places,
            plan, smaller_beside,
        },
        subject::{
            Assignment, ClaimId, Commit, Digest, FindingRef, ItemId, Party, Place, Revision,
            Severity, Unit,
        },
        verdict::{Back, CONTEST, Form, Grade, Lines, Side, Verdict, Verdicts, read_answer},
    };
    use crate::implement_epic::{
        panel_answer::{CLOSE, OPEN},
        sorting::record::to_file,
    };
    use std::collections::BTreeSet;

    const SPEC: &str = "# The issue\n\nAccept KEEP with `requirement`, `harm` or `ordinary`, FILE with\n`older`, and DISCARD with **false**. Save one checked result before\nrouting. There is no appeal.\n";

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

    fn id(number: usize) -> ClaimId {
        ClaimId::new(&format!("B{number:03}")).expect("claim id")
    }

    fn from(finder: &str, number: u32) -> FindingRef {
        FindingRef {
            place: place(),
            finder: party(finder),
            assignment: Assignment::new("whole").expect("assignment"),
            number,
            record: Digest::of(finder),
        }
    }

    fn proposal<'a>(finder: &str, number: u32, at: &'a str, text: &'a str) -> Proposal<'a> {
        Proposal {
            from: from(finder, number),
            title: "it is lost",
            at,
            text,
            older: None,
            beside: None,
            carried: std::collections::BTreeSet::new(),
            kept: false,
        }
    }

    fn collect(proposals: Vec<Proposal<'_>>) -> Inventory {
        collected_at(&place(), proposals)
    }

    fn collected_at(place: &Place, mut proposals: Vec<Proposal<'_>>) -> Inventory {
        let search = CallId {
            place: place.clone(),
            reviewer: party("child-generic"),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty: Duty::Search,
            part: 1,
            attempt: 1,
        };
        let revision = Revision {
            of: "acme/widgets#12".to_owned(),
            base: Commit::new(&"a".repeat(40)).expect("commit"),
            head: Commit::new(&"b".repeat(40)).expect("commit"),
        };
        for one in &mut proposals {
            one.from.place = place.clone();
        }
        let of = (place, &[revision][..]);
        Inventory::collect(of, vec![search], Vec::new(), proposals, &[]).expect("claims")
    }

    /// `count` claims in a file each.
    fn claims_at(place: &Place, count: usize) -> Inventory {
        let places: Vec<String> = (1..=count).map(|it| format!("src/f{it:03}.rs:1")).collect();
        let all = (1..).zip(&places);
        let all = all.map(|(number, at)| {
            proposal(
                "child-generic",
                number,
                at,
                "Situation: it is lost.\nRepair: keep it",
            )
        });
        collected_at(place, all.collect())
    }

    const MATERIAL: Material<'_> = Material {
        scope: "`issue.md` is the issue.",
        files: &[],
        spec: &["issue.md"],
        known_as: &[],
        closed: &[],
    };

    fn planned(inventory: &Inventory) -> Plan {
        let claims = RecordRef::of(inventory, &write(inventory).expect("claims"));
        plan((inventory, claims), &MATERIAL, Vec::new()).expect("plan")
    }

    /// What a voice writes, `None` where it gives no answer.
    type Reply<'a> = &'a dyn Fn(&Ask, &Question) -> Option<String>;

    /// A settling to its end, and everything that was asked.
    struct Played {
        given: Vec<Given>,
        asked: Vec<(Ask, String)>,
        end: Result<Done, Ask>,
    }

    fn ground() -> Ground<'static> {
        Ground {
            lines: &|name| Ok(usize::from(name.starts_with("src/")) * 9),
            spec: vec![SPEC],
            files: &[],
        }
    }

    fn read(ask: &Question, all: &BTreeSet<ClaimId>, lines: &str) -> Result<Lines, String> {
        let ground = ground();
        let form = Form {
            asked: &ask.items,
            all,
            earlier: &BTreeSet::new(),
            shows: &|text| ground.shows(text),
        };
        read_answer(&form, &format!("{OPEN}\n{lines}\n{CLOSE}\n")).map_err(|it| it.to_string())
    }

    fn play(
        inventory: &Inventory,
        contest: Option<(&Settlement, &Contest)>,
        before: Vec<Given>,
        reply: Reply<'_>,
    ) -> Played {
        let plan = planned(inventory);
        let all: BTreeSet<ClaimId> = inventory.claims.iter().map(|it| it.id.clone()).collect();
        let (mut given, mut asked, mut silent) = (before, Vec::new(), BTreeSet::new());
        loop {
            let table = Table {
                inventory,
                plan: &plan,
                given: &given,
                silent: &silent,
                contest,
            };
            let due = match table.next().expect("a next step") {
                Next::Ask(due) => due,
                Next::Nobody(ask) => {
                    return Played {
                        given,
                        asked,
                        end: Err(ask),
                    };
                }
                Next::Settled(done) => {
                    return Played {
                        given,
                        asked,
                        end: Ok(*done),
                    };
                }
            };
            let mut new = Vec::new();
            let mut gone = Vec::new();
            for ask in due {
                let question = table.question(&ask, &MATERIAL).expect("a question");
                asked.push((ask.clone(), question.text.clone()));
                let Some(lines) = reply(&ask, &question) else {
                    gone.push(ask);
                    continue;
                };
                let (items, same, back) = read(&question, &all, &lines).expect("an answer");
                let verdicts = Verdicts {
                    call: ask.call(&inventory.place).expect("call"),
                    claims: plan.claims.clone(),
                    shown: question.shown,
                    items,
                    same,
                    back,
                };
                let record = RecordRef::of(&verdicts, &write(&verdicts).expect("a record"));
                new.push(Given {
                    voice: ask.voice,
                    record,
                    verdicts,
                });
            }
            given.extend(new);
            silent.extend(gone);
        }
    }

    /// Whether `ask` is to the first voice.
    fn is_first(ask: &Ask) -> bool {
        !ask.voice.as_str().contains("peer")
    }

    /// One claim, on which the voices write these lines in each exchange, `-` for none.
    fn course(at: &Place, words: &[[&str; 2]]) -> Played {
        play(&claims_at(at, 1), None, Vec::new(), &|ask, _| {
            let own = words[ask.exchange as usize][usize::from(!is_first(ask))];
            (own != "-").then(|| format!("B001 | {own}"))
        })
    }

    const REPAIR: &str = "repair | moderate | src/f001.rs:1 loses it";
    const SEVERE: &str = "repair | severe | src/f001.rs:1 loses it";
    const LEAVE: &str = "leave | slight | src/a.rs:2 stops it";
    const STILL: &str = "repair | moderate | stays | src/a.rs:2 comes too late";
    const STILL_SEVERE: &str = "repair | severe | stays | src/a.rs:2 comes too late";
    const STILL_LEFT: &str = "leave | slight | stays | src/a.rs:3 comes first";
    const CONVINCED: &str =
        "repair | moderate | changed: src/a.rs:4 runs before it | src/f001.rs:1 loses it";
    const GAVE_WAY: &str = "leave | slight | changed: src/a.rs:3 runs first | src/a.rs:3 stops it";

    fn done(played: &Played) -> &Done {
        played.end.as_ref().expect("it is settled")
    }

    /// Acceptance of #10751: the same verdict settles at once. A repair becomes an item,
    /// and what both leave is one recorded line and nothing else.
    #[test]
    fn the_same_verdict_settles_a_claim_at_once() {
        for (word, side) in [(REPAIR, Side::Repair), (LEAVE, Side::Leave)] {
            let played = course(&place(), &[[word, word]]);
            let done = done(&played);
            assert_eq!(played.asked.len(), 2, "nobody discusses it");
            assert_eq!(done.groups[0].outcome.side, side);
            assert_eq!(done.groups[0].outcome.said.len(), 2);
            assert_eq!(done.items.len(), usize::from(side == Side::Repair));
            let counts = (done.counts.claims, done.counts.same, done.counts.discussed);
            assert_eq!(counts, (1, 1, 0));
        }
    }

    /// The same: a difference is discussed in at most two exchanges, and who gives way
    /// settles it.
    #[test]
    fn a_difference_is_settled_in_the_first_or_in_the_second_exchange() {
        let first = course(&place(), &[[REPAIR, LEAVE], [STILL, CONVINCED]]);
        assert_eq!(first.asked.len(), 4);
        assert_eq!(done(&first).groups[0].outcome.side, Side::Repair);
        assert_eq!(
            done(&first).counts.gave_way.get(&party("child-peer")),
            Some(&1)
        );
        let second = course(
            &place(),
            &[[REPAIR, LEAVE], [STILL, STILL_LEFT], [GAVE_WAY, STILL_LEFT]],
        );
        assert_eq!(second.asked.len(), 6);
        assert_eq!(done(&second).groups[0].outcome.side, Side::Leave);
        assert_eq!(done(&second).items, [], "nobody hears of it again");
        assert_eq!(
            done(&second).counts.gave_way.get(&party("child-generic")),
            Some(&1)
        );
        // Each goes over to the other at the same time: they still differ.
        let crossed = course(
            &place(),
            &[
                [REPAIR, LEAVE],
                [GAVE_WAY, CONVINCED],
                [STILL_LEFT, GAVE_WAY],
            ],
        );
        assert_eq!(done(&crossed).groups[0].outcome.side, Side::Leave);
        assert_eq!(done(&crossed).counts.gave_way.len(), 2);
    }

    /// The same, and contract 10: what stays apart is repaired where a voice maintains
    /// that it is severe, and is left otherwise with both last answers.
    #[test]
    fn a_difference_that_stays_is_repaired_only_where_it_is_maintained_as_severe() {
        let severe = course(
            &place(),
            &[
                [SEVERE, LEAVE],
                [STILL_SEVERE, STILL_LEFT],
                [STILL_SEVERE, STILL_LEFT],
            ],
        );
        let item = &done(&severe).items[0];
        let Settled::Repair {
            severity,
            condition,
        } = &item.outcome
        else {
            panic!("{:?}", item.outcome);
        };
        assert_eq!(*severity, Severity::Critical);
        assert_eq!(condition.cases, ["src/a.rs:2 comes too late"]);
        assert!(item.apart.as_ref().is_some_and(|it| it.contains("severe")));
        assert_eq!(done(&severe).counts.apart, 1);
        // It was called severe at first alone.
        let given_up = course(
            &place(),
            &[[SEVERE, LEAVE], [STILL, STILL_LEFT], [STILL, STILL_LEFT]],
        );
        let item = &done(&given_up).items[0];
        assert_eq!(item.outcome, Settled::Left);
        let last = item.split().expect("they ended apart");
        let last: Vec<Side> = last.iter().map(|it| it.verdict.side).collect();
        assert_eq!(last, [Side::Repair, Side::Leave]);
        assert!(
            last.len() == 2 && item.said.len() == 6,
            "all of it is on record"
        );
        // One that calls it older doesn't give up that it is severe.
        let older = "file | severe | stays | src/f001.rs:1 is older";
        let first = "file | severe | src/f001.rs:1 is older";
        let words = [[first, LEAVE], [older, STILL_LEFT], [older, STILL_LEFT]];
        let played = course(&place(), &words);
        let Settled::Repair {
            severity,
            condition,
        } = &done(&played).items[0].outcome
        else {
            panic!("it isn't repaired");
        };
        assert_eq!(*severity, Severity::Critical);
        assert_eq!(
            condition.cases,
            ["src/f001.rs:1 is older"],
            "its steps alone"
        );
        // Without a place in the work, severe alone starts no repair.
        let severe_leave = "leave | severe | stays | src/a.rs:3 comes first";
        let left = course(
            &place(),
            &[
                [REPAIR, LEAVE],
                [STILL, severe_leave],
                [STILL, severe_leave],
            ],
        );
        assert_eq!(done(&left).items[0].outcome, Settled::Left);
    }

    /// #10762: what goes on of a leave has the last answer of each voice, also of one that
    /// fell silent after it.
    #[test]
    fn a_leave_keeps_the_word_of_a_voice_that_fell_silent() {
        let course = course(&place(), &[[REPAIR, LEAVE], ["-", STILL_LEFT]]);
        let settled = done(&course);
        let [group] = &settled.groups[..] else {
            panic!("{settled:?}");
        };
        assert_eq!(group.outcome.side, Side::Leave);
        let last = group.outcome.last_words();
        let last: Vec<_> = last.map(|it| (it.exchange, it.verdict.side)).collect();
        assert_eq!(last, [(0, Side::Repair), (1, Side::Leave)]);
        let item = ItemId::new("R1-B001").expect("an item");
        let carried = Carried::left(item, group, &claims_at(&place(), 1));
        assert!(!carried.is_split(), "one voice alone decided it");
        assert!(carried.decided_by.starts_with("one voice alone"));
    }

    /// The same: with one voice left to the end, what it wants repaired and what it calls
    /// severe is repaired, and the record says so. Without both there is no review.
    #[test]
    fn one_voice_that_is_left_decides_alone() {
        for silent in [0, 1] {
            let alone = |word: &'static str| {
                let mut words = [word; 2];
                words[silent] = "-";
                course(&place(), &[words])
            };
            let severe = "leave | severe | src/a.rs:3 comes first";
            let older = "file | severe | src/a.rs:3 is older";
            for (word, repaired) in [
                (REPAIR, true),
                (severe, true),
                (older, true),
                (LEAVE, false),
            ] {
                let played = alone(word);
                let done = done(&played);
                assert_eq!(played.asked.len(), 2);
                assert_eq!(done.counts.alone, 1);
                assert_eq!(
                    done.groups[0].outcome.side == Side::Repair,
                    repaired,
                    "{word}"
                );
                let told = done.items.first().and_then(|it| it.apart.as_ref());
                assert_eq!(told.is_some_and(|it| it.contains("alone")), repaired);
            }
            // It fell silent in the discussion.
            let mut words = [STILL, STILL_LEFT];
            words[silent] = "-";
            let later = course(&place(), &[[REPAIR, LEAVE], words]);
            let side = done(&later).groups[0].outcome.side;
            assert_eq!(side == Side::Repair, silent == 1);
            // What the silent one called severe with its last word still stands.
            let mut first = [LEAVE; 2];
            first[silent] = SEVERE;
            let mut words = [STILL_LEFT; 2];
            words[silent] = "-";
            let later = course(&place(), &[first, words]);
            let item = &done(&later).items[0];
            assert!(matches!(item.outcome, Settled::Repair { .. }));
            assert!(item.apart.as_ref().is_some_and(|it| it.contains("severe")));
        }
        assert!(
            course(&place(), &[["-", "-"]]).end.is_err(),
            "nobody reviewed it"
        );
    }

    /// The same: no brief has a finder's name, or the other's verdict before both are in,
    /// and in an exchange each reads what both said before it, and nothing of this one.
    #[test]
    fn no_brief_tells_who_found_a_claim_or_what_the_other_says_now() {
        let played = course(
            &place(),
            &[[REPAIR, LEAVE], [STILL, STILL_LEFT], [STILL, GAVE_WAY]].map(|it| {
                // The peer wants the repair from the second exchange on.
                if it[1] == GAVE_WAY {
                    [STILL, CONVINCED]
                } else {
                    it
                }
            }),
        );
        for (ask, brief) in &played.asked {
            for hidden in ["child-", "generic", "peer", "proposer", "Astra", "Opus"] {
                assert!(!brief.contains(hidden), "{hidden}\n{brief}");
            }
            let told = |exchange: u32, text: &str| {
                assert_eq!(
                    brief.contains(text),
                    ask.exchange > exchange,
                    "{text}\n{brief}"
                );
            };
            told(0, "src/f001.rs:1 loses it");
            told(0, "src/a.rs:2 stops it");
            told(1, "src/a.rs:2 comes too late");
            told(1, "src/a.rs:3 comes first");
            if ask.exchange > 0 {
                let own = if is_first(ask) {
                    "repair, moderate"
                } else {
                    "leave, slight"
                };
                assert!(brief.contains(&format!("**You:** {own}")), "{brief}");
            }
        }
        let briefs = |exchange: u32| {
            let of = played
                .asked
                .iter()
                .filter(move |(ask, _)| ask.exchange == exchange);
            of.map(|(_, brief)| brief.as_str()).collect::<Vec<_>>()
        };
        assert_eq!(briefs(0)[0], briefs(0)[1], "both are asked the same");
        for part in [
            "`issue.md` is the issue.",
            &format!("before the change `{}`", "a".repeat(40)),
            "## B001 it is lost\n\nsrc/f001.rs:1\n\nSituation: it is lost.",
            "You work alone.",
        ] {
            assert!(briefs(0)[0].contains(part), "{part}");
        }
        assert!(briefs(1)[0].contains("A change without such a fact is refused"));
    }

    /// The same: a change of side without a fact is refused, and so is every verdict
    /// without evidence that is there.
    #[test]
    fn an_answer_gives_its_evidence_and_what_changed_its_side() {
        let all: BTreeSet<ClaimId> = (1..=2).map(id).collect();
        let question = |last: Option<Side>| Question {
            items: vec![(id(1), last)],
            shown: Vec::new(),
            text: String::new(),
        };
        let first = |lines: &str| read(&question(None), &all, lines);
        let later = |lines: &str| read(&question(Some(Side::Repair)), &all, lines);
        let (items, ..) =
            later("B001 | leave | slight | changed: src/a.rs:3 runs first | src/a.rs:3 stops it")
                .expect("it names the fact");
        assert_eq!(items[0].changed.as_deref(), Some("src/a.rs:3 runs first"));
        assert!(later("B001 | repair | slight | stays | src/a.rs:3 is too late").is_ok());
        for (lines, why) in [
            (
                "B001 | leave | slight | src/a.rs:3 stops it",
                "after the grade comes",
            ),
            (
                "B001 | leave | slight | stays | src/a.rs:3 stops it",
                "A change of side needs",
            ),
            (
                "B001 | leave | slight | changed: | src/a.rs:3 stops it",
                "names no file and line",
            ),
            (
                "B001 | leave | slight | changed: I am convinced | src/a.rs:3 stops it",
                "the fact that changed your side",
            ),
            (
                "B001 | repair | slight | changed: src/a.rs:3 | src/a.rs:3 is too late",
                "with the same",
            ),
        ] {
            let told = later(lines).expect_err(lines);
            assert!(told.contains(why), "{lines}: {told}");
        }
        for (lines, why) in [
            ("", "an empty answer"),
            ("unread: src/a.rs, it can't be opened", "could not read"),
            ("B002 | SAME | B001 | one cause", "no verdict on B001"),
            (
                "B009 | repair | slight | src/a.rs:3",
                "begins with no claim",
            ),
            ("B002 | repair | slight | src/a.rs:3", "isn't asked about"),
            (
                "B001 | keep | slight | src/a.rs:3",
                "`repair`, `leave` or `file`",
            ),
            ("B001 | repair | src/a.rs:3", "`repair`, `leave` or `file`"),
            (
                "B001 | repair | slight | it fails",
                "names no file and line",
            ),
            (
                "B001 | repair | slight | src/a.rs:3\nB001 | leave | slight | src/a.rs:3",
                "two verdicts",
            ),
            (
                "B001 | SAME | B001 | one cause",
                "SAME names no other claim",
            ),
            (
                "B001 | KNOWN | R1-B001 | one cause",
                "KNOWN names no defect",
            ),
        ] {
            let told = first(lines).expect_err(lines);
            assert!(told.contains(why), "{lines}: {told}");
        }
    }

    /// Two claims are one defect only when both voices say it, in their own words and
    /// through others.
    #[test]
    fn claims_are_one_defect_when_both_voices_call_them_so() {
        let inventory = claims_at(&place(), 4);
        let groups = |own: [&str; 2]| {
            let played = play(&inventory, None, Vec::new(), &|ask, question| {
                let all = question.items.iter();
                let words = all.map(|(claim, _)| format!("{claim} | {REPAIR}\n"));
                let same = own[usize::from(!is_first(ask))]
                    .split(' ')
                    .filter(|it| !it.is_empty());
                let same = same.map(|it| {
                    let (one, other) = it.split_once('~').expect("a pair");
                    format!("B00{one} | SAME | B00{other} | one cause\n")
                });
                Some(words.chain(same).collect())
            });
            let groups = done(&played).groups.iter();
            groups
                .map(|it| {
                    it.claims
                        .iter()
                        .map(ClaimId::as_str)
                        .collect::<Vec<_>>()
                        .join("+")
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(groups(["2~1", "2~1"]), ["B001+B002", "B003", "B004"]);
        assert_eq!(groups(["2~1", ""]), ["B001", "B002", "B003", "B004"]);
        assert_eq!(groups(["2~1 3~2", "3~1 2~3"]), ["B001+B002+B003", "B004"]);
        assert_eq!(groups(["2~1 3~2", "3~1"]), ["B001+B003", "B002", "B004"]);
    }

    /// #10762: a repair of two claims for one defect has to hold for the example of each
    /// finder, and not for what the voices say of them alone.
    #[test]
    fn a_joined_claim_keeps_every_finders_example() {
        let inventory = collect(vec![
            proposal("child-generic", 1, "src/a.rs:3", "Situation: a cut file"),
            proposal(
                "child-proposer",
                1,
                "src/a.rs:9",
                "Situation: an empty file",
            ),
        ]);
        let played = play(&inventory, None, Vec::new(), &|_, question| {
            let all = question.items.iter();
            let words = all.map(|(claim, _)| format!("{claim} | {REPAIR}\n"));
            let same = "B002 | SAME | B001 | one cause\n".to_owned();
            Some(words.chain([same]).collect())
        });
        let [item] = &done(&played).items[..] else {
            panic!("they aren't one");
        };
        let Settled::Repair { condition, .. } = &item.outcome else {
            panic!("it isn't repaired");
        };
        for one in ["a cut file", "an empty file"] {
            let own = condition.cases.iter().filter(|it| it.contains(one));
            assert_eq!(own.count(), 1, "{:?}", condition.cases);
        }
    }

    /// The same: what a voice calls severe and wouldn't leave stays severe, with its steps,
    /// whatever it says of the other claims, also beside the checked repairs.
    #[test]
    fn a_joined_claim_stays_as_severe_as_any_of_its_claims() {
        const OLD: &str = "file | severe | src/f001.rs:1 lost it before";
        const IDLE: &str = "leave | severe | src/a.rs:2 stops it";
        for beside in [None, Some("lost work: a page")] {
            let of = |number: u32, at| Proposal {
                beside,
                ..proposal("child-generic", number, at, "Situation: it is lost")
            };
            let inventory = collect(vec![of(1, "src/a.rs:3"), of(2, "src/b.rs:9")]);
            for (first, is_severe) in [(OLD, true), (IDLE, false)] {
                let played = play(&inventory, None, Vec::new(), &|ask, _| {
                    if ask.exchange > 0 {
                        // Beside the repairs a moderate word alone counts as `leave`.
                        return Some(if is_first(ask) {
                            "B001 | repair | severe | stays | src/f001.rs:1 lost it before"
                                .to_owned()
                        } else {
                            format!("B001 | {STILL_LEFT}")
                        });
                    }
                    let one = if is_first(ask) { first } else { REPAIR };
                    Some(format!(
                        "B001 | {one}\nB002 | {REPAIR}\nB002 | SAME | B001 | one cause"
                    ))
                });
                let done = done(&played);
                if beside.is_some() && !is_severe {
                    assert_eq!(done.items.len(), 0);
                    continue;
                }
                let [item] = &done.items[..] else {
                    panic!("{first}, {beside:?}: {done:?}");
                };
                let Settled::Repair {
                    severity,
                    condition,
                } = &item.outcome
                else {
                    panic!("it isn't repaired");
                };
                assert_eq!(*severity == Severity::Critical, is_severe, "{first}");
                let steps = |it: &String| it.contains("lost it before");
                assert_eq!(condition.cases.iter().any(steps), is_severe);
            }
        }
    }

    /// The same: one voice alone joins nothing, so neither verdict falls on a claim that
    /// its voice didn't judge.
    #[test]
    fn one_voice_alone_joins_no_claims() {
        let played = play(&claims_at(&place(), 2), None, Vec::new(), &|ask, _| {
            is_first(ask)
                .then(|| format!("B001 | {LEAVE}\nB002 | {REPAIR}\nB002 | SAME | B001 | one cause"))
        });
        let sides: Vec<Side> = (done(&played).groups.iter())
            .map(|it| it.outcome.side)
            .collect();
        assert_eq!(sides, [Side::Leave, Side::Repair]);
    }

    /// An answer counts in whatever order its lines stand.
    #[test]
    fn the_order_of_an_answer_is_free() {
        let played = play(&claims_at(&place(), 2), None, Vec::new(), &|_, _| {
            Some(format!("B002 | {REPAIR}\nB001 | {LEAVE}"))
        });
        let items = &played.given[0].verdicts.items;
        assert_eq!([&items[0].claim, &items[1].claim], [&id(1), &id(2)]);
    }

    /// Contract 26: what a voice said of one claim alone counts for all that are one
    /// defect with it, and an earlier private defect stays private as `file` too.
    #[test]
    fn a_filing_keeps_what_was_said_of_each_claim_private() {
        const OLD: &str = "file | moderate | src/a.rs:3 is older";
        let inventory = claims_at(&place(), 2);
        let private = |why: &str| {
            let played = play(&inventory, None, Vec::new(), &|_, _| {
                Some(format!(
                    "B001 | file | moderate | src/a.rs:3 {why}\nB002 | {OLD}\nB002 | SAME | B001 | one cause"
                ))
            });
            to_file(&settled(&inventory, &played).0).expect("filings")[0].private
        };
        assert!(private("lets a command injection in"));
        assert!(!private("is older"));
        // Also where one voice alone joins them, and says it only there.
        for (why, private) in [("one cause", false), ("both let an attacker in", true)] {
            let played = play(&inventory, None, Vec::new(), &|ask, _| {
                let same = format!("\nB002 | SAME | B001 | {why}");
                let same = if is_first(ask) { &same } else { "" };
                Some(format!("B001 | {OLD}\nB002 | {OLD}{same}"))
            });
            let filed = to_file(&settled(&inventory, &played).0).expect("filings");
            let filed: Vec<bool> = filed.iter().map(|it| it.private).collect();
            assert_eq!(filed, [private; 2], "{why}");
        }
        for private in [false, true] {
            let inventory = claims_at(&place(), 1);
            let mut plan = planned(&inventory);
            let first = ItemId::new("R1-B009").expect("an item");
            plan.earlier = vec![Earlier {
                id: first.clone(),
                title: "an earlier one".to_owned(),
                failure: "it is lost".to_owned(),
                required: "it is kept".to_owned(),
                claims: Vec::new(),
                private,
            }];
            let given = plan.voices.clone().map(|voice| {
                let ask = Ask {
                    exchange: 0,
                    part: 1,
                    voice,
                };
                let verdicts = Verdicts {
                    call: ask.call(&place()).expect("call"),
                    claims: plan.claims.clone(),
                    shown: Vec::new(),
                    items: vec![Verdict {
                        claim: id(1),
                        side: Side::File,
                        grade: Grade::Moderate,
                        why: "src/a.rs:3 is older".to_owned(),
                        changed: None,
                    }],
                    same: Vec::new(),
                    back: vec![Back {
                        claim: id(1),
                        of: first.clone(),
                        why: "one cause".to_owned(),
                    }],
                };
                let record = RecordRef::of(&verdicts, &write(&verdicts).expect("a record"));
                Given {
                    voice: ask.voice,
                    record,
                    verdicts,
                }
            });
            let table = Table {
                inventory: &inventory,
                plan: &plan,
                given: &given,
                silent: &BTreeSet::new(),
                contest: None,
            };
            let Next::Settled(end) = table.next().expect("a step") else {
                panic!("it isn't settled");
            };
            let played = Played {
                given: given.to_vec(),
                asked: Vec::new(),
                end: Ok(*end),
            };
            let claims = settled(&inventory, &played).0;
            assert_eq!(to_file(&claims).expect("filings")[0].private, private);
        }
    }

    /// One answer stands for all claims of one defect, and the discussion asks it once.
    #[test]
    fn one_defect_is_discussed_once() {
        let played = play(
            &claims_at(&place(), 2),
            None,
            Vec::new(),
            &|ask, question| {
                let first = is_first(ask);
                if ask.exchange > 0 {
                    assert_eq!(question.items.len(), 1);
                    assert!(
                        question.text.contains("B001, B002 one defect"),
                        "{}",
                        question.text
                    );
                    return Some(format!("B001 | {}", if first { STILL } else { CONVINCED }));
                }
                let word = if first { REPAIR } else { LEAVE };
                Some(format!(
                    "B001 | {word}\nB002 | {word}\nB002 | SAME | B001 | one cause"
                ))
            },
        );
        let item = &done(&played).items[0];
        assert_eq!(item.claims.len(), 2);
        assert_eq!(done(&played).counts.defects, 1);
    }

    fn settled(inventory: &Inventory, played: &Played) -> (Inventory, Settlement) {
        let end = done(played).clone();
        let calls = played
            .given
            .iter()
            .map(|it| it.verdicts.call.clone())
            .collect();
        let claims = Inventory {
            sorting: Sorting::Ended {
                calls,
                groups: end.groups,
            },
            ..inventory.clone()
        };
        let settlement = Settlement {
            calls: Vec::new(),
            place: inventory.place.clone(),
            claims: RecordRef::of(&claims, &write(&claims).expect("claims")),
            verdicts: played.given.iter().map(|it| it.record.clone()).collect(),
            contest: None,
            counts: end.counts,
            items: end.items,
        };
        write(&settlement).expect("a whole record");
        (claims, settlement)
    }

    /// The same: what the owner contests is asked once more, with its fact and with what
    /// both said before, and either verdict settles it.
    #[test]
    fn a_contested_item_gets_one_exchange_more() {
        const FACT: &str = "src/a.rs:8 refuses it before";
        let inventory = claims_at(&place(), 1);
        let before = course(&place(), &[[SEVERE, LEAVE], [STILL_SEVERE, CONVINCED]]);
        let (claims, settlement) = settled(&inventory, &before);
        let contest = Contest {
            place: place(),
            settlement: RecordRef::of(&settlement, &write(&settlement).expect("settled")),
            exchanges: vec![vec![Contested {
                item: settlement.items[0].id.clone(),
                fact: FACT.to_owned(),
            }]],
        };
        let again = |words: [&'static str; 2]| {
            play(
                &inventory,
                Some((&settlement, &contest)),
                before.given.clone(),
                &|ask, question| {
                    assert_eq!(ask.exchange, CONTEST);
                    for part in [FACT, "src/a.rs:2 stops it", "src/a.rs:4 runs before it"] {
                        assert!(question.text.contains(part), "{part}\n{}", question.text);
                    }
                    let own = words[usize::from(!is_first(ask))];
                    (own != "-").then(|| format!("B001 | {own}"))
                },
            )
        };
        let dropped = again([GAVE_WAY, GAVE_WAY]);
        assert_eq!(dropped.asked.len(), 2);
        assert_eq!(done(&dropped).items[0].outcome, Settled::Left);
        assert_eq!(done(&dropped).items[0].said.len(), 6);
        for stays in [[STILL, STILL], [STILL_SEVERE, GAVE_WAY]] {
            let kept = again(stays);
            assert!(matches!(
                done(&kept).items[0].outcome,
                Settled::Repair { .. }
            ));
        }
        // A voice that falls silent in it hasn't given up what it called severe.
        let silent = again(["-", GAVE_WAY]);
        let item = &done(&silent).items[0];
        assert!(matches!(item.outcome, Settled::Repair { .. }));
        let other = again([GAVE_WAY, "-"]);
        assert_eq!(done(&other).items[0].outcome, Settled::Left);
        // Who gave way in it counts too, and every reader sees what became of the item.
        let counts = &done(&dropped).counts;
        assert_eq!((counts.contested, counts.apart), (1, 0));
        let gave = |who: &str| counts.gave_way.get(&party(who)).copied();
        assert_eq!(
            (gave("child-generic"), gave("child-peer")),
            (Some(1), Some(2))
        );
        assert!(
            counts.line().ends_with(", 1 contested"),
            "{}",
            counts.line()
        );
        let last = Settlement {
            items: done(&dropped).items.clone(),
            ..settlement.clone()
        };
        let read = claims.as_settled(Some(&last));
        assert_eq!(read.routed().expect("settled").left.len(), 1);
        assert_eq!(claims.routed().expect("settled").repair.len(), 1);
        let apart = again([STILL, GAVE_WAY]);
        assert_eq!(done(&apart).counts.apart, 1);
        assert_eq!(
            done(&apart).items[0].outcome,
            Settled::Left,
            "nobody calls it severe"
        );
    }

    /// The same: the same claims and answers take the same course for a child and for the
    /// final review.
    #[test]
    fn a_child_and_an_epic_take_the_same_course() {
        let epic = Place {
            unit: Unit::Epic { cycle: 1 },
            ..place()
        };
        for words in [
            vec![[REPAIR, REPAIR]],
            vec![[REPAIR, LEAVE], [STILL, CONVINCED]],
            vec![
                [SEVERE, LEAVE],
                [STILL_SEVERE, STILL_LEFT],
                [STILL_SEVERE, STILL_LEFT],
            ],
            vec![[REPAIR, LEAVE], [STILL, STILL_LEFT], [STILL, STILL_LEFT]],
            vec![["-", SEVERE]],
        ] {
            let [child, epic] = [&place(), &epic].map(|at| course(at, &words));
            let asked = |played: &Played| {
                let all = played.asked.iter();
                all.map(|(ask, brief)| (ask.exchange, ask.part, brief.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(asked(&child), asked(&epic), "every brief is the same");
            let ends = |played: &Played| {
                let items = done(played).items.iter();
                items
                    .map(|it| (it.outcome.clone(), it.said.len()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(ends(&child), ends(&epic));
        }
        let [child, epic] = [place(), epic].map(|at| planned(&claims_at(&at, 1)).voices);
        let names = |all: [Party; 2]| all.map(|it| it.as_str().to_owned());
        assert_eq!(names(child), ["child-generic", "child-peer"]);
        assert_eq!(names(epic), ["epic-generic", "epic-peer"]);
    }

    /// The same: at most 20 claims are in a part, related ones together, and both voices
    /// get the same.
    #[test]
    fn too_many_claims_are_split_with_related_ones_together() {
        let sizes = |plan: &Plan| plan.parts.iter().map(Vec::len).collect::<Vec<_>>();
        assert_eq!(sizes(&planned(&claims_at(&place(), 45))), [PART, PART, 5]);
        assert_eq!(sizes(&planned(&claims_at(&place(), 0))), [0; 0]);
        let places: Vec<String> = (1..=24).map(|it| format!("src/f{it:02}.rs:1")).collect();
        let both = "Situation: it is read by src/f24.rs:9";
        let related = (1..).zip(&places).map(|(number, at)| {
            let text = if number == 1 { both } else { "Situation: x" };
            proposal("child-generic", number, at, text)
        });
        let plan = planned(&collect(related.collect()));
        assert!(plan.parts[0].contains(&id(1)) && plan.parts[0].contains(&id(24)));
        // One crowded file is split between neighbours.
        let places: Vec<String> = (1..=45).map(|line| format!("src/a.rs:{line}")).collect();
        let crowded = (1..).zip(&places);
        let crowded =
            crowded.map(|(number, at)| proposal("child-generic", number, at, "Situation: x"));
        let crowded = planned(&collect(crowded.collect()));
        assert_eq!(sizes(&crowded), [PART, PART, 5]);
        assert_eq!(crowded.parts.concat(), (1..=45).map(id).collect::<Vec<_>>());
        let played = play(
            &claims_at(&place(), 21),
            None,
            Vec::new(),
            &|_, question| {
                let all = question
                    .items
                    .iter()
                    .map(|(claim, _)| format!("{claim} | {LEAVE}\n"));
                Some(all.collect())
            },
        );
        let asked: Vec<_> = played
            .asked
            .iter()
            .map(|(ask, _)| (ask.part, is_first(ask)))
            .collect();
        assert_eq!(asked, [(1, true), (1, false), (2, true), (2, false)]);
        assert_eq!(played.asked[0].1, played.asked[1].1);
        assert!(
            played.asked[0].1.contains("- B021 src/f021.rs:1"),
            "others are named"
        );
    }

    /// Contract 19: what lies beside the checked repairs starts nothing unless it is
    /// severe, whatever a voice wants, and the operator is told its name (B595).
    #[test]
    fn a_smaller_defect_beside_the_repairs_starts_nothing() {
        let inventory = collect(vec![Proposal {
            beside: Some("lost work: a page"),
            ..proposal("child-generic", 1, "src/f001.rs:1", "Situation: it is lost")
        }]);
        let smaller_file = "file | moderate | src/f001.rs:1 is older";
        for (words, side, named) in [
            ([REPAIR, REPAIR], Side::Leave, 1),
            ([smaller_file, REPAIR], Side::Leave, 1),
            ([LEAVE, LEAVE], Side::Leave, 0),
            ([SEVERE, SEVERE], Side::Repair, 0),
        ] {
            let played = play(&inventory, None, Vec::new(), &|ask, _| {
                Some(format!("B001 | {}", words[usize::from(!is_first(ask))]))
            });
            assert_eq!(played.asked.len(), 2, "{words:?}");
            // The voices go by the checker's own grounds.
            let brief = &played.asked[0].1;
            assert!(brief.contains(&ultra_serious()), "{brief}");
            let (claims, settlement) = settled(&inventory, &played);
            assert_eq!(settlement.items.len(), usize::from(side == Side::Repair));
            let filed = claims.routed().expect("settled").file.len();
            assert_eq!(filed, 0);
            let told = smaller_beside(&claims).expect("settled");
            assert_eq!(told.len(), named, "{words:?}: {told:?}");
        }
    }

    /// The architecture files are named to the voices where there are some, and a change's
    /// own file of that name is no rule (#10626).
    #[test]
    fn the_architecture_rules_are_told_where_there_are_some() {
        const INVARIANTS: &str = "rules/change-1/ARCHITECTURAL_INVARIANTS.md";
        let inventory = claims_at(&place(), 1);
        let plan = planned(&inventory);
        let told = |names: &[&str]| {
            let file = |name: &&str| ((*name).to_owned(), "### I-1: Lose nothing".to_owned());
            let files: Vec<_> = names.iter().map(file).collect();
            let material = Material {
                files: &files,
                ..MATERIAL
            };
            let table = Table {
                inventory: &inventory,
                plan: &plan,
                given: &[],
                silent: &BTreeSet::new(),
                contest: None,
            };
            let Next::Ask(due) = table.next().expect("a step") else {
                panic!("nothing is asked");
            };
            table.question(&due[0], &material).expect("a question").text
        };
        let guidelines = "rules/ARCHITECTURAL_GUIDELINES.md";
        let brief = told(&["rules/AGENTS.md", INVARIANTS, guidelines]);
        let listed = format!("\n- `{INVARIANTS}`\n- `{guidelines}`\n");
        assert!(brief.contains(&listed), "{brief}");
        assert!(!brief.contains("Lose nothing") && !brief.contains("rules/AGENTS.md"));
        let without = told(&["rules/AGENTS.md", "ARCHITECTURAL_INVARIANTS.md"]);
        assert!(!without.contains("ARCHITECTURAL"), "{without}");
    }

    /// A name is replaced whole, and not as a part of another.
    #[test]
    fn a_claim_names_no_earlier_judgment() {
        let text = "Situation: s1.gap.x and s1.gap.x.2, as s1.gap.x. It fails";
        let inventory = collect(vec![proposal("child-generic", 1, "src/a.rs:3", text)]);
        let known_as = [("s1.gap.x".to_owned(), "carried-1".to_owned())];
        let material = Material {
            known_as: &known_as,
            closed: &[],
            ..MATERIAL
        };
        let plan = planned(&inventory);
        let table = Table {
            inventory: &inventory,
            plan: &plan,
            given: &[],
            silent: &BTreeSet::new(),
            contest: None,
        };
        let ask = Ask {
            exchange: 0,
            part: 1,
            voice: party("child-generic"),
        };
        let brief = table.question(&ask, &material).expect("a question").text;
        let own = "Situation: carried-1 and s1.gap.x.2, as carried-1. It fails";
        assert!(brief.contains(own), "{brief}");
    }

    /// Evidence names a file and line that is there, or quotes the requirements. A path
    /// can have a space, a `$` and other marks (B631 of the final review).
    #[test]
    fn evidence_has_to_be_there() {
        let rules = [
            (
                "rules/change-1/ARCHITECTURAL_INVARIANTS.md".to_owned(),
                "one\ntwo\n".to_owned(),
            ),
            (
                "rules/my service/$app/ARCHITECTURAL_INVARIANTS.md".to_owned(),
                "one\n".to_owned(),
            ),
            (
                "epic/changes/a~app+50.md".to_owned(),
                "It works.\n".to_owned(),
            ),
        ];
        let there = |name: &str| match name {
            "src/a.rs" | "My App/Foo.swift" | "routes/$id/page.tsx" | "src/a,key=b.ts" => 9,
            "Makefile" => 2,
            _ => 0,
        };
        let ground = Ground {
            lines: &|name| Ok(there(name)),
            spec: vec![SPEC],
            files: &rules,
        };
        for fact in [
            "a guard at `src/a.rs:9` stops it",
            "`src/a.rs`:3-5 stops it",
            "Makefile:2 runs it",
            "`My App/Foo.swift:9` stops it",
            "it is stopped by My App/Foo.swift:9",
            "(routes/$id/page.tsx:3) stops it",
            "src/a,key=b.ts:3 stops it",
            "the issue says \"Save one checked result before routing.\"",
            "\u{201c}accept KEEP with requirement, harm ... FILE with older\u{201d}",
            "\"Accept KEEP with \u{2026} DISCARD with false\"",
            "`rules/change-1/ARCHITECTURAL_INVARIANTS.md:2` allows it",
            "rules/my service/$app/ARCHITECTURAL_INVARIANTS.md:1 allows it",
            "epic/changes/a~app+50.md:1 says it",
            "/stage/rules/change-1/ARCHITECTURAL_INVARIANTS.md:1 allows it",
        ] {
            assert_eq!(ground.shows(fact), Ok(true), "{fact}");
        }
        for fact in [
            "Not run",
            "a guard stops it",
            "src/gone.rs:1 stops it",
            "src/a.rs:10 stops it",
            "src/a.rs:0 stops it",
            "My App/Foo.swift:10 stops it",
            "routes/$id/gone.tsx:1 stops it",
            "rules/change-1/ARCHITECTURAL_INVARIANTS.md:3 allows it",
            "other-rules/change-1/ARCHITECTURAL_INVARIANTS.md:1 allows it",
            "src/a.rs stops it",
            "\"There is an appeal for every claim\"",
            "\"There is no appeal ... Accept KEEP with requirement\"",
            "\"KEEP ... FILE\"",
            "Save one checked result before routing.",
        ] {
            assert_eq!(ground.shows(fact), Ok(false), "{fact}");
        }
        let gone = Ground {
            lines: &|_| Err("the clone is gone".to_owned()),
            spec: Vec::new(),
            files: &[],
        };
        assert!(
            gone.shows("a.rs:1")
                .is_err_and(|why| why.contains("the clone is gone"))
        );
    }

    /// Settled claims, each as `sides` has it.
    fn decided(proposals: Vec<Proposal<'_>>, sides: &[Side]) -> Inventory {
        said_of(proposals, sides, "src/a.rs:1 shows it")
    }

    fn said_of(proposals: Vec<Proposal<'_>>, sides: &[Side], why: &str) -> Inventory {
        let mut inventory = collect(proposals);
        let groups = (1..).zip(sides).map(|(number, side)| Group {
            claims: vec![id(number)],
            outcome: Outcome {
                private: false,
                side: *side,
                said: ["child-generic", "child-peer"]
                    .map(|by| Said {
                        by: party(by),
                        exchange: 0,
                        verdict: Verdict {
                            claim: id(number),
                            side: *side,
                            grade: Grade::Moderate,
                            why: why.to_owned(),
                            changed: None,
                        },
                    })
                    .into(),
                joined: Vec::new(),
            },
        });
        inventory.sorting = Sorting::Ended {
            calls: vec![
                Ask {
                    exchange: 0,
                    part: 1,
                    voice: party("child-generic"),
                }
                .call(&place())
                .expect("call"),
            ],
            groups: groups.collect(),
        };
        inventory
    }

    /// The one issue of `texts`, all one older defect.
    fn one_filing(texts: &[String], why: &str) -> Vec<String> {
        let places: Vec<String> = (0..texts.len())
            .map(|it| format!("src/f{it}.rs:1"))
            .collect();
        let proposals = (1..).zip(places.iter().zip(texts));
        let proposals = proposals.map(|(number, (at, text))| proposal("a", number, at, text));
        let mut all = said_of(proposals.collect(), &[Side::File], why);
        let Sorting::Ended { groups, .. } = &mut all.sorting else {
            panic!("not ended");
        };
        groups[0].claims = (1..=texts.len()).map(id).collect();
        let mut filed = to_file(&all).expect("filings");
        assert_eq!(filed.len(), 1);
        let older = filed.remove(0).older;
        let lines = older.line.lines().map(|line| format!("`{line}`"));
        older.claim.texts.into_iter().chain(lines).collect()
    }

    /// One issue fits the forge with all its reports and lines, however many,
    /// and says that they are cut.
    #[test]
    fn a_filing_fits_an_issue() {
        for (count, text) in [(2, "é".repeat(17_000)), (100, "x".repeat(600))] {
            let all = one_filing(&vec![text; count], &"y".repeat(150));
            let body = all.join("\n\n");
            assert!(body.len() < 62_000, "{count}: {}", body.len());
            assert!(body.contains("are cut to fit"), "{count}");
        }
        let short = one_filing(&["one".to_owned(), "two".to_owned()], "x");
        assert!(!short.concat().contains("are cut to fit"));
    }

    /// A secret that lies across the cut is redacted before it.
    #[test]
    fn a_secret_is_redacted_before_a_report_is_cut() {
        let secret = format!("ghp_{}", "a1B2c3D4".repeat(5));
        for before in (14_960..15_010).step_by(5) {
            let text = format!("{} {secret} {}", "x".repeat(before), "z ".repeat(9_000));
            let body = one_filing(&[text.clone(), text], "x").concat();
            assert!(!body.contains("ghp_"), "{before}");
        }
    }

    /// What came of something that is kept on this machine goes to no forge, whatever
    /// its words are.
    #[test]
    fn a_kept_claim_is_filed_as_private() {
        for kept in [false, true] {
            let mut one = proposal("epic-generic", 1, "src/a.rs:1", "a page is lost");
            one.kept = kept;
            let inventory = decided(vec![one], &[Side::File]);
            let filed = to_file(&inventory).expect("filings");
            assert_eq!(filed[0].private, kept);
        }
    }

    /// Contract 26: what is about security goes to no forge.
    #[test]
    fn a_claim_about_security_is_marked_private() {
        let private = |finder: &str, text: &str| {
            let one = vec![proposal(finder, 1, "src/a.rs:1", text)];
            let inventory = decided(one, &[Side::File]);
            to_file(&inventory).expect("filings")[0].private
        };
        assert!(private("epic-security", "Situation: x"));
        for text in [
            "a command injection by a title",
            "the token is a secret",
            "it breaks a rule of docs/security",
            "focus-area: security",
            "Opening another user's preview runs their script",
            "XSS in previews",
        ] {
            assert!(private("child-generic", text), "{text}");
        }
        assert!(!private("child-generic", "Situation: a cut file"));
    }

    /// Acceptance 4: the command joins the same place and failure text alone,
    /// with both finders and both texts.
    #[test]
    fn only_the_same_place_and_failure_text_are_one_claim() {
        let one =
            "Situation: a cut file.\nIt reads  as empty.\nAssumption: none\nRepair: refuse it";
        let two = "Situation: a cut file. It reads as empty.\nRepair: ask for its length";
        let other = "Situation: a cut file. It reads as whole.\nRepair: refuse it";
        let mut aged = proposal("child-proposer", 4, "src/a.rs:3", two);
        aged.older = Some("the base has it at src/a.rs:2");
        let proposals = vec![
            proposal("child-generic", 1, "src/b.rs:1", one),
            proposal("child-generic", 2, "src/a.rs:20", one),
            proposal("child-generic", 3, "src/a.rs:3", one),
            aged,
            proposal("child-proposer", 5, "src/a.rs:3", other),
        ];
        let inventory = collect(proposals.clone());
        let told: Vec<(&str, usize, usize)> = (inventory.claims.iter())
            .map(|it| (it.at.as_str(), it.from.len(), it.texts.len()))
            .collect();
        // By place, so that no order tells the finder.
        assert_eq!(
            told,
            [
                ("src/a.rs:3", 2, 2),
                ("src/a.rs:3", 1, 1),
                ("src/a.rs:20", 1, 1),
                ("src/b.rs:1", 1, 1)
            ]
        );
        assert_eq!(
            inventory.claims[0].older.as_deref(),
            Some("the base has it at src/a.rs:2")
        );
        assert_eq!(collect(proposals.into_iter().rev().collect()), inventory);
        assert!(collect(Vec::new()).routed().is_ok(), "nothing is open");
        assert!(inventory.routed().is_err(), "not settled yet");
    }

    /// A path is taken whole or not at all: its end can be another tree's file.
    #[test]
    fn a_place_is_the_whole_path() {
        for (text, there) in [
            (
                "a~app@main/src/[id]/page.tsx:40",
                "a~app@main/src/[id]/page.tsx",
            ),
            (
                "(src/[...all]/(shop)/a-b.ts:40)",
                "src/[...all]/(shop)/a-b.ts",
            ),
            ("[src/a.rs:40](x)", "src/a.rs"),
            ("see ./Makefile:40", "Makefile"),
            ("a~app@main/$id/page.tsx:40", "a~app@main/$id/page.tsx"),
            ("\u{201c}src/a.rs:40\u{201d}", "src/a.rs"),
        ] {
            assert_eq!(places(text).collect::<Vec<_>>(), [(there, 40)], "{text}");
        }
        let two = places("src/a.rs:3-5,src/b.rs:4").map(|(path, _)| path);
        assert_eq!(two.collect::<Vec<_>>(), ["src/a.rs", "src/b.rs"]);
        for text in [
            "a~app@main/[a b]/page.tsx:40",
            "a~app@main/src/key=page.tsx:40",
            "a~app@main/src/a,page.tsx:40",
            "a~app@main/src/a(page.tsx:40",
        ] {
            assert_eq!(places(text).count(), 0, "{text}");
        }
    }

    /// Item 9: what an earlier round or check raised is linked, not settled again.
    #[test]
    fn a_repeated_claim_is_the_known_one() {
        let first = decided(
            vec![
                Proposal {
                    title: "a discarded one",
                    ..proposal("child-generic", 1, "src/a.rs:1", "It is lost.")
                },
                proposal("child-generic", 2, "src/a.rs:1", "It is lost."),
            ],
            &[Side::Leave, Side::Repair],
        );
        let mut check = place();
        check.round = 2;
        let raised = |number, at, text| {
            let mut one = proposal("child-generic", number, at, text);
            one.from.place = check.clone();
            one.title = "in other words";
            one
        };
        let mut search = first.answered[0].clone();
        search.place = check.clone();
        let collected = |proposals: Vec<Proposal<'_>>| {
            let of = (&check, &first.revisions[..]);
            let before = std::slice::from_ref(&first);
            Inventory::collect(of, vec![search.clone()], Vec::new(), proposals, before)
                .expect("claims")
        };
        let again = || raised(1, "src/a.rs:1", "It is  lost.\nRepair: another");
        let only = collected(vec![again()]);
        assert_eq!(only.claims.len(), 0);
        assert!(only.routed().is_ok(), "nobody is asked");
        let mixed = collected(vec![again(), raised(2, "src/b.rs:1", "It is lost.")]);
        assert_eq!(mixed.claims.len(), 1);
        assert_eq!(mixed.sorting, Sorting::Pending);
        assert_eq!(mixed.known[0].claim.place, place());
        assert_eq!(
            mixed.known[0].claim.claim,
            id(2),
            "the repaired one, which is due again"
        );
        assert_eq!(mixed.known[0].from.number, 1);
        write(&mixed).expect("a whole record");
        // Only what this review has decided is known.
        let refused = |other: Inventory| {
            let of = (&check, &first.revisions[..]);
            Inventory::collect(
                of,
                vec![search.clone()],
                Vec::new(),
                vec![again()],
                &[other],
            )
            .expect_err("not known")
        };
        let mut pending = first.clone();
        pending.sorting = Sorting::Pending;
        assert!(refused(pending).contains("not settled yet"));
        let mut foreign = first.clone();
        foreign.place.unit = Unit::Child {
            step: "8".to_owned(),
        };
        assert!(refused(foreign).contains("no part of"));
    }

    /// What the voices said of a claim counts for its issue as the claim's own words do,
    /// also why they joined another to it.
    #[test]
    fn every_word_of_the_voices_counts_for_an_issue() {
        const TOLD: &str = "an attacker gets in at src/a.rs:1";
        for (why, joined, private) in [
            ("src/a.rs:1 shows it", "one place", false),
            (TOLD, "one place", true),
            ("src/a.rs:1 shows it", TOLD, true),
        ] {
            let one = vec![proposal("a", 1, "src/a.rs:1", "Situation: x")];
            let mut inventory = said_of(one, &[Side::File], why);
            let Sorting::Ended { groups, .. } = &mut inventory.sorting else {
                panic!("not ended");
            };
            groups[0].outcome.joined.push(joined.to_owned());
            let filed = to_file(&inventory).expect("filings");
            assert_eq!(filed[0].private, private, "{why} {joined}");
        }
    }

    /// No two pieces of the voices' work share a conversation, and none is the one that
    /// searched.
    #[test]
    fn each_piece_of_work_has_a_conversation_of_its_own() {
        let at = |unit: Unit, round| Place {
            unit,
            round,
            ..place()
        };
        let repairs = |check: &str| Unit::Repairs {
            cycle: 1,
            check: check.to_owned(),
        };
        let name = |place: &Place, exchange, part| {
            let ask = Ask {
                exchange,
                part,
                voice: party("epic-generic"),
            };
            ask.call(place).expect("call").assignment.to_string()
        };
        let epic = at(Unit::Epic { cycle: 1 }, 1);
        assert_eq!(name(&epic, 0, 1), "verdict-1-1");
        assert_eq!(
            name(&epic, 2, 1),
            "verdict-1-1",
            "an exchange goes on in it"
        );
        assert_eq!(name(&epic, 0, 2), "verdict-1-2");
        assert_eq!(name(&at(Unit::Epic { cycle: 1 }, 2), 0, 1), "verdict-2-1");
        let [one, other] = ["F1", "f1"].map(|check| name(&at(repairs(check), 1), 0, 1));
        assert!(one != other && one != name(&epic, 0, 1));
    }
}
