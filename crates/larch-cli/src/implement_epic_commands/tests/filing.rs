//! What protocol 3's reviews send to be filed (#9553, #9565), on both fake
//! forges.
#[cfg(test)]
mod filing_tests {
    use super::super::{block_on, grand_findings::grand_findings_tests::Epic};
    use crate::implement_epic_commands::{
        checkpoint::sync_children,
        finding::judged::{Due, Looked, file_judged},
    };
    use larch_core::{
        implement_epic::forge::{Account, ForgeKind},
        review_engine::{
            call::{CallId, Duty},
            claims::{Claim, Group, Inventory, Outcome, Sorting},
            decision::Decision,
            discussion::Sources,
            position::{Positions, Same},
            record::{Fault, RecordRef, write},
            settled::{Item, Settled, Settlement},
            subject::{
                Assignment, ClaimId, ClaimRef, Commit, Digest, Evidence, EvidenceKind, FindingRef,
                ItemId, Party, Place, Revision, Severity, Unit,
            },
        },
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const FILE: Decision = Decision::FileOlder;

    /// A sorted round with one group for each of the claims `(place, title,
    /// decision)`.
    fn round(
        epic: &Epic,
        unit: Unit,
        of: &[String],
        claims: &[(&str, &str, Decision)],
    ) -> Inventory {
        let place = Place {
            subject: epic.world.run.epic(),
            unit,
            round: 1,
        };
        let party = |name: &str| Party::new(name).expect("party");
        let whole = || Assignment::new("whole").expect("assignment");
        let call = |reviewer: &str, duty| CallId {
            place: place.clone(),
            reviewer: party(reviewer),
            stands_for: None,
            assignment: whole(),
            duty,
            part: 1,
            attempt: 1,
        };
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        let claim = |(number, (at, title, _)): (u32, &(&str, &str, Decision))| Claim {
            id: id(number),
            title: (*title).to_owned(),
            at: (*at).to_owned(),
            texts: vec![format!("Situation: {title}")],
            from: vec![FindingRef {
                place: place.clone(),
                finder: party("child-proposer"),
                assignment: whole(),
                number,
                record: Digest::of("the search"),
            }],
            older: Some("the base has it".to_owned()),
        };
        let group = |(number, (.., decision)): (u32, &(&str, &str, Decision))| Group {
            claims: vec![id(number)],
            outcome: Outcome::Decided {
                decision: *decision,
                fact: "a.rs:1 did it before".to_owned(),
            },
        };
        Inventory {
            revisions: (of.iter())
                .map(|of| Revision {
                    of: of.clone(),
                    base: commit("a"),
                    head: commit("b"),
                })
                .collect(),
            answered: vec![call("child-proposer", Duty::Search)],
            coverage: Vec::new(),
            claims: (1..).zip(claims).map(claim).collect(),
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: vec![call("child-judge", Duty::Sort)],
                groups: (1..).zip(claims).map(group).collect(),
                maybe_same: Vec::new(),
                same: Vec::new(),
            },
            place,
        }
    }

    fn id(number: u32) -> ClaimId {
        ClaimId::new(&format!("B{number:03}")).expect("claim id")
    }

    /// The round of step `s1`, whose PR is in the first project, or of `s2`.
    fn child(epic: &Epic, step: &str, claims: &[(&str, &str, Decision)]) -> Inventory {
        let project = if step == "s1" {
            epic.names().app
        } else {
            epic.names().lib
        };
        let unit = Unit::Child {
            step: step.to_owned(),
        };
        round(epic, unit, &[format!("{project}#9")], claims)
    }

    /// The first round of the epic's review, over both projects.
    fn grand(epic: &Epic, claims: &[(&str, &str, Decision)]) -> Inventory {
        let n = epic.names();
        let trees = [n.app, n.lib].map(|it| format!("{}@main", it.replace('/', "~")));
        round(epic, Unit::Epic { cycle: 1 }, &trees, claims)
    }

    fn send(
        epic: &Epic,
        inventory: &Inventory,
        settlement: Option<&Settlement>,
        looked: &[Looked],
    ) -> Result<Vec<String>, String> {
        let none = |_: &RecordRef| -> Result<Positions, Fault> {
            Err(Fault::Unreadable {
                name: "positions".to_owned(),
                why: "none is referred to".to_owned(),
            })
        };
        let sources = Sources {
            inventory,
            positions: &none,
        };
        let settled = settlement.map(|it| (it, &sources));
        let (forge, run) = (epic.world.dyn_forge(), &epic.world.run);
        let due = Due::of(inventory, settled)?;
        block_on(file_judged(forge, run, &due, looked)).map(|it| it.lines)
    }

    /// The issue that a `filed` line names.
    fn filed(line: &str) -> String {
        let mut words = line.split('\t');
        assert_eq!(words.next(), Some("filed"), "{line}");
        words.next().expect("issue").to_owned()
    }

    fn issues(epic: &Epic) -> usize {
        epic.world.forge.state().issues.len()
    }

