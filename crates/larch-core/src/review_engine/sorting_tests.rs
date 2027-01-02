#[cfg(test)]
mod review_engine_sorting_tests {
    use super::super::{
        call::{CallId, Duty},
        claims::{Group, Inventory, Outcome, Proposal, Same, Sorting},
        decision::{Decision, Line},
        panel::Panel,
        record::{RecordRef, write},
        sorting::{
            Ground, Judged, Material, Plan, call, join_files, part_files, places, plan, read_join,
            read_part, tokens,
        },
        subject::{
            Assignment, ClaimId, ClaimRef, Commit, Digest, FindingRef, Party, Place, Revision, Unit,
        },
    };
    use crate::implement_epic::sorting::record::to_file;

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
            unseen: None,
            kept: false,
        }
    }

    fn collect(proposals: Vec<Proposal<'_>>) -> Inventory {
        let search = CallId {
            duty: Duty::Search,
            assignment: Assignment::new("whole").expect("assignment"),
            ..call(&place(), &party("child-generic"), Duty::Sort, 1).expect("call")
        };
        let revision = Revision {
            of: "acme/widgets#12".to_owned(),
            base: Commit::new(&"a".repeat(40)).expect("commit"),
            head: Commit::new(&"b".repeat(40)).expect("commit"),
        };
        let of = (&place(), &[revision][..]);
        Inventory::collect(of, vec![search], Vec::new(), proposals, &[]).expect("claims")
    }

    const MATERIAL: Material<'_> = Material {
        scope: "`issue.md` is the issue.",
        files: &[],
        spec: &["issue.md"],
        known_as: &[],
    };

    fn planned(inventory: &Inventory, limit: usize) -> Plan {
        let panel = Panel::shipped().expect("panel");
        let of = |id: &str| &panel.reviewer(&party(id)).expect("reviewer").setup;
        let claims = RecordRef::of(inventory, &write(inventory).expect("claims"));
        let judges = (of("child-judge"), of("child-judge-substitute"));
        plan((inventory, claims), &MATERIAL, judges, limit)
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
        let clean = collect(Vec::new());
        assert_eq!(clean.needs_discussion(), Ok(false));
        assert!(inventory.needs_discussion().is_err(), "not sorted yet");
    }

    #[test]
    fn the_judge_reads_everything_but_who_found_it() {
        let mut one = proposal("child-generic", 7, "src/a.rs:3", "Situation: x");
        one.older = Some("the base has it");
        let inventory = collect(vec![one]);
        let material = Material {
            files: &[("issue.md".to_owned(), SPEC.to_owned())],
            ..MATERIAL
        };
        let files = part_files(&inventory, &[id(1)], &material, Some("B001 is not decided"));
        assert_eq!(files[1], ("issue.md".to_owned(), SPEC.to_owned()));
        let brief = &files[0].1;
        for part in [
            "Would we regret merging without this repair?",
            "`B007 | SAME | B003 |",
            "Something you haven't opened is no evidence.",
            "`issue.md` is the issue.",
            &format!("before the change `{}`", "a".repeat(40)),
            "## B001 it is lost\n\nsrc/a.rs:3\nSaid to be older than the change: the base has it\n\nSituation: x",
            "It could not be taken: B001 is not decided.",
        ] {
            assert!(brief.contains(part), "{part}\n{brief}");
        }
        for hidden in ["child-", "generic", "proposer"] {
            assert!(!brief.contains(hidden), "{hidden}");
        }
        let first = part_files(&inventory, &[id(1)], &material, None);
        assert!(!first[0].1.contains("Your last answer"));
    }

    const INVARIANTS: &str = "rules/change-1/ARCHITECTURAL_INVARIANTS.md";

    /// Acceptance 3 and 4 of #10626: the brief has the paths of the architecture files
    /// alone, and without one it says nothing of them.
    #[test]
    fn the_architecture_rules_are_told_where_there_are_some() {
        let inventory = collect(vec![proposal("child-generic", 1, "src/a.rs:3", "x")]);
        let told = |names: &[&str]| {
            let file = |name: &&str| ((*name).to_owned(), "### I-1: Lose nothing".to_owned());
            let files: Vec<_> = names.iter().map(file).collect();
            let material = Material {
                files: &files,
                ..MATERIAL
            };
            let mut files = part_files(&inventory, &[id(1)], &material, None);
            assert_eq!(files.len(), names.len() + 1, "each is beside the brief");
            files.swap_remove(0).1
        };
        let guidelines = "rules/ARCHITECTURAL_GUIDELINES.md";
        let brief = told(&["rules/AGENTS.md", INVARIANTS, guidelines]);
        for part in [
            "An invariant has no exception.",
            &format!("\n- `{INVARIANTS}`\n- `{guidelines}`\n\n# Subject"),
        ] {
            assert!(brief.contains(part), "{part}\n{brief}");
        }
        assert!(!brief.contains("Lose nothing") && !brief.contains("rules/AGENTS.md"));
        // A change's own file of that name is no rule.
        let without = told(&["rules/AGENTS.md", "ARCHITECTURAL_INVARIANTS.md"]);
        assert!(!without.contains("ARCHITECTURAL"), "{without}");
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
            ("\u{201c}src/a.rs:40\u{201d}", "src/a.rs"),
        ] {
            assert_eq!(places(text).collect::<Vec<_>>(), [(there, 40)], "{text}");
        }
        let two = places("src/a.rs:3-5,src/b.rs:4").map(|(path, _)| path);
        assert_eq!(two.collect::<Vec<_>>(), ["src/a.rs", "src/b.rs"]);
        for text in [
            "a~app@main/$id/page.tsx:40",
            "a~app@main/[a b]/page.tsx:40",
            "a~app@main/src/key=page.tsx:40",
            "a~app@main/src/a,page.tsx:40",
            "a~app@main/src/a(page.tsx:40",
        ] {
            assert_eq!(places(text).count(), 0, "{text}");
        }
    }

    /// A name is replaced whole, and not as a part of another.
    #[test]
    fn a_claim_names_no_earlier_judgment() {
        let text = "Situation: s1.gap.x and s1.gap.x.2, as s1.gap.x. It fails";
        let inventory = collect(vec![proposal("child-generic", 1, "src/a.rs:3", text)]);
        let known_as = [("s1.gap.x".to_owned(), "carried-1".to_owned())];
        let material = Material {
            known_as: &known_as,
            ..MATERIAL
        };
        let brief = &part_files(&inventory, &[id(1)], &material, None)[0].1;
        let own = "Situation: carried-1 and s1.gap.x.2, as carried-1. It fails";
        assert!(brief.contains(own), "{brief}");
    }

    fn read(count: usize, answer: &str) -> Result<Vec<Line>, String> {
        read_as(count, answer, false)
    }

    fn read_as(count: usize, answer: &str, is_last: bool) -> Result<Vec<Line>, String> {
        let lines = |path: &str| {
            Ok(match path {
                "src/a.rs" | "a.rs" | "Makefile" => 9,
                _ => 0,
            })
        };
        let rules = (INVARIANTS.to_owned(), "one\ntwo\n".to_owned());
        let ground = Ground {
            lines: &lines,
            spec: vec![SPEC],
            architecture: vec![&rules],
        };
        let part: Vec<ClaimId> = (1..=count).map(id).collect();
        read_part(&part, &ground, answer, is_last).map_err(|fault| fault.correction())
    }

    /// Acceptance 4 and 10: every invalid line is told, so that a retry knows.
    #[test]
    fn an_answer_with_one_fault_decides_nothing() {
        let good = "B001 | KEEP | harm | a.rs:3\nB002 | SAME | B001 | one lock\nB003 | DISCARD | minor | x";
        assert_eq!(read(3, good).map(|lines| lines.len()), Ok(3));
        let copied: Vec<String> = good.lines().map(|line| format!("`{line}`")).collect();
        assert!(read(3, &format!("```text\n{}\n```", copied.join("\n"))).is_ok());
        for (line, why) in [
            ("B002 | SAME | B002 | x", "B002 is the SAME"),
            ("B002 | SAME | B009 | x", "B002 is the SAME"),
            ("B002 | SAME | B001 | ", "line 2 is no"),
            ("B002 | KEEP | older | x", "line 2 is no"),
            ("B002 | KEEP | harm | ", "line 2 is no"),
            ("B001 | KEEP | harm | x", "B001 is decided twice"),
            ("B009 | KEEP | harm | x", "line 2 decides a claim"),
            ("Here they are:", "line 2 is no"),
            ("", "B002 is not decided"),
        ] {
            let answer = good.replace("B002 | SAME | B001 | one lock", line);
            let told = read(3, &answer).expect_err(line);
            assert!(told.contains(why), "{line}: {told}");
        }
        // #10722: what the judge writes before or behind its lines costs no call.
        for (before, behind) in [
            (
                "<!-- -->BEGIN and END markers aren't defined in the brief, so this is the answer in the line format it specifies.\n\n",
                "",
            ),
            (
                "<!-- The brief names no markers; it asks for one line per claim. -->\n",
                "",
            ),
            (
                "I read B001 to B003 for the B2B part.\nKEEP, FILE or DISCARD, as the brief says:\n",
                "\nB002 was the hardest. For B003 I read cell B2 of the source file.",
            ),
            (
                "<<<ANSWER\n",
                "\nANSWER>>>The brief doesn't define any answer markers, so I chose the `<<<ANSWER` and `ANSWER>>>` lines myself. I ran no tests.",
            ),
        ] {
            let answer = format!("{before}{good}{behind}");
            assert_eq!(read(3, &answer), read(3, good), "{answer}");
            for (cut, why) in [
                (good.replace("\nB003", "\n\nAnd then:\nB003"), " is no "),
                (good.replace("B003 | DISCARD", "B003 | DROP"), " is no "),
                (good.replace("B003 |", "B002 |"), "B002 is decided twice"),
                (good.replace("B003 |", "B009 |"), "decides a claim"),
                (
                    good.replace("\nB003 | DISCARD | minor | x", ""),
                    "B003 is not",
                ),
            ] {
                let told = read(3, &format!("{before}{cut}{behind}")).expect_err(&cut);
                assert!(told.contains(why), "{cut}: {told}");
            }
        }
        // Text that could be meant as a decision is none of that.
        for odd in [
            "B003 | DISCARD | minor",
            "- B001 | KEEP | harm | x",
            "B003 matters after all: KEEP.",
            "B001: FILE",
            "B001, discard, minor, x",
            "**B003**: keep",
            "DISCARD B9 too.",
            "B001 is the SAME as B003.",
        ] {
            for answer in [format!("{odd}\n{good}"), format!("{good}\n{odd}")] {
                assert!(read(3, &answer).is_err(), "{answer}");
            }
        }
        let chain = "B001 | KEEP | harm | x\nB002 | SAME | B001 | x\nB003 | SAME | B002 | x";
        assert!(read(3, chain).is_err_and(|why| why.contains("B003 is the SAME")));
        assert!(read(1, "").is_err());
    }

    /// Acceptance 10, and the lesson of this epic's own reviews: a shortened
    /// quote is found, an invented one is not.
    #[test]
    fn a_false_names_evidence_that_is_there() {
        let false_by = |fact: &str| read(1, &format!("B001 | DISCARD | false | {fact}"));
        for there in [
            "a guard at `src/a.rs:9` stops it",
            "`src/a.rs`:3-5 stops it",
            "Makefile:2 runs it",
            "the issue says \"Save one checked result before routing.\"",
            "\u{201c}accept KEEP with requirement, harm ... FILE with older\u{201d}",
            "\"Accept KEEP with \u{2026} DISCARD with false\"",
            "`rules/change-1/ARCHITECTURAL_INVARIANTS.md:2` allows it",
            "/stage/rules/change-1/ARCHITECTURAL_INVARIANTS.md:1 allows it",
        ] {
            assert!(false_by(there).is_ok(), "{there}");
        }
        for gone in [
            "Not run",
            "a guard stops it",
            "src/gone.rs:1 stops it",
            "src/a.rs:10 stops it",
            "src/a.rs:0 stops it",
            "rules/change-1/ARCHITECTURAL_INVARIANTS.md:3 allows it",
            "other-rules/change-1/ARCHITECTURAL_INVARIANTS.md:1 allows it",
            "src/a.rs stops it",
            "\"There is an appeal for every claim\"",
            "\"There is no appeal ... Accept KEEP with requirement\"",
            "\"KEEP ... FILE\"",
            "Save one checked result before routing.",
        ] {
            let why = false_by(gone).expect_err(gone);
            assert!(why.starts_with("B001: `false` names no file"), "{why}");
        }
        // In the last answer only its own claim stays undecided, with those it holds.
        let mixed = "B001 | DISCARD | false | Not run\nB002 | SAME | B001 | one lock\nB003 | KEEP | harm | x";
        assert!(read(3, mixed).is_err());
        let lines = read_as(3, mixed, true).expect("lines");
        assert!(matches!(
            &lines[..],
            [Line::Open(_), Line::Same(_), Line::Decided(_)]
        ));
        let inventory = collect(vec![
            proposal("child-generic", 1, "src/a.rs:1", "one"),
            proposal("child-generic", 2, "src/a.rs:2", "two"),
            proposal("child-generic", 3, "src/a.rs:3", "three"),
        ]);
        let judged = Judged::new(&planned(&inventory, 100_000), &[Some(lines)]).expect("groups");
        let Sorting::Ended { groups, .. } = judged.sorted(Vec::new(), Some(&[])) else {
            unreachable!()
        };
        assert_eq!(groups[0].claims, [id(1), id(2)]);
        assert_eq!(groups[0].outcome, Outcome::Unfiltered);
        assert!(matches!(groups[1].outcome, Outcome::Decided { .. }));
        assert!(read(1, "B001 | DISCARD | minor | Not run").is_ok());
        let ground = Ground {
            lines: &|_| Err("the clone is gone".to_owned()),
            spec: Vec::new(),
            architecture: Vec::new(),
        };
        let read = read_part(&[id(1)], &ground, "B001 | DISCARD | false | a.rs:1", true);
        assert!(read.is_err_and(|why| why.to_string().contains("the clone is gone")));
    }

    fn sizes(plan: &Plan) -> Vec<usize> {
        plan.parts.iter().map(Vec::len).collect()
    }

    /// Acceptance 12: related claims stay together while they fit, and one
    /// crowded file is split.
    #[test]
    fn too_many_claims_are_split_with_related_ones_together() {
        let text = |other: &str| format!("Situation: {} {other}", "word ".repeat(40));
        let (alone, both) = (text(""), text("read by src/c.rs:9"));
        let inventory = collect(vec![
            proposal("child-generic", 1, "src/a.rs:1", &both),
            proposal("child-generic", 2, "src/b.rs:1", &alone),
            proposal("child-generic", 3, "src/c.rs:1", &alone),
        ]);
        let one = tokens(&alone) + 20;
        assert_eq!(sizes(&planned(&inventory, 100 * one)), [3]);
        let two = planned(&inventory, 2 * one + 10);
        assert_eq!(two.parts, [vec![id(1), id(3)], vec![id(2)]]);

        let places: Vec<String> = (1..=5).map(|line| format!("src/a.rs:{line}")).collect();
        let crowded: Vec<Proposal<'_>> = (1..)
            .zip(&places)
            .map(|(number, at)| proposal("child-generic", number, at, &alone))
            .collect();
        let crowded = planned(&collect(crowded), 2 * one + 10);
        assert_eq!(sizes(&crowded), [2, 2, 1]);
        assert_eq!(
            crowded.parts.concat(),
            (1..=5).map(id).collect::<Vec<_>>(),
            "every claim once, neighbours together"
        );
        // One claim above the limit has a part of its own.
        assert_eq!(sizes(&planned(&inventory, 1)), [1, 1, 1]);
    }

    /// Three claims in a part each, whose judges gave `lines`; `-` failed.
    fn judged(lines: [&str; 3]) -> (Inventory, Plan, Judged) {
        let inventory = collect(vec![
            proposal("child-generic", 1, "src/a.rs:1", "Situation: x"),
            proposal("child-proposer", 1, "src/b.rs:1", "Situation: y"),
            proposal("child-proposer", 2, "src/c.rs:1", "Situation: z"),
        ]);
        let plan = planned(&inventory, 1);
        let parts: Vec<Option<Vec<Line>>> = (plan.parts.iter().zip(lines))
            .map(|(part, line)| {
                let ground = Ground {
                    lines: &|_| Ok(1),
                    spec: Vec::new(),
                    architecture: Vec::new(),
                };
                let answer = format!("{} | {line}", part[0]);
                (line != "-").then(|| read_part(part, &ground, &answer, false).expect("lines"))
            })
            .collect();
        let judged = Judged::new(&plan, &parts).expect("groups");
        (inventory, plan, judged)
    }

    /// The inventory that `answer` to the last call makes, `None` for a failed
    /// one.
    fn ended(lines: [&str; 3], answer: Option<&str>) -> Inventory {
        let (inventory, plan, judged) = judged(lines);
        let twins = answer.map(|answer| {
            let open = judged.open();
            read_join(&plan, &open, answer).expect("twins")
        });
        let calls = vec![call(&place(), &party("child-judge"), Duty::Sort, 1).expect("call")];
        let sorted = Inventory {
            sorting: judged.sorted(calls, twins.as_deref()),
            ..inventory
        };
        write(&sorted).expect("a whole record");
        sorted
    }

    fn heads(groups: &[&Group]) -> Vec<String> {
        let ids = |it: &&Group| {
            let ids: Vec<&str> = it.claims.iter().map(ClaimId::as_str).collect();
            ids.join("+")
        };
        groups.iter().map(ids).collect()
    }

    const KEEP: &str = "KEEP | harm | x";
    const FILE: &str = "FILE | older | x";
    const DROP: &str = "DISCARD | minor | x";

    /// Item 10: one defect in two parts has one outcome, and what each judge
    /// decided stays on record.
    #[test]
    fn the_last_call_joins_one_defect_across_parts() {
        let sorted = ended([FILE, KEEP, "-"], Some("B002 | SAME | B001 | one lock"));
        let routed = sorted.routed().expect("routed");
        assert_eq!(heads(&routed.kept), ["B002+B001", "B003"]);
        assert_eq!((routed.file.len(), routed.held.len()), (0, 0));
        let Sorting::Ended { same, .. } = &sorted.sorting else {
            panic!("not ended");
        };
        assert_eq!((&same[0].claim, &same[0].of), (&id(1), &id(2)));
        assert_eq!(same[0].why, "one lock");
        assert!(matches!(
            same[0].was,
            Some(Outcome::Decided {
                decision: Decision::FileOlder,
                ..
            })
        ));

        // An undecided claim holds one that was to be filed.
        let undecided = ended([FILE, DROP, "-"], Some("B003 | SAME | B001 | one lock"));
        let routed = undecided.routed().expect("routed");
        assert_eq!(heads(&routed.kept), ["B003+B001"]);
        assert_eq!(heads(&routed.discarded), ["B002"]);
        // Two to be filed are one filing.
        let filed = ended([FILE, FILE, DROP], Some("B002 | SAME | B001 | one lock"));
        assert_eq!(heads(&filed.routed().expect("routed").file), ["B001+B002"]);
        assert_eq!(filed.needs_discussion(), Ok(false));
        let apart = ended([KEEP, FILE, DROP], Some("none"));
        assert_eq!(heads(&apart.routed().expect("routed").file), ["B002"]);
    }

    /// Two claims of one part stay apart, also when each is called the same as a
    /// third one, whichever of them is named.
    #[test]
    fn the_last_call_joins_no_two_claims_of_one_part() {
        let (inventory, mut plan, judged) = judged([KEEP, FILE, FILE]);
        plan.parts = vec![vec![id(1), id(2)], vec![id(3)]];
        let open = judged.open();
        for answer in [
            "B001 | SAME | B002 | x",
            "B001 | SAME | B003 | x\nB002 | SAME | B003 | x",
            "B003 | SAME | B001 | x\nB002 | SAME | B001 | x",
        ] {
            let told = read_join(&plan, &open, answer).expect_err(answer);
            assert!(told.to_string().contains("kept them apart"), "{told}");
        }
        let one = "B003 | SAME | B002 | x";
        assert!(read_join(&plan, &open, one).is_ok_and(|twins| twins.len() == 1));
        // #10722: text around the lines costs no call, and decides nothing.
        let around = format!("<!-- no markers -->\n{one}\n\nI ran no tests.");
        assert!(read_join(&plan, &open, &around).is_ok_and(|twins| twins.len() == 1));
        let none = "No two of them are one defect:\nnone";
        assert!(read_join(&plan, &open, none).is_ok_and(|twins| twins.is_empty()));
        for odd in [
            "No two of them are one defect.".to_owned(),
            "none\nB003 may be the SAME as B002.".to_owned(),
            format!("none\n{one}"),
            format!("{one}\nB001 | SAME | B003"),
            format!("B001 | SAME | B003 | x\nand\n{one}"),
        ] {
            assert!(read_join(&plan, &open, &odd).is_err(), "{odd}");
        }
        let brief = &join_files(&inventory, (&plan, &open), &MATERIAL, None)[0].1;
        assert!(brief.contains("- B001, B002\n- B003\n"), "{brief}");
    }

    /// Acceptance 12: when the last call fails, nothing that may be a kept defect
    /// is filed.
    #[test]
    fn a_failed_last_call_holds_back_what_may_be_one_defect() {
        let sorted = ended([KEEP, FILE, "-"], None);
        let routed = sorted.routed().expect("routed");
        assert_eq!(heads(&routed.kept), ["B001", "B003"]);
        assert_eq!(heads(&routed.held), ["B002"]);
        assert_eq!(routed.file.len(), 0);
        let both = ended([FILE, FILE, DROP], None);
        let routed = both.routed().expect("routed");
        assert_eq!(heads(&routed.file), ["B001", "B002"]);
        assert_eq!(routed.held.len(), 0);
        let one = to_file(&both, None).expect("filings");
        assert_eq!(one.len(), 1, "they may be one defect");
        for word in ["Situation: x", "Situation: y", "one defect or several"] {
            assert!(one[0].older.claim.texts.join("\n").contains(word), "{word}");
        }
        let apart = ended([FILE, FILE, DROP], Some("none"));
        assert_eq!(to_file(&apart, None).map(|all| all.len()), Ok(2));
    }

    /// What may be one defect with a claim held back waits with it.
    #[test]
    fn what_may_be_one_with_a_held_claim_waits_too() {
        let mut sorted = ended([KEEP, FILE, FILE], None);
        let Sorting::Ended { maybe_same, .. } = &mut sorted.sorting else {
            panic!("not ended");
        };
        // The first and the last are of one part.
        maybe_same.retain(|pair| *pair != (id(1), id(3)));
        let routed = sorted.routed().expect("routed");
        assert_eq!(heads(&routed.held), ["B002", "B003"]);
        assert_eq!(to_file(&sorted, None), Ok(Vec::new()));
        let ids = |released: &[&ClaimRef]| {
            let all = to_file(&sorted, Some(released)).expect("filings");
            let ids: Vec<String> = all.into_iter().map(|it| it.older.claim.id).collect();
            ids
        };
        assert_eq!(ids(&[]), ["B003"], "the second one was the kept defect");
        let released = ClaimRef {
            place: place(),
            claim: id(2),
        };
        assert_eq!(ids(&[&released]), ["B002"], "one issue for both");
    }

    /// `proposals`, each decided as `decisions` say.
    fn decided(proposals: Vec<Proposal<'_>>, decisions: &[Decision]) -> Inventory {
        let mut inventory = collect(proposals);
        let groups = (1..).zip(decisions).map(|(number, decision)| Group {
            claims: vec![id(number)],
            outcome: Outcome::Decided {
                decision: *decision,
                fact: "x".to_owned(),
            },
        });
        inventory.sorting = Sorting::Ended {
            calls: vec![call(&place(), &party("child-judge"), Duty::Sort, 1).expect("call")],
            groups: groups.collect(),
            maybe_same: Vec::new(),
            same: Vec::new(),
        };
        inventory
    }

    /// The one issue of `texts`, all to be filed, when the last call failed.
    fn one_filing(texts: &[String], fact: &str) -> Vec<String> {
        let places: Vec<String> = (0..texts.len())
            .map(|it| format!("src/f{it}.rs:1"))
            .collect();
        let proposals = (1..).zip(places.iter().zip(texts));
        let proposals = proposals.map(|(number, (at, text))| proposal("a", number, at, text));
        let mut all = decided(proposals.collect(), &vec![Decision::FileOlder; texts.len()]);
        let Sorting::Ended {
            maybe_same, groups, ..
        } = &mut all.sorting
        else {
            panic!("not ended");
        };
        maybe_same.extend((2..=texts.len()).map(|other| (id(1), id(other))));
        for group in groups {
            group.outcome = Outcome::Decided {
                decision: Decision::FileOlder,
                fact: fact.to_owned(),
            };
        }
        let mut filed = to_file(&all, None).expect("filings");
        assert_eq!(filed.len(), 1);
        let older = filed.remove(0).older;
        let lines = older.line.lines().map(|line| format!("`{line}`"));
        older.claim.texts.into_iter().chain(lines).collect()
    }

    /// One issue fits the forge with all its reports and lines, however many,
    /// and says that they are cut.
    #[test]
    fn a_filing_fits_an_issue() {
        for (count, text) in [(2, "é".repeat(17_000)), (100, "x".repeat(460))] {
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
            let inventory = decided(vec![one], &[Decision::FileOlder]);
            let filed = to_file(&inventory, None).expect("filings");
            assert_eq!(filed[0].private, kept);
        }
    }

    /// Contract 26: what is about security goes to no forge.
    #[test]
    fn a_claim_about_security_is_marked_private() {
        let private = |finder: &str, text: &str| {
            let one = vec![proposal(finder, 1, "src/a.rs:1", text)];
            let inventory = decided(one, &[Decision::FileOlder]);
            to_file(&inventory, None).expect("filings")[0].private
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

    /// What the judge said of a claim counts for its issue as it does for the record:
    /// also of one that it joined to another, and of what it had decided before.
    #[test]
    fn every_word_of_the_judge_counts_for_an_issue() {
        const TOLD: &str = "an attacker gets in";
        let decided_as = |fact: &str| Outcome::Decided {
            decision: Decision::FileOlder,
            fact: fact.to_owned(),
        };
        for (why, was, private) in [
            ("one place", "x", false),
            (TOLD, "x", true),
            ("one place", TOLD, true),
        ] {
            let both = (1..=2).map(|it| proposal("a", it, "src/a.rs:1", "Situation: x"));
            let mut inventory = decided(both.collect(), &[Decision::FileOlder]);
            let Sorting::Ended { groups, same, .. } = &mut inventory.sorting else {
                panic!("not ended");
            };
            groups[0].claims = vec![id(1), id(2)];
            same.push(Same {
                claim: id(2),
                of: id(1),
                why: why.to_owned(),
                was: Some(decided_as(was)),
            });
            let filed = to_file(&inventory, None).expect("filings");
            assert_eq!(filed.len(), 1);
            assert_eq!(filed[0].private, private, "{why} {was}");
        }
    }

    /// Item 9: what an earlier round or check raised is linked, not judged again.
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
            &[Decision::DiscardMinor, Decision::KeepHarm],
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
        assert_eq!(only.needs_discussion(), Ok(false), "no judge is needed");
        let mixed = collected(vec![again(), raised(2, "src/b.rs:1", "It is lost.")]);
        assert_eq!(mixed.claims.len(), 1);
        assert_eq!(mixed.sorting, Sorting::Pending);
        assert_eq!(mixed.known[0].claim.place, place());
        assert_eq!(
            mixed.known[0].claim.claim,
            id(2),
            "the kept one, which is due again"
        );
        assert_eq!(mixed.known[0].from.number, 1);
        write(&mixed).expect("a whole record");
        let mut undecided = first.clone();
        let Sorting::Ended { groups, .. } = &mut undecided.sorting else {
            panic!("not ended");
        };
        groups[0].outcome = Outcome::Unfiltered;
        let of = (&check, &first.revisions[..]);
        let also = Inventory::collect(
            of,
            vec![search.clone()],
            Vec::new(),
            vec![again()],
            &[undecided],
        );
        assert_eq!(also.expect("claims").known[0].claim.claim, id(2));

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
        assert!(refused(pending).contains("not sorted yet"));
        let mut foreign = first.clone();
        foreign.place.unit = Unit::Child {
            step: "8".to_owned(),
        };
        assert!(refused(foreign).contains("no part of"));
    }

    #[test]
    fn the_last_call_compares_only_what_was_taken_up_in_several_parts() {
        let (inventory, plan, one) = judged([KEEP, DROP, DROP]);
        assert!(one.open().is_empty(), "one part has all that is left");
        assert!(plan.parts.len() == 3 && inventory.claims.len() == 3);
        let (inventory, plan, two) = judged([KEEP, DROP, FILE]);
        let open = two.open();
        assert_eq!(heads(&open), ["B001", "B003"]);
        let brief = &join_files(&inventory, (&plan, &open), &MATERIAL, None)[0].1;
        assert!(brief.contains("## B001") && brief.contains("## B003"));
        assert!(!brief.contains("B002") && !brief.contains("child-"));
        assert!(!brief.contains("KEEP") && !brief.contains("FILE"));
        for (answer, why) in [
            ("", "no `SAME` line"),
            ("B001 | SAME | B001 | x", "itself the SAME"),
            ("B001 | SAME | B002 | x", "a claim it was not given"),
            ("B001 | KEEP | harm | x", "line 1 is no"),
            (
                "B001 | SAME | B003 | x\nB001 | SAME | B003 | y",
                "named twice",
            ),
            (
                "B001 | SAME | B003 | x\nB003 | SAME | B001 | y",
                "itself the SAME",
            ),
        ] {
            let told = read_join(&plan, &open, answer).expect_err(answer);
            assert!(told.to_string().contains(why), "{answer}: {told}");
        }
        // One judge saw both and kept them apart.
        let mut plan = plan;
        plan.parts = vec![vec![id(1), id(3)], vec![id(2)]];
        assert!(read_join(&plan, &open, "B001 | SAME | B003 | x").is_err());
    }

    /// No two pieces of a judge's work share a conversation.
    #[test]
    fn each_piece_of_work_has_a_conversation_of_its_own() {
        let judge = party("epic-judge");
        let at = |unit: Unit, round| Place {
            unit,
            round,
            ..place()
        };
        let repairs = |check: &str| Unit::Repairs {
            cycle: 1,
            check: check.to_owned(),
        };
        let names: Vec<String> = [
            (at(Unit::Epic { cycle: 1 }, 1), Duty::Sort, 1),
            (at(Unit::Epic { cycle: 1 }, 1), Duty::Sort, 2),
            (at(Unit::Epic { cycle: 1 }, 1), Duty::Join, 1),
            (at(Unit::Epic { cycle: 1 }, 2), Duty::Sort, 1),
            (at(repairs("F1"), 1), Duty::Sort, 1),
            (at(repairs("f1"), 1), Duty::Sort, 1),
        ]
        .iter()
        .map(|(place, duty, part)| {
            let call = call(place, &judge, *duty, *part).expect("call");
            call.assignment.to_string()
        })
        .collect();
        assert_eq!(names[..4], ["sort-1-1", "sort-1-2", "join-1-1", "sort-2-1"]);
        assert_ne!(names[4], names[5]);
        assert_ne!(names[4], names[0]);
    }
}
