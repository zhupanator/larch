#[cfg(test)]
mod repair_children_tests {
    use super::super::{
        Beside, Left, Repaired, Waits, keeps_back, kept, left, marked, marker, markers, noted,
        plan_titles, repaired_by, traced, unmerged, waited,
    };
    use crate::{
        implement_epic::{
            forge::Issue,
            going_on::{Condition, Verified},
            grand_review::{Finding, Findings, New, Reference, Repair, Told, operation},
            resolution::Resolution,
            table::{StateTable, Step, StepKind},
        },
        review_engine::{
            grouping::{Group, Lines},
            left::Cause,
            repairs::Due,
            subject::{ItemId, Place, Severity, Unit},
        },
    };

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

    #[test]
    fn a_private_finding_keeps_the_whole_group_silent() {
        let at = place(1, 1);
        let mut secret = finding(&at, 1);
        secret.private = true;
        let own = group(names(&["C1-R1-F1"]));
        let of = |group, finding| Repaired {
            epic: EPIC,
            waits: Waits::default(),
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
        assert_eq!(left(&all, &one, &table, &none), []);
        let name = |it: &str| names(&[it]).remove(0);
        let gone = names(&["C1-R1-F1"]).into_iter().collect();
        let empty = StateTable::new(Vec::new());
        let moved = left(&all, &two, &empty, &gone);
        assert_eq!(moved[0], Left::Moved(name("C1-R2-F1")), "the same defect");
        let second = left(&all, &two, &table, &none);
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
        let third = left(&all, &other, &table, &none);
        assert_eq!(third, [Left::Group(name("C2-R1-F1"), &all[2].findings[0])]);
        // Unless it is what the check left, which the new cycle repairs already.
        let mut check = one;
        check.unit = Unit::Repairs {
            cycle: 1,
            check: "repairs".to_owned(),
        };
        let mut all = all.to_vec();
        all.push(findings(&check, vec![all[0].findings[0].clone()]));
        let failed = left(&all, &check, &table, &none);
        assert_eq!(failed, [Left::Group(name("C1-V-F1"), &all[3].findings[0])]);
        let table = StateTable::new(vec![step("b5", &noted("", &names(&["C1-V-F1"])))]);
        let again = Left::Again(name("C2-R1-F1"), &all[2].findings[0], "b5".to_owned());
        assert_eq!(left(&all, &other, &table, &none), [again]);
    }

    #[test]
    fn an_operation_of_the_resolution_counts_on_no_repair_of_another() {
        let defect = finding(&place(1, 1), 1);
        let of = |number| findings(&operation(EPIC, number), vec![defect.clone()]);
        let all = [of(1), of(2)];
        let table = StateTable::new(vec![step("b3", &noted("", &names(&["X1-F1"])))]);
        let none = std::collections::BTreeSet::new();
        assert_eq!(left(&all, &all[0].place, &table, &none), []);
        let second = left(&all, &all[1].place, &table, &none);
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