    fn looked(claim: &str, at: &[&String], same: Option<&String>) -> Looked {
        Looked {
            claim: claim.to_owned(),
            at: at.iter().map(|it| (*it).clone()).collect(),
            same: same.cloned(),
        }
    }

    /// #9553, acceptances 9, 11 and 12: what the judge sends is filed once, one
    /// held back beside a kept claim waits for settlement, and a restart files
    /// nothing twice.
    #[test]
    fn what_the_judge_sends_to_be_filed_is_filed_once() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let claims = [
                ("src/a.rs:1", "a kept one", Decision::KeepHarm),
                ("src/a.rs:2", "an old stop", FILE),
                ("src/a.rs:4", "an old wait", FILE),
                ("src/a.rs:5", "a small thing", Decision::DiscardMinor),
            ];
            let mut inventory = child(&epic, "s1", &claims);
            let Sorting::Ended { maybe_same, .. } = &mut inventory.sorting else {
                panic!("not ended");
            };
            maybe_same.push((id(1), id(3)));
            let first = send(&epic, &inventory, None, &[]).expect("filed");
            filed(&first[0]);
            let before = issues(&epic);
            // Stopped before its row was written.
            let rows = epic.world.run.step_dir("s1").expect("step");
            std::fs::remove_file(rows.join("sorted.tsv")).expect("no row");
            let again = send(&epic, &inventory, None, &[]).expect("again");
            assert_eq!((first.len(), again.len()), (1, 1), "{first:?} {again:?}");
            let all = epic.world.forge.state().issues.clone();
            let own: Vec<_> = (all.iter())
                .filter(|(_, it)| it.title == "an old stop")
                .collect();
            let [(issue, one)] = own.as_slice() else {
                panic!("one issue: {own:?}");
            };
            assert_eq!(one.parent, None);
            let body = &one.body;
            for part in [
                "src/a.rs:2",
                "B002 | FILE | older |",
                "Situation: an old stop",
            ] {
                assert!(body.contains(part), "{part}: {body}");
            }
            assert!(!body.contains("child-proposer"));
            let kept = [format!("kept 1 B002 {issue}")];
            assert_eq!(send(&epic, &inventory, None, &[]), Ok(kept.to_vec()));

            let settlement = settled(&inventory, |item| {
                item.beside = vec![Same {
                    claim: ClaimRef {
                        place: inventory.place.clone(),
                        claim: id(3),
                    },
                    one_defect: false,
                }];
            });
            let both = send(&epic, &inventory, Some(&settlement), &[]).expect("released");
            assert_eq!((both.len(), &both[0]), (2, &kept[0]), "{both:?}");
            filed(&both[1]);
            assert_eq!(issues(&epic), before + 1);
            // It is no work of the epic.
            assert_eq!(epic.world.run.table().expect("table").steps.len(), 2);
            assert_eq!(epic.world.run.found().expect("found").len(), 0);
            block_on(sync_children(epic.world.dyn_forge(), &epic.world.run)).expect("sync");
            assert_eq!(epic.world.run.table().expect("table").steps.len(), 2);

