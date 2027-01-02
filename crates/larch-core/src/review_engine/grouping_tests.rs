//! The driver's groups of confirmed findings (#9566).
#[cfg(test)]
mod groups_tests {
    use std::fmt::Write as _;

    use super::super::{
        grouping::{Child, Grouping, Lines, On, Ungrouped, order},
        left::Cause,
        localizing::Audience,
        record::{read, write},
        repairs::Due,
        subject::{Evidence, EvidenceKind, ItemId, Place, Severity, Unit},
    };
    use crate::implement_epic::{
        grand_review::{Finding, Reference, Told},
        panel_answer::{CLOSE, OPEN},
    };

    const APP: &str = "acme/app";
    const WEB: &str = "acme/web";

    fn place() -> Place {
        Place {
            subject: "acme/app#7".to_owned(),
            unit: Unit::Epic { cycle: 1 },
            round: 1,
        }
    }

    fn finding(number: u32, severity: Severity) -> Finding {
        let defect = ItemId::new(&format!("C1-R1-B{number:03}")).expect("item");
        Finding {
            number,
            first: None,
            severity,
            private: false,
            told: Some(Box::new(Told {
                title: format!("defect {number}"),
                due: Due {
                    cause: Cause::Item(defect.clone()),
                    severity,
                    failure: format!("failure {number}"),
                    required: format!("result {number}"),
                    cases: vec!["an empty page".to_owned()],
                    proof: "count them".to_owned(),
                    evidence: vec![Evidence {
                        kind: EvidenceKind::Code,
                        reference: "src/a.rs:1".to_owned(),
                        shows: "it stops".to_owned(),
                    }],
                },
                repair: format!("repair {number}"),
                fell_short: Vec::new(),
            })),
            defect,
        }
    }

    fn name(project: &str, number: u32) -> Reference {
        format!("{project} C1-R1-F{number}").parse().expect("name")
    }

    /// Eight findings in the first project, the first one critical, and four in the
    /// second.
    fn twelve() -> Vec<(Reference, Finding)> {
        let of = |project: &str, count: u32| {
            let project = project.to_owned();
            (1..=count).map(move |number| {
                let critical = project == APP && number == 1;
                let severity = if critical {
                    Severity::Critical
                } else {
                    Severity::Blocking
                };
                (name(&project, number), finding(number, severity))
            })
        };
        of(APP, 8).chain(of(WEB, 4)).collect()
    }

    struct Asked {
        findings: Vec<(Reference, Finding)>,
        children: Vec<Child>,
        full: bool,
    }

    impl Asked {
        fn new() -> Self {
            Self {
                findings: twelve(),
                children: Vec::new(),
                full: false,
            }
        }

        fn answered(&self, groups: &str) -> Result<Grouping, String> {
            let place = place();
            let projects = [APP.to_owned(), WEB.to_owned()];
            let asked = Ungrouped {
                place: &place,
                audience: Audience {
                    projects: &projects,
                    closed: &["acme/app#4".to_owned()],
                },
                findings: (self.findings.iter())
                    .map(|(it, own)| (it.clone(), own))
                    .collect(),
                children: &self.children,
                full: self.full,
            };
            let request = asked.request().expect("section").expect("request");
            for (reference, _) in &self.findings {
                assert!(request.text.contains(&format!("## {reference}. ")));
            }
            assert_eq!(request.text.contains("takes no more children"), self.full);
            let first = request.text.lines().next().expect("binding");
            let answer = format!("{OPEN}\n{first}\n{groups}\n{CLOSE}");
            asked.take(&request, &answer).map_err(|it| it.to_string())
        }
    }

    /// One heading of an answer: its place, findings and further lines.
    fn group(heading: &str, finds: &[u32], more: &[&str]) -> String {
        let mut text = format!("## {heading}\ntitle: repair it\nwhy: one cause\nlines: 100\n");
        for number in finds {
            let _ = writeln!(text, "finds: C1-R1-F{number}");
        }
        for line in more {
            let _ = writeln!(text, "{line}");
        }
        text
    }

    fn child(step: &str, project: &str, changes: Option<&str>) -> Child {
        Child {
            step: step.to_owned(),
            project: project.to_owned(),
            title: "an earlier one".to_owned(),
            findings: vec![format!("{project} C1-R1-F9").parse().expect("name")],
            changes: changes.map(|it| vec![Lines::new(it).expect("lines")]),
            started: false,
        }
    }

    /// Acceptance 1 of #9566, and the order of behavior 3.
    #[test]
    fn twelve_findings_of_two_projects_become_a_few_ordered_children() {
        let mut asked = Asked::new();
        asked.children = vec![
            child("b20", WEB, Some("web/a.ts:200")),
            child("b21", WEB, None),
            child("b22", APP, Some("src/other.rs")),
        ];
        let all = [
            group("1 in acme/app", &[1], &["changes: src/a.rs:1-20"]),
            group("2 in acme/app", &[2, 3, 4, 5], &["changes: src/a.rs:10-30"]),
            group(
                "3 in acme/app",
                &[6, 7, 8],
                &["changes: src/a.rs:15-40", "needs: 1: its reader"],
            ),
            group(
                "4 in acme/web",
                &[1, 2, 3, 4],
                &[
                    "changes: src/a.rs",
                    "changes: web/a.ts:1-9",
                    "needs: 3: the format",
                ],
            ),
        ];
        let grouping = asked.answered(&all.concat()).expect("groups");
        let text = write(&grouping).expect("text");
        let again = read::<Grouping>("groups", Some(&text), &place()).expect("read");
        assert_eq!(again.as_ref(), Some(&grouping));
        let ordered = order(&grouping.groups, &asked.children).expect("no circle");
        let shown: Vec<_> = (ordered.iter())
            .map(|it| {
                (
                    it.group.number,
                    it.blocked_by.clone(),
                    it.merge_after.clone(),
                )
            })
            .collect();
        let step = |name: &str| On::Step(name.to_owned());
        assert_eq!(
            shown,
            [
                (1, vec![], vec![]),
                (2, vec![], vec![On::Group(1)]),
                (3, vec![On::Group(1)], vec![On::Group(2)]),
                (4, vec![On::Group(3)], vec![step("b21")]),
            ]
        );
    }

