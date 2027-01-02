#[cfg(test)]
mod repair_children_tests {
    use super::super::{
        Beside, Left, Repaired, Searched, Waits, ever_repaired_by, is_entry, keeps_back, kept,
        left, marked, marker, markers, noted, outlived, plan_titles, repaired_before, repaired_by,
        retired, traced, unmerged, waited, withholds,
    };
    use crate::{
        implement_epic::{
            epic_snapshot::{is_shown_before, shown_before},
            fell_short::FellShort,
            forge::Issue,
            going_on::{Condition, Verified},
            grand_review::{Finding, Findings, New, Reference, Repair, Told, operation},
            resolution::Resolution,
            table::{StateTable, Step, StepKind, StepState},
        },
        review_engine::{
            grouping::{Group, Lines},
            left::Cause,
            repairs::Due,
            subject::{Evidence, EvidenceKind, ItemId, Place, Severity, Unit},
        },
    };
    use std::collections::BTreeMap;

    const APP: &str = "acme/app";
    const EPIC: &str = "acme/app#7";

    fn place(cycle: u8, round: u8) -> Place {
        Place {
            subject: EPIC.to_owned(),
            unit: Unit::Epic { cycle },
            round,
        }
    }

    fn finding(at: &Place, number: u32) -> Finding {
        let Unit::Epic { cycle } = at.unit else {
            panic!("no epic")
        };
        let defect = format!("C{cycle}-R{}-B{number:03}", at.round);
        let defect = ItemId::new(&defect).expect("item");
        Finding {
            number,
            first: None,
            severity: Severity::Blocking,
            private: false,
            told: Some(Box::new(Told {
                title: format!("defect {number}"),
                due: Due {
                    cause: Cause::Item(defect.clone()),
                    severity: Severity::Blocking,
                    failure: format!("page {number} is lost"),
                    required: "every page comes".to_owned(),
                    cases: vec!["an empty page".to_owned()],
                    proof: "count them".to_owned(),
                    evidence: Vec::new(),
                },
                repair: Repair::Agreed {
                    text: "read on".to_owned(),
                },
                fell_short: Vec::new(),
            })),
            defect,
        }
    }

    fn findings(at: &Place, findings: Vec<Finding>) -> Findings {
        Findings {
            review: None,
            place: at.clone(),
            project: APP.to_owned(),
            revisions: Vec::new(),
            findings,
        }
    }

    fn names(all: &[&str]) -> Vec<Reference> {
        let one = |it: &&str| format!("{APP} {it}").parse().expect("name");
        all.iter().map(one).collect()
    }

    fn group(findings: Vec<Reference>) -> Group {
        Group {
            number: 1,
            project: APP.to_owned(),
            title: "Read every page".to_owned(),
            findings,
            why: "one loop".to_owned(),
            lines: 90,
            changes: vec![Lines::new("src/a.rs:4-9").expect("lines")],
            needs: Vec::new(),
            joins: None,
            same: None,
        }
    }

    fn step(name: &str, note: &str) -> Step {
        let issue = format!("{APP}#{}", &name[1..]);
        let mut step = Step::new(name, StepKind::Issue, Some(&issue));
        step.note = note.to_owned();
        step
    }

    /// A note is free text, and what its step repairs stays there.
    #[test]
    fn a_new_note_keeps_what_the_step_repairs() {
        let finding: [Reference; 1] = ["a/app C1-R1-F1".parse().expect("a reference")];
        let had = step("b1", &noted("first", &finding));
        for text in ["", "second"] {
            let now = kept(Some(&had), &step("b1", text));
            assert!(
                now.ends_with("repairs C1-R1-F1") && now.starts_with(text),
                "{now}"
            );
            assert_eq!(kept(Some(&had), &step("b1", &now)), now);
        }
        let plain = step("b1", "first; second");
        assert_eq!(kept(Some(&plain), &step("b1", "third")), "third");
        // The finding of that name in another project is another one.
        let mut moved = step("b1", "third");
        moved.issue = Some("b/web#9".to_owned());
        assert_eq!(kept(Some(&had), &moved), "third");
    }