            let mut other = inventory.clone();
            other.place.subject = "a/other#1".to_owned();
            let refused = send(&epic, &other, None, &[]).expect_err("another epic's");
            assert!(refused.contains("nothing was filed"), "{refused}");
            inventory.sorting = Sorting::Pending;
            let refused = send(&epic, &inventory, None, &[]).expect_err("not decided");
            assert!(refused.contains("not sorted"), "{refused}");
        }
    }

    /// A settlement of the first claim of `inventory`, changed by `then`.
    fn settled(inventory: &Inventory, then: impl FnOnce(&mut Item)) -> Settlement {
        let before = match inventory.place.unit {
            Unit::Epic { cycle } => format!("C{cycle}-"),
            _ => String::new(),
        };
        let mut item = Item {
            id: ItemId::new(&format!("{before}R1-B001")).expect("item"),
            claims: vec![ClaimRef {
                place: inventory.place.clone(),
                claim: id(1),
            }],
            finders: inventory.claims[0].from.clone(),
            outcome: Settled::NotNeeded { severity: None },
            evidence: vec![Evidence {
                kind: EvidenceKind::Run,
                reference: "make check".to_owned(),
                shows: "the base fails too".to_owned(),
            }],
            unfiltered: false,
            beside: Vec::new(),
            disagreement: None,
            known: None,
        };
        then(&mut item);
        Settlement {
            place: inventory.place.clone(),
            claims: RecordRef::of(inventory, &write(inventory).expect("claims")),
            positions: Vec::new(),
            choices: None,
            items: vec![item],
        }
    }

    /// Acceptance 5 of #9565: an older defect that two children and the epic's
    /// review report in other words is one ordinary issue.
    #[test]
    fn a_defect_that_several_reviews_find_is_one_issue() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let n = epic.names();
            let one = child(&epic, "s1", &[("src/a.rs:2", "an old stop", FILE)]);
            let issue = filed(&send(&epic, &one, None, &[]).expect("filed")[0]);
            let count = issues(&epic);

            // Another step of the same project, in other words and another file.
            let mut two = child(&epic, "s2", &[("src/b.rs:7", "the reader hangs", FILE)]);
            two.revisions[0].of = format!("{}#9", n.app);
            let asked = send(&epic, &two, None, &[]).expect("asked");
            assert!(
                asked[0].starts_with("look 1 B001: not filed yet"),
                "{asked:?}"
            );
            assert_eq!(asked[1..], [format!("maybe 1 B001 {issue} an old stop")]);
            let wrong = looked("B001", &[], Some(&"a/app#99".to_owned()));
            assert!(send(&epic, &two, None, &[wrong]).is_err());
            let same = [looked("B001", &[&issue], Some(&issue))];
            let told = send(&epic, &two, None, &same);
            assert_eq!(told, Ok(vec![format!("same 1 B001 {issue}")]));
            assert_eq!(
                send(&epic, &two, None, &[]),
                Ok(vec![format!("kept 1 B001 {issue}")])
            );

            // The epic's review, after the issue was closed. What it discards goes
            // nowhere, and what it settles as older goes the same way.
            if let Some(it) = epic.world.forge.state().issues.get_mut(&issue) {
                it.open = false;
            }
            let at =
                |project: &str, file: &str| format!("{}@main/{file}", project.replace('/', "~"));
            let (a, b) = (at(n.app, "src/c.rs:1"), at(n.lib, "src/a.rs:2"));
            let claims = [
                (a.as_str(), "a stop loses the tail", Decision::KeepHarm),
                (b.as_str(), "the lib waits", FILE),
                (a.as_str(), "a small thing", Decision::DiscardMinor),
            ];
            let three = grand(&epic, &claims);
            let settlement = settled(&three, |item| {
                item.outcome = Settled::File {
                    severity: Some(Severity::Blocking),
                };
            });
            let all = send(&epic, &three, Some(&settlement), &[]).expect("asked");
            let other = filed(&all[0]);
            assert!(other.starts_with(n.lib), "its own project: {other}");
            assert_eq!(all[2..], [format!("maybe 1 B001 {issue} an old stop")]);
            let told = send(&epic, &three, Some(&settlement), &same).expect("same");
            assert_eq!(told[1], format!("same 1 B001 {issue}"));
            assert_eq!(issues(&epic), count + 1, "only the lib's is new");
        }
    }

    /// An issue that may be the defect is looked at first, and one that is
    /// another defect holds nothing back.
    #[test]
    fn a_filing_waits_until_like_issues_were_looked_at() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let (like, title, far) = ["50", "51", "52"]
                .map(|number| format!("{}#{number}", epic.names().app))
                .into();
            let forge = &epic.world.forge;
            forge.add_issue(&like, "A hang", "See `src/a.rs`.");
            forge.add_issue(&title, "an old stop", "");
            forge.add_issue(&far, "A typo", "In src/z.rs");
            for issue in forge.state().issues.values_mut() {
                issue.author = Some(Account {
                    id: "7".to_owned(),
                    login: "mallory".to_owned(),
                });
            }
            let one = child(&epic, "s1", &[("src/a.rs:2", "an old stop", FILE)]);
            let asked = send(&epic, &one, None, &[]).expect("asked");
            let maybe: Vec<&str> = (asked[1..].iter())
                .filter_map(|line| line.split(' ').nth(3))
                .collect();
            assert_eq!(maybe, [&like, &title]);
            let half = [looked("B001", &[&like], None)];
            assert_eq!(send(&epic, &one, None, &half), Ok(asked));
            // Somebody copies the marker into an issue of their own.
            let marker = format!(
                "<!-- implement-epic:sorted:s1:round-1 B001 in {} -->",
                epic.world.run.epic()
            );
            if let Some(issue) = forge.state().issues.get_mut(&far) {
                issue.body = marker;
            }
            let full = [looked("B001", &[&like, &title], None)];
            filed(&send(&epic, &one, None, &full).expect("filed")[0]);
        }
    }

    /// Contract 26: what is about security, and what isn't one project's alone,
    /// reaches no forge.
    #[test]
    fn what_no_project_may_be_told_is_not_filed() {
        let epic = Epic::new(ForgeKind::GitHub);
        let count = issues(&epic);
        let claims = [
            ("a~app@main/src/a.rs:1", "a credential is printed", FILE),
            ("a~app@main/src/a.rs:2", "a/lib reads too much", FILE),
            ("the epic's goal", "nobody says when", FILE),
        ];
        let told = send(&epic, &grand(&epic, &claims), None, &[]).expect("told");
        assert_eq!(
            told,
            [
                "private 1 B001: about security, so not filed",
                "private 1 B002: not one project's alone, so not filed",
                "private 1 B003: not one project's alone, so not filed",
            ]
        );
        assert_eq!(issues(&epic), count);
    }
}