    /// Acceptance 2 of #9566: what no judgment makes right is refused, and all of it
    /// is told at once.
    #[test]
    fn groups_that_lose_a_finding_or_break_a_limit_are_refused() {
        let asked = Asked::new();
        let changes = "changes: src/a.rs";
        let web = group("9 in acme/web", &[1, 2, 3, 4], &["changes: w.ts"]);
        let one = group("1 in acme/app", &[1], &[changes]);
        let rest = |more: &[&str]| group("2 in acme/app", &[2, 3, 4, 5, 6, 7, 8], more);
        let good = [one.clone(), rest(&[changes]), web.clone()].concat();
        assert!(asked.answered(&good).is_ok());
        for (groups, why) in [
            (
                vec![one.clone(), web.clone()],
                "acme/app C1-R1-F2 is in no group",
            ),
            (
                vec![good.clone(), group("3 in acme/app", &[2], &[changes])],
                "more than one group",
            ),
            (
                vec![good.clone(), group("3 in acme/app", &[12], &[changes])],
                "no finding to group",
            ),
            (
                vec![good, group("3 in acme/app", &[], &[changes])],
                "repairs no finding",
            ),
            (
                vec![
                    group("1 in acme/app", &[1, 2, 3, 4, 5, 6, 7, 8], &[changes]),
                    web.clone(),
                ],
                "repaired alone",
            ),
            (
                vec![
                    one.clone(),
                    rest(&[changes, "needs: 2: itself"]),
                    web.clone(),
                ],
                "needs itself",
            ),
            (
                vec![one.clone(), rest(&[changes, "needs: 1"]), web.clone()],
                "reason of a `needs:` line",
            ),
            (
                vec![one.clone(), rest(&[changes, "needs: b7: x"]), web.clone()],
                "isn't there",
            ),
            (
                vec![one.clone(), rest(&[changes, "joins: b7"]), web.clone()],
                "no earlier repair",
            ),
            (
                vec![one.clone(), rest(&[changes, "same as: b7"]), web.clone()],
                "no `#<number>: <why>`",
            ),
            (
                vec![one.clone(), rest(&[]), web.clone()],
                "needs a `changes:` line",
            ),
            (
                vec![one.clone(), rest(&["changes: src/a.rs:9-2"]), web.clone()],
                "<from>-<to>",
            ),
            (
                vec![
                    one.replace("one cause", "as #4 asks"),
                    rest(&[changes]),
                    web.clone(),
                ],
                "not everyone in the epic's projects can read",
            ),
            (
                vec![one, rest(&[changes, "changes: acme/web/a.ts"]), web.clone()],
                "names another project",
            ),
            (
                vec![
                    group("1 in acme/app", &[1], &[changes, "needs: 2: a"]),
                    rest(&[changes, "needs: 1: b"]),
                    web,
                ],
                "in a circle",
            ),
        ] {
            let refused = asked.answered(&groups.concat()).expect_err(why);
            assert!(refused.contains(why), "{why}: {refused}");
        }
    }

    /// Acceptance 1 of #9566: a child has at most eight findings.
    #[test]
    fn a_ninth_finding_is_refused() {
        let changes = "changes: src/a.rs";
        let web = group("9 in acme/web", &[1, 2, 3, 4], &["changes: w.ts"]);
        let one = group("1 in acme/app", &[1], &[changes]);
        let mut nine = Asked::new();
        nine.findings
            .push((name(APP, 9), finding(9, Severity::Blocking)));
        let nine = nine.answered(
            &[
                one,
                group("2 in acme/app", &[2, 3, 4, 5, 6, 7, 8, 9], &[changes]),
                web,
            ]
            .concat(),
        );
        assert!(nine.is_ok(), "eight are allowed: {nine:?}");
        let mut ten = Asked::new();
        ten.findings
            .extend((9..=10).map(|it| (name(APP, it), finding(it, Severity::Blocking))));
        let ten = ten.answered(&group(
            "1 in acme/app",
            &[2, 3, 4, 5, 6, 7, 8, 9, 10],
            &[changes],
        ));
        assert!(ten.expect_err("nine").contains("8 are the most"));
    }

    /// Behavior 7 of #9566: a full epic takes no two children for the same lines.
    #[test]
    fn a_full_epic_has_like_groups_combined() {
        let mut asked = Asked::new();
        let web = group("9 in acme/web", &[1, 2, 3, 4], &["changes: w.ts"]);
        let answer = |last: &str| {
            [
                group("1 in acme/app", &[1], &["changes: src/a.rs:1-9"]),
                group("2 in acme/app", &[2, 3, 4], &["changes: src/a.rs:1-9"]),
                group("3 in acme/app", &[5, 6, 7, 8], &[last]),
                web.clone(),
            ]
            .concat()
        };
        let near = answer("changes: src/a.rs:5");
        assert!(asked.answered(&near).is_ok());
        asked.full = true;
        let refused = asked.answered(&near).expect_err("full");
        assert!(
            refused.contains("groups 2 and 3 change the same lines"),
            "{refused}"
        );
        assert!(!refused.contains("groups 1 and"), "{refused}");
        assert!(asked.answered(&answer("changes: src/b.rs")).is_ok());
    }
}