    /// What a step repaired in a lost review is no repair of a later one, and stays told.
    #[test]
    fn a_lost_review_leaves_its_repairs_as_history() {
        let note = noted("repairs the roof", &names(&["C1-R1-F1", "X2-F1"]));
        let had = step("b1", &noted(&note, &names(&["C1-V-F2"])));
        let now = step("b1", &retired(&had.note, 1));
        assert_eq!(
            now.note,
            "repairs the roof ; repaired in review 1 C1-R1-F1 X2-F1 ; repaired in review 1 C1-V-F2"
        );
        assert_eq!(repaired_by(&now), []);
        assert_eq!(ever_repaired_by(&now), repaired_by(&had));
        assert_eq!(repaired_before(&now, 1), repaired_by(&had));
        assert_eq!(repaired_before(&now, 2), []);
        assert_eq!(retired(&now.note, 2), now.note);
        // The epic has the older note until it is told, and the session may shorten it.
        assert_eq!(kept(Some(&had), &now), now.note);
        assert_eq!(kept(Some(&now), &step("b1", "")), &now.note[19..]);
        assert!(is_entry("repaired in review 1 C1-R1-F1"));
        for text in [
            "repaired in review 1 by hand",
            "repaired in review x C1-R1-F1",
        ] {
            assert!(!is_entry(text), "{text}");
        }
        // A mark of one review isn't another's, but shows that the finding isn't private.
        let later = crate::implement_epic::phases::in_review(EPIC, 2);
        let own = names(&["C1-R1-F1"]);
        let body = marker(&later, &own);
        assert_eq!(marked(&body, &later, APP), own);
        assert_eq!(marked(&body, EPIC, APP), []);
        assert_eq!(marked(&marker(EPIC, &own), &later, APP), []);
        assert!(!keeps_back(&body, EPIC, APP, &own));
        assert!(keeps_back(&body, EPIC, APP, &names(&["C1-R1-F2"])));
    }

    /// The next review is handed what the epic shows that no landed step repaired.
    #[test]
    fn what_a_lost_review_showed_is_handed_on() {
        let at = place(1, 1);
        let mut secret = finding(&at, 3);
        secret.private = true;
        secret.told = None;
        let first = findings(&at, vec![finding(&at, 1), finding(&at, 2), secret]);
        let second = Findings {
            review: Some(2),
            ..first.clone()
        };
        let mut landed = step("b1", &retired(&noted("", &names(&["C1-R1-F1"])), 1));
        landed.state = StepState::Done;
        let mut open = step("b2", &retired(&noted("", &names(&["C1-R1-F2"])), 1));
        open.state = StepState::Dropped;
        let table = StateTable::new(vec![landed, open]);
        let records = [first, second];
        let shown = |records: &[Findings], moved: &[(u32, Reference)]| {
            let moved = moved.iter().cloned().collect();
            shown_before(records, &table, &moved).expect("items")
        };
        let all = shown(&records, &[]);
        let ids: Vec<&str> = all.iter().map(|it| it.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "review-1.acme-app-C1-R1-F2",
                "review-2.acme-app-C1-R1-F1",
                "review-2.acme-app-C1-R1-F2"
            ]
        );
        let why = all[0].what.facts().join("\n");
        assert_eq!(why, "page 2 is lost\n\nevery page comes");
        let moved = shown(&records, &[(1, names(&["C1-R1-F2"])[0].clone())]);
        assert_eq!(moved, all[1..]);
        // A later round found it again, and that repair didn't land.
        let later = place(2, 1);
        let mut again = finding(&later, 1);
        again.first = Some(records[0].findings[0].defect.clone());
        let [first, second] = records;
        let found = shown(&[first, findings(&later, vec![again]), second], &[]);
        let ids: Vec<&str> = found.iter().map(|it| it.id.as_str()).collect();
        assert_eq!(
            ids[..2],
            ["review-1.acme-app-C1-R1-F2", "review-1.acme-app-C2-R1-F1"]
        );
        // It became private later, in another project, where nobody has its text.
        let mut secret = finding(&later, 1);
        (secret.private, secret.told) = (true, None);
        secret.first = Some(finding(&at, 2).defect);
        let mut elsewhere = findings(&later, vec![secret]);
        elsewhere.project = "acme/web".to_owned();
        let mut by_code = finding(&at, 2);
        let told = by_code.told.as_mut().expect("told");
        told.due.evidence = vec![Evidence {
            kind: EvidenceKind::Code,
            reference: "src/a.rs:1".to_owned(),
            shows: "it stops".to_owned(),
        }];
        let first = findings(&at, vec![by_code, finding(&at, 3)]);
        let found = shown(&[first, elsewhere], &[]);
        let ids: Vec<&str> = found.iter().map(|it| it.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "kept-private.review-1.acme-app-C1-R1-F2",
                "review-1.acme-app-C1-R1-F3"
            ]
        );
        let facts = found[0].what.facts().join("\n");
        assert!(facts.ends_with("\ncode src/a.rs:1: it stops"), "{facts}");
        assert!(found.iter().all(is_shown_before));
    }

    #[test]
    fn a_step_and_an_issue_name_what_they_repair() {
        let (one, more) = (names(&["C1-R1-F1", "C1-R1-F3"]), names(&["C1-R2-F1"]));
        let note = noted(&noted("repairs the pages", &one), &more);
        assert_eq!(noted(&note, &more), note);
        let all: Vec<Reference> = one.iter().chain(&more).cloned().collect();
        assert_eq!(repaired_by(&step("b1", &note)), all);
        assert_eq!(repaired_by(&step("b1", "repairs the pages")), []);
        let body = format!("a\n{}\nb\n{}", marker(EPIC, &one), marker(EPIC, &more));
        assert_eq!(marked(&body, EPIC, APP), all);
        assert_eq!(marked(&body, "acme/app#8", APP), []);
    }

    #[test]
    fn an_issue_says_what_was_seen_and_where() {
        let at = place(1, 1);
        let (one, two) = (finding(&at, 1), finding(&at, 2));
        let all = names(&["C1-R1-F1", "C1-R1-F2"]);
        let first = group(vec![all[0].clone()]);
        let repaired = |group, it, own| Repaired {
            epic: EPIC,
            waits: Waits::default(),
            outlived: BTreeMap::new(),
            group,
            findings: vec![(it, own)],
        };
        let beside = Beside {
            blocked_by: vec![("acme/app#3".to_owned(), "its cursor".to_owned())],
            related: None,
        };
        let (title, body) = (repaired(&first, all[0].clone(), &one).issue(&beside)).expect("issue");
        assert_eq!(title, "Read every page");
        for text in [
            "Findings to repair: 1\n",
            "## Blocked by\n\nacme/app#3:\n\n> its cursor",
            "### C1-R1-F1, blocking: defect 1",
            "> page 1 is lost",
            "> an empty page",
            "## Where\n\n- `src/a.rs:4-9`",
            "> count them",
        ] {
            assert!(body.contains(text), "{text}: {body}");
        }
        let second = group(vec![all[1].clone()]);
        let more = repaired(&second, all[1].clone(), &two);
        let added = more.added_to(&body, 2).expect("text").expect("room");
        assert!(added.contains("Findings to repair: 2\n") && added.contains("> page 2 is lost"));
        assert_eq!(more.added_to(&added, 2), Ok(Some(added.clone())));
        assert_eq!(more.added_to(&"x".repeat(59_000), 2), Ok(None));
        let table = StateTable::new(vec![step("b3", &noted("", &all))]);
        let issue = Issue {
            reference: "acme/app#3".to_owned(),
            body: added,
            ..Issue::default()
        };
        let read = unmerged(EPIC, &table, &[issue]);
        assert_eq!(
            read[0].changes,
            Some([first.changes, second.changes].concat())
        );
        assert_eq!(unmerged(EPIC, &table, &[])[0].changes, None);
    }

    /// The reason of a check can quote a file by its path on this machine.
    #[test]
    fn an_issue_names_no_path_of_this_machine() {
        let at = place(1, 1);
        let all = names(&["C1-R1-F1"]);
        let own = group(all.clone());
        for path in [
            "/tmp/implement-epic/acme-app-5-20270101T105424Z-7074",
            "/private/tmp/work/implement-epic/loop-acme-app-5",
            "/var/folders/5_/abc/T/implement-epic/trees",
            "/data/scratch/implement-epic/acme-app-5-20270101T105424Z-7074",
            "/home/someone/app",
        ] {
            let mut one = finding(&at, 1);
            let why = format!("It fails in `{path}/steps/b2/a.rs`, line 4, see /tmp/app.sock.");
            (one.told.as_mut().expect("told").fell_short).push(FellShort {
                cycle: 1,
                operation: None,
                why,
                untold: false,
            });
            let repaired = Repaired {
                epic: EPIC,
                waits: Waits::default(),
                outlived: BTreeMap::new(),
                group: &own,
                findings: vec![(all[0].clone(), &one)],
            };
            let (_, body) = repaired.issue(&Beside::default()).expect("issue");
            assert!(!body.contains(path), "{body}");
            for kept in ["steps/b2/a.rs`, line 4", "/tmp/app.sock"] {
                assert!(body.contains(kept), "{kept}: {body}");
            }
        }
    }

    #[test]
    fn a_private_finding_keeps_the_whole_group_silent() {
        let at = place(1, 1);
        let mut secret = finding(&at, 1);
        secret.private = true;
        let own = group(names(&["C1-R1-F1"]));
        let of = |group, finding| Repaired {
            epic: EPIC,
            waits: Waits::default(),
            outlived: BTreeMap::new(),
            group,
            findings: vec![(names(&["C1-R1-F1"]).remove(0), finding)],
        };
        let repaired = of(&own, &secret);
        let beside = Beside {
            related: Some(("acme/app#5".to_owned(), "closed".to_owned())),
            ..Beside::default()
        };
        let (title, body) = repaired.issue(&beside).expect("issue");
        assert!(!body.contains("acme/app#5"), "{body}");
        assert_eq!(title, "Repair C1-R1-F1");
        for word in [
            "pages",
            "page 1",
            "src/a.rs",
            "one loop",
            "read on",
            "count them",
        ] {
            assert!(!body.contains(word), "{word}: {body}");
        }
        let files = repaired.kept_back();
        assert_eq!(files[0].0, "private-C1-R1-F1.md");
        let kept = &files[0].1;
        for word in ["count them", "src/a.rs:4-9", "one loop"] {
            assert!(kept.contains(word), "{word}: {kept}");
        }
        assert!(kept.contains("page 1 is lost") && kept.contains("read on"));
        let mut bare = own.clone();
        bare.changes.clear();
        let kept = &of(&bare, &secret).kept_back()[0].1;
        assert!(kept.contains("aren't on this machine"), "{kept}");
        let mut elsewhere = secret.clone();
        elsewhere.told = None;
        assert_eq!(of(&own, &elsewhere).kept_back(), []);
        let plain = finding(&at, 1);
        assert_eq!(of(&own, &plain).kept_back(), []);
        let mut told = own.clone();
        "It lets anyone exploit the token check".clone_into(&mut told.why);
        assert!(
            of(&told, &plain).is_private(),
            "the driver's words are judged too"
        );

        // Its issue alone tells so on another machine, as does one that doesn't show it.
        let all = names(&["C1-R1-F1"]);
        let (_, open) = of(&own, &plain).issue(&Beside::default()).expect("issue");
        let quoting = format!("> Kept private.\n\n{open}");
        for (text, private) in [(&body, true), (&open, false), (&quoting, false)] {
            assert_eq!(keeps_back(text, EPIC, "acme/app", &all), private, "{text}");
        }
        assert!(keeps_back(&open, EPIC, "acme/app", &names(&["C1-R1-F2"])));
        assert!(keeps_back(&open, "acme/app#9", "acme/app", &all));
        assert!(withholds(&body, &all[0]));
        assert!(!withholds(&open, &all[0]));
        assert!(!withholds(&body, &names(&["C1-R1-F2"])[0]));
    }

    #[test]
    fn long_findings_are_cut_to_one_issue() {
        let at = place(1, 1);
        let mut long = finding(&at, 1);
        if let Some(told) = &mut long.told {
            told.due.failure = "a long word ".repeat(9_000);
        }
        let own = group(names(&["C1-R1-F1"]));
        let repaired = Repaired {
            epic: EPIC,
            waits: Waits::default(),
            outlived: BTreeMap::new(),
            group: &own,
            findings: vec![(own.findings[0].clone(), &long)],
        };
        let (_, body) = repaired.issue(&Beside::default()).expect("issue");
        assert!(
            body.len() < 60_000 && body.contains("cut to fit"),
            "{}",
            body.len()
        );
        assert_eq!(marked(&body, EPIC, APP), own.findings);
    }

    #[test]
    fn what_is_left_knows_a_defect_that_came_back() {
        let (one, two, other) = (place(1, 1), place(1, 2), place(2, 1));
        let back = |at: &Place| {
            let mut it = finding(at, 1);
            it.first = Some(finding(&place(1, 1), 1).defect);
            it
        };
        let mut open = finding(&two, 2);
        if let Some(told) = &mut open.told {
            told.repair = Repair::Open {
                why: "nothing helps".to_owned(),
            };
        }
        let mut untold = finding(&two, 3);
        (untold.private, untold.told) = (true, None);
        let all = [
            findings(&one, vec![finding(&one, 1)]),
            findings(&two, vec![back(&two), open, untold, finding(&two, 4)]),
            findings(&other, vec![back(&other)]),
        ];
        let none = std::collections::BTreeSet::new();
        let table = StateTable::new(vec![step("b3", &noted("", &names(&["C1-R1-F1"])))]);
        assert_eq!(left(&all, &one, &table, &none, &Searched::default()), []);
        let name = |it: &str| names(&[it]).remove(0);
        let gone = names(&["C1-R1-F1"]).into_iter().collect();
        let empty = StateTable::new(Vec::new());
        let moved = left(&all, &two, &empty, &gone, &Searched::default());
        assert_eq!(moved[0], Left::Moved(name("C1-R2-F1")), "the same defect");
        let second = left(&all, &two, &table, &none, &Searched::default());
        assert_eq!(
            second,
            [
                Left::Again(name("C1-R2-F1"), &all[1].findings[0], "b3".to_owned()),
                Left::Open(name("C1-R2-F2")),
                Left::Untold(name("C1-R2-F3")),
                Left::Group(name("C1-R2-F4"), &all[1].findings[3]),
            ]
        );
        let check = |step: &str, done| Verified {
            place: two.clone(),
            revisions: Vec::new(),
            repairs: Vec::new(),
            conditions: vec![Condition {
                finding: name("C1-R1-F1"),
                step: step.to_owned(),
                done,
                why: "a\n test".to_owned(),
            }],
            new: New::default(),
            left: Vec::new(),
            noted: Vec::new(),
        };
        let first = |all: &[Findings], checks: &[Verified]| {
            let none = Resolution::new(EPIC);
            traced(&all[..1], &table, checks, &none)
                .expect("traced")
                .swap_remove(0)
        };
        let failed = first(&all, &[check("b3", true), check("b3", false)]);
        assert!(
            failed.ends_with("; checked: it doesn't hold: a test"),
            "{failed}"
        );
        assert!(first(&all, &[]).ends_with("; not checked"));
        let mut hidden = all.to_vec();
        hidden[0].findings[0].private = true;
        let title = &all[0].findings[0].told.as_ref().expect("told").title;
        let line = first(&hidden, &[check("b3", false)]);
        assert!(failed.contains(title.as_str()) && !line.contains(title.as_str()));
        assert!(line.contains(" (private): b3, "), "{line}");
        assert!(line.ends_with("; checked: it doesn't hold"), "{line}");
        let second = traced(&all[1..2], &table, &[], &Resolution::new(EPIC)).expect("traced");
        assert!(second[0].ends_with(": no repair"), "{second:?}");
        // A new cycle reads what the repair made of the code.
        let third = left(&all, &other, &table, &none, &Searched::default());
        assert_eq!(third, [Left::Group(name("C2-R1-F1"), &all[2].findings[0])]);
        // Unless it is what the check left, which the new cycle repairs already.
        let mut check = one;
        check.unit = Unit::Repairs {
            cycle: 1,
            check: "repairs".to_owned(),
        };
        let mut all = all.to_vec();
        all.push(findings(&check, vec![all[0].findings[0].clone()]));
        let failed = left(&all, &check, &table, &none, &Searched::default());
        assert_eq!(failed, [Left::Group(name("C1-V-F1"), &all[3].findings[0])]);
        let table = StateTable::new(vec![step("b5", &noted("", &names(&["C1-V-F1"])))]);
        let again = Left::Again(name("C2-R1-F1"), &all[2].findings[0], "b5".to_owned());
        assert_eq!(
            left(&all, &other, &table, &none, &Searched::default()),
            [again]
        );
    }

    /// What the check of cycle 1 left, and the same defect in the second cycle's round.
    fn found_again() -> [Findings; 2] {
        let (one, two) = (place(1, 1), place(2, 1));
        let was = finding(&one, 1);
        let mut check = one;
        check.unit = Unit::Repairs {
            cycle: 1,
            check: "repairs".to_owned(),
        };
        let mut again = finding(&two, 1);
        again.first = Some(was.defect.clone());
        [findings(&check, vec![was]), findings(&two, vec![again])]
    }

    /// #10687: only a repair that the code of the round lacks is still coming.
    #[test]
    fn a_repair_in_the_code_that_was_read_did_not_hold() {
        use StepState::{Doing, Done, Dropped, Merged, Review, Todo};
        let all = found_again();
        let at = all[1].place.clone();
        let searched: Searched = [(1, "acme/app!1".to_owned()), (2, "acme/app!9".to_owned())]
            .into_iter()
            .collect();
        let moved = std::collections::BTreeSet::new();
        // The step of the repair, in this state with these PRs, and other steps beside it.
        let is_coming = |state, prs: &[&str], note: &str, others: Vec<Step>| {
            let note = format!("{}{note}", noted("", &names(&["C1-V-F1"])));
            let mut own = step("b5", &note);
            own.state = state;
            own.mr = prs.iter().map(|it| (*it).to_owned()).collect();
            let table = StateTable::new([vec![own], others].concat());
            match &left(&all, &at, &table, &moved, &searched)[..] {
                [Left::Again(_, _, step)] if step == "b5" => true,
                [Left::Group(_, _)] => false,
                other => panic!("{other:?}"),
            }
        };
        let with = |name: &str, state, pr: &str| {
            let mut it = step(name, "");
            (it.state, it.mr) = (state, vec![pr.to_owned()]);
            it
        };
        for state in [Todo, Doing, Review] {
            assert!(is_coming(state, &[], "", Vec::new()), "{state:?}");
        }
        assert!(is_coming(Review, &["acme/app!9"], "", Vec::new()));
        for state in [Merged, Done] {
            for (prs, coming) in [
                (&["acme/app!9"][..], false),
                (&["acme/app!1"], false),
                (&["acme/app!12"], true),
                (&["acme/app!9", "acme/app!12"], true),
            ] {
                assert_eq!(is_coming(state, prs, "", Vec::new()), coming, "{prs:?}");
            }
        }
        assert!(!is_coming(Dropped, &["acme/app!12"], "", Vec::new()));
        assert!(!is_coming(Done, &[], "", Vec::new()), "nothing was changed");
        // The work of another step counts by its PR, and a PR from elsewhere doesn't.
        let by = " ; already done by acme/app!";
        for (pr, coming) in [("9", false), ("12", true), ("77", false)] {
            let others =
                ["9", "12"].map(|it| with(&format!("b{it}"), Done, &format!("acme/app!{it}")));
            let note = format!("{by}{pr}");
            assert_eq!(is_coming(Done, &[], &note, others.to_vec()), coming, "{pr}");
        }
        // The rest of the issue is a step of its own.
        let mut rest = step("b5", "");
        "b5-rest".clone_into(&mut rest.name);
        assert!(is_coming(Done, &["acme/app!9"], "", vec![rest]));
    }

    #[test]
    fn a_child_names_the_repair_that_did_not_hold() {
        let all = found_again();
        let note = noted("", &names(&["C1-V-F1"]));
        let mut old = step("b5", &note);
        (old.state, old.mr) = (
            StepState::Done,
            vec!["acme/app!9".to_owned(), "acme/hidden!3".to_owned()],
        );
        let mut by = step("b6", &format!("{note} ; already done by acme/app!7"));
        by.state = StepState::Done;
        let mut dropped = step("b7", &note);
        dropped.state = StepState::Dropped;
        let table = StateTable::new(vec![dropped, by, old]);
        let name = names(&["C2-R1-F1"]).remove(0);
        let told = outlived(&all, &name, &table);
        assert_eq!(
            told,
            ["acme/app#5, by acme/app!9", "acme/app#6, by acme/app!7"]
        );
        let first = names(&["C1-V-F1"]).remove(0);
        assert!(
            outlived(&all, &first, &table).is_empty(),
            "none came before"
        );
        let own = group(vec![name.clone()]);
        for private in [false, true] {
            let mut finding = all[1].findings[0].clone();
            finding.private = private;
            let repaired = Repaired {
                epic: EPIC,
                group: &own,
                findings: vec![(name.clone(), &finding)],
                outlived: [(name.clone(), told.clone())].into(),
                waits: Waits::default(),
            };
            let (title, body) = repaired.issue(&Beside::default()).expect("issue");
            let public = format!("{title}\n{body}\n{}", repaired.comment().expect("comment"));
            let kept = repaired.kept_back();
            let kept: String = kept.into_iter().map(|it| it.1).collect();
            for one in &told {
                assert_eq!(public.contains(one), !private, "{public}");
                assert_eq!(kept.contains(one), private, "{kept}");
            }
        }
    }

    #[test]
    fn an_operation_of_the_resolution_counts_on_no_repair_of_another() {
        let defect = finding(&place(1, 1), 1);
        let of = |number| findings(&operation(EPIC, number), vec![defect.clone()]);
        let all = [of(1), of(2)];
        let table = StateTable::new(vec![step("b3", &noted("", &names(&["X1-F1"])))]);
        let none = std::collections::BTreeSet::new();
        assert_eq!(
            left(&all, &all[0].place, &table, &none, &Searched::default()),
            []
        );
        let second = left(&all, &all[1].place, &table, &none, &Searched::default());
        let name = names(&["X2-F1"]).remove(0);
        assert_eq!(second, [Left::Group(name, &all[1].findings[0])]);
    }

    #[test]
    fn an_issue_tells_the_order_by_digests_alone() {
        let at = place(1, 1);
        let one = finding(&at, 1);
        let own = group(names(&["C1-R1-F1"]));
        let repaired = Repaired {
            epic: EPIC,
            group: &own,
            findings: vec![(own.findings[0].clone(), &one)],
            outlived: BTreeMap::new(),
            waits: Waits {
                blocked_by: vec!["acme/hidden#4".to_owned()],
                merge_after: vec!["acme/app#5".to_owned()],
            },
        };
        let (_, body) = repaired.issue(&Beside::default()).expect("issue");
        assert!(!body.contains("hidden"), "{body}");
        let read = Waits::read(&body);
        assert_eq!(read.blocked_by, [waited(EPIC, "acme/hidden#4")]);
        assert_eq!(read.merge_after, [waited(EPIC, "acme/app#5")]);
        assert_eq!(markers(&body, EPIC, APP), [own.findings]);
    }

    #[test]
    fn a_plan_read_elsewhere_names_no_repair() {
        let mut repair = step("b3", &noted("", &names(&["C1-R1-F1"])));
        let table = StateTable::new(vec![repair.clone(), step("s1", "-")]);
        assert_eq!(plan_titles(EPIC, &table).len(), 0);
        assert_eq!(plan_titles("acme&7", &table).len(), 1, "a group's epic");
        let titles = plan_titles("acme/web#7", &table);
        assert_eq!(titles.values().collect::<Vec<_>>(), ["Repair C1-R1-F1"]);
        repair.issue = Some("acme/web#3".to_owned());
        let table = StateTable::new(vec![repair, step("s1", "-")]);
        assert_eq!(plan_titles("acme&7", &table).len(), 1);
    }
}
