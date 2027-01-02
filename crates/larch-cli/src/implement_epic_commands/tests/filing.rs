//! What protocol 3's reviews send to be filed (#9553, #9565), on both fake
//! forges.
#[cfg(test)]
pub mod filing_tests {
    use super::super::{
        block_on, grand_findings::grand_findings_tests::Epic, phases::phases_tests::in_review,
    };
    use crate::implement_epic_commands::{
        checkpoint::sync_children,
        epic_snapshot,
        finding::judged::{Due, Looked, file_judged},
    };
    use larch_core::{
        implement_epic::{
            forge::{Account, ForgeKind},
            sorting::record::Words,
            table::epic_for,
        },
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
    pub fn round(
        epic: &str,
        unit: Unit,
        of: &[String],
        claims: &[(&str, &str, Decision)],
    ) -> Inventory {
        let place = Place {
            subject: epic.to_owned(),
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
            beside: None,
            carried: std::collections::BTreeSet::new(),
            unseen: None,
            kept: false,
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
        round(
            &epic.world.run.epic(),
            unit,
            &[format!("{project}#9")],
            claims,
        )
    }

    /// The first round of the epic's review, over both projects.
    fn grand(epic: &Epic, claims: &[(&str, &str, Decision)]) -> Inventory {
        let n = epic.names();
        let trees = [n.app, n.lib].map(|it| format!("{}@main", it.replace('/', "~")));
        round(
            &epic.world.run.epic(),
            Unit::Epic { cycle: 1 },
            &trees,
            claims,
        )
    }

    /// An epic whose steps are all in the first project.
    fn in_one_project(kind: ForgeKind) -> Epic {
        let epic = Epic::new(kind);
        let mut table = epic.world.run.table().expect("table");
        table.steps[1].issue = Some(format!("{}#3", epic.names().app));
        epic.world.run.save_table(&table).expect("table");
        epic
    }

    fn send(
        epic: &Epic,
        inventory: &Inventory,
        settlement: Option<&Settlement>,
        looked: &[Looked],
    ) -> Result<Vec<String>, String> {
        send_read(epic, (inventory, Some(Vec::new())), settlement, looked)
    }

    /// [`send`] of a review whose reviewers `read` more than is for everyone.
    fn send_read(
        epic: &Epic,
        (inventory, read): (&Inventory, Option<Vec<String>>),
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
        let settled = settlement.map(|it| (it, &sources, &[][..]));
        let (forge, run) = (epic.world.dyn_forge(), &epic.world.run);
        let mut due = Due::of(inventory, settled)?;
        due.read = read;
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
            round: 1,
            claim: claim.to_owned(),
            at: at.iter().map(|it| (*it).clone()).collect(),
            same: same.cloned(),
            words: None,
        }
    }

    /// The session agent's own words for `claim`, whose proof lies in `at`.
    fn worded(claim: &str, title: &str, at: &str) -> Looked {
        let words = Words {
            title: title.to_owned(),
            failure: format!("{title} when a page is empty"),
            evidence: vec![Evidence {
                kind: EvidenceKind::Code,
                reference: at.to_owned(),
                shows: "it returns early".to_owned(),
            }],
        };
        Looked {
            words: Some(words),
            ..looked(claim, &[], None)
        }
    }

    /// #9553, acceptances 9, 11 and 12: what the judge sends is filed once, one
    /// held back beside a kept claim waits for settlement, and a restart files
    /// nothing twice.
    #[test]
    fn what_the_judge_sends_to_be_filed_is_filed_once() {
        for kind in KINDS {
            let epic = in_one_project(kind);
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
            let rows = epic_snapshot::folder(&epic.world.run).join("filed");
            std::fs::remove_dir_all(rows).expect("no row");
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
            let at =
                |project: &str, file: &str| format!("{}@main/{file}", project.replace('/', "~"));
            let one = child(&epic, "s1", &[("src/a.rs:2", "an old stop", FILE)]);
            let words = [worded("B001", "an old stop", &at(n.app, "src/a.rs:2"))];
            let issue = filed(&send(&epic, &one, None, &words).expect("filed")[0]);
            let count = issues(&epic);

            // Another step of the same project, in other words and another file.
            let mut two = child(&epic, "s2", &[("src/b.rs:7", "the reader hangs", FILE)]);
            two.revisions[0].of = format!("{}#9", n.app);
            let asked = send(&epic, &two, None, &[]).expect("asked");
            assert!(
                asked[0].starts_with("look 1 B001: not filed yet"),
                "{asked:?}"
            );
            assert_eq!(asked[1], format!("maybe 1 B001 {issue} an old stop"));
            assert!(asked[2].starts_with("word 1 B001: "), "{asked:?}");
            let wrong = looked("B001", &[], Some(&"a/app#99".to_owned()));
            let other_round = Looked {
                round: 2,
                ..looked("B001", &[&issue], Some(&issue))
            };
            assert_eq!(send(&epic, &two, None, &[other_round]), Ok(asked));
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
            let words = [worded("B002", "the lib waits", &b)];
            let all = send(&epic, &three, Some(&settlement), &words).expect("asked");
            let other = filed(&all[0]);
            assert!(other.starts_with(n.lib), "its own project: {other}");
            assert_eq!(all[2], format!("maybe 1 C1-R1-B001 {issue} an old stop"));
            let same = [looked("C1-R1-B001", &[&issue], Some(&issue))];
            let told = send(&epic, &three, Some(&settlement), &same).expect("same");
            assert_eq!(told[1], format!("same 1 C1-R1-B001 {issue}"));
            assert_eq!(issues(&epic), count + 1, "only the lib's is new");
        }
    }

    /// An issue that may be the defect is looked at first, and one that is
    /// another defect holds nothing back.
    #[test]
    fn a_filing_waits_until_like_issues_were_looked_at() {
        for kind in KINDS {
            let epic = in_one_project(kind);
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

    /// What one review of the epic filed is shown to the next after a loss, which finds
    /// the same under another title in another file, though no row tells of it.
    #[test]
    fn what_a_lost_review_filed_is_shown_to_the_next() {
        for kind in KINDS {
            let epic = in_one_project(kind);
            let run = &epic.world.run;
            let app = [format!("{}#9", epic.names().app)];
            let found = |older: &[(&str, &str, Decision)]| {
                round(&run.epic(), Unit::Epic { cycle: 1 }, &app, older)
            };
            for (review, file, title) in [
                (1, "src/a.rs:2", "an old stop"),
                (2, "src/b.rs:7", "the reader hangs"),
                (3, "src/c.rs:9", "nothing is read"),
            ] {
                in_review(run, review);
                let one = found(&[(file, title, FILE)]);
                let asked = send(&epic, &one, None, &[]).expect("asked");
                let maybe: Vec<String> = (asked.iter().filter(|it| it.starts_with("maybe ")))
                    .filter_map(|line| line.split(' ').nth(3))
                    .map(str::to_owned)
                    .collect();
                let maybe: Vec<&String> = maybe.iter().collect();
                assert_eq!(maybe.len(), review as usize - 1, "{asked:?}");
                if review > 1 {
                    let looked = [looked("B001", &maybe, None)];
                    filed(&send(&epic, &one, None, &looked).expect("filed")[0]);
                }
                std::fs::remove_dir_all(epic_snapshot::folder(run)).expect("lost");
            }
        }
    }

    /// Somebody's issue that one review took for its defect is shown to the next,
    /// also when it says it otherwise and is closed.
    #[test]
    fn an_issue_that_a_review_took_for_its_defect_is_shown_to_the_next() {
        for kind in KINDS {
            let epic = in_one_project(kind);
            let theirs = format!("{}#50", epic.names().app);
            epic.world.forge.add_issue(&theirs, "an old stop", "");
            for issue in epic.world.forge.state().issues.values_mut() {
                issue.author = Some(Account {
                    id: "7".to_owned(),
                    login: "mallory".to_owned(),
                });
            }
            let one = child(&epic, "s1", &[("src/a.rs:2", "an old stop", FILE)]);
            let same = [looked("B001", &[&theirs], Some(&theirs))];
            assert!(send(&epic, &one, None, &same).is_ok());
            if let Some(it) = epic.world.forge.state().issues.get_mut(&theirs) {
                it.open = false;
            }
            let app = [format!("{}#9", epic.names().app)];
            let next = [("src/b.rs:7", "the reader hangs", FILE)];
            let step = Unit::Child {
                step: "s2".to_owned(),
            };
            let asked = send(
                &epic,
                &round(&epic.world.run.epic(), step, &app, &next),
                None,
                &[],
            );
            let asked = asked.expect("asked");
            assert_eq!(asked[1], format!("maybe 1 B001 {theirs} an old stop"));
        }
    }

    /// Contract 7: the checks after the searches file as well, each under its own
    /// name, and one with nothing to file is done.
    #[test]
    fn every_check_files_its_older_defects() {
        let epic = in_one_project(ForgeKind::GitHub);
        let tree = ["a~app@main".to_owned()];
        let check = "one".to_owned();
        let repairs = |check: &str| Unit::Repairs {
            cycle: 1,
            check: check.to_owned(),
        };
        let units = [
            repairs("F1"),
            repairs("f1"),
            repairs(&"long".repeat(60)),
            Unit::Resolution {
                check: check.clone(),
            },
            Unit::Closing { check },
        ];
        let mut seen: Vec<String> = Vec::new();
        for (number, unit) in (1..).zip(units) {
            let title = format!("old stop {number}");
            let at = format!("a~app@main/src/{number}.rs:1 (a~app@main/src/{number}.rs:9)");
            let claims = [(at.as_str(), title.as_str(), FILE)];
            let inventory = round(&epic.world.run.epic(), unit.clone(), &tree, &claims);
            let all: Vec<&String> = seen.iter().collect();
            let told = send(&epic, &inventory, None, &[looked("B001", &all, None)]);
            let issue = filed(&told.expect("filed")[0]);
            let kept = Ok(vec![format!("kept 1 B001 {issue}")]);
            assert_eq!(send(&epic, &inventory, None, &[]), kept);
            assert!(!seen.contains(&issue));
            seen.push(issue);
            let small = [(at.as_str(), "small", Decision::DiscardMinor)];
            let nothing = round(&epic.world.run.epic(), unit, &tree, &small);
            assert_eq!(send(&epic, &nothing, None, &[]), Ok(Vec::new()));
        }
    }

    /// One claim that the discussion split is an issue for each part, and each
    /// says its own part alone.
    #[test]
    fn each_part_of_a_split_claim_is_an_issue_of_its_own() {
        let epic = in_one_project(ForgeKind::GitHub);
        let both = [("src/a.rs:2", "two old stops", Decision::KeepHarm)];
        let inventory = child(&epic, "s1", &both);
        let mut settlement = settled(&inventory, |item| {
            item.outcome = Settled::File {
                severity: Some(Severity::Blocking),
            };
        });
        let whole = settlement.items.remove(0);
        for part in ["R1-B001a", "R1-B001b"] {
            let mut one = whole.clone();
            one.id = ItemId::new(part).expect("item");
            settlement.items.push(one);
        }
        let asked = send(&epic, &inventory, Some(&settlement), &[]).expect("asked");
        assert_eq!(asked.len(), 2, "{asked:?}");
        for (line, part) in asked.iter().zip(["R1-B001a", "R1-B001b"]) {
            assert!(line.starts_with(&format!("word 1 {part}: ")), "{line}");
        }
        for at in [
            "a~client@main/a.rs:2",
            "a~app@main/a.rs:2→a~client@main/b.rs:7",
        ] {
            let foreign = [worded("R1-B001a", "it stops", at)];
            let refused = send(&epic, &inventory, Some(&settlement), &foreign);
            assert!(refused.is_err(), "{refused:?}");
        }
        let words = [
            worded("R1-B001a", "the reader stops", "src/a.rs:2"),
            worded("R1-B001b", "the writer stops", "src/a.rs:2"),
        ];
        let told = send(&epic, &inventory, Some(&settlement), &words).expect("filed");
        let own: Vec<String> = told.iter().map(|line| filed(line)).collect();
        assert_ne!(own[0], own[1]);
        let all = epic.world.forge.state().issues.clone();
        assert_eq!(all[&own[1]].title, "the writer stops");
        assert!(!all[&own[1]].body.contains("two old stops"));
        let kept = [("R1-B001a", &own[0]), ("R1-B001b", &own[1])];
        let kept = kept.map(|(part, issue)| format!("kept 1 {part} {issue}"));
        assert_eq!(
            send(&epic, &inventory, Some(&settlement), &[]),
            Ok(kept.to_vec())
        );
    }

    /// Contract 26 of #10465: in an epic over several projects an issue has the
    /// session agent's words alone, and these stay in its project.
    #[test]
    fn a_project_is_told_nothing_of_another() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let n = epic.names();
            let count = issues(&epic);
            let secret = "the billing reader waits";
            let one = child(&epic, "s1", &[("src/a.rs:2", secret, FILE)]);
            let asked = send(&epic, &one, None, &[]).expect("asked");
            assert!(asked[0].starts_with("word 1 B001: "), "{asked:?}");
            let [own, foreign] = [n.app, n.lib].map(|it| it.replace('/', "~"));
            // It is told how evidence of this project begins.
            assert!(
                asked[0].contains(&format!(" {own}@<branch>/<path>")),
                "{asked:?}"
            );
            let own = format!("{own}@main/src/a.rs:2");
            for (title, at) in [
                (format!("{} waits", n.lib), own.as_str()),
                ("a wait".to_owned(), &format!("{foreign}@main/src/a.rs:2")),
                ("a wait".to_owned(), "src/a.rs:2"),
                (" ".to_owned(), &own),
            ] {
                let refused = send(&epic, &one, None, &[worded("B001", &title, at)]);
                assert!(refused.is_err(), "{title} {at}: {refused:?}");
            }
            // Also when these words are no good otherwise.
            let hole = [worded("B001", "a credential is printed", "src/a.rs:2")];
            let told = send(&epic, &one, None, &hole);
            let withheld = "private 1 B001: may be about security, so not filed";
            let withheld = Ok(vec![withheld.to_owned()]);
            assert_eq!(told, withheld);
            // Milder words don't make it public.
            let words = [worded("B001", "a wait", &own)];
            assert_eq!(send(&epic, &one, None, &words), withheld);
            assert_eq!(issues(&epic), count);

            let one = child(
                &epic,
                "s1",
                &[
                    ("src/a.rs:1", "small", Decision::DiscardMinor),
                    ("src/a.rs:2", secret, FILE),
                ],
            );
            let words = [worded("B002", "a wait", &own)];
            let issue = filed(&send(&epic, &one, None, &words).expect("filed")[0]);
            let body = epic.world.forge.state().issues[&issue].body.clone();
            assert!(body.contains("a wait when a page is empty"), "{body}");
            assert!(body.contains("it returns early"), "{body}");
            assert!(!body.contains(secret), "{body}");

            // An issue shown for the report's title counts, whatever the words.
            let like = format!("{}#60", n.app);
            epic.world.forge.add_issue(&like, "a slow start", "");
            let three = [
                ("src/z.rs:1", "small", Decision::DiscardMinor),
                ("src/z.rs:1", "smaller", Decision::DiscardMinor),
                ("src/z.rs:2", "a slow start", FILE),
            ];
            let mut words = worded("B003", "it starts late", &own);
            words.at = vec![like.clone()];
            words.same = Some(like.clone());
            let told = send(&epic, &child(&epic, "s1", &three), None, &[words]);
            assert_eq!(told, Ok(vec![format!("same 1 B003 {like}")]));
        }
    }

    /// Where not everyone in the project can read all that the reviewers read, or nobody
    /// knows what that was, the issue has other words than theirs.
    #[test]
    fn what_reviewers_read_and_others_cannot_is_not_told() {
        for kind in KINDS {
            let epic = in_one_project(kind);
            let n = epic.names();
            let forge = &epic.world.forge;
            forge.add_project(n.lib);
            let [open, own, other] =
                [(n.app, 70), (n.app, 71), (n.lib, 72)].map(|(of, it)| format!("{of}#{it}"));
            forge.add_issue(&open, "Open", "");
            forge.add_issue(&own, "For members", "");
            let members = kind == ForgeKind::GitLab;
            let mut state = forge.state();
            state.issues.get_mut(&own).expect("issue").members_only = members;
            let settings = state.settings.get_mut(n.lib).expect("project");
            (settings.public_files, settings.public_items) = (false, false);
            drop(state);
            let secret = "the billing reader waits";
            // Of a group's epic nobody can tell.
            let group = if members { "acme&7" } else { open.as_str() }.to_owned();
            let all = [
                (Some(vec![group]), members),
                (Some(vec![open]), false),
                (Some(vec![own]), members),
                (Some(vec![other]), true),
                (None, true),
            ];
            for (number, (read, asks)) in (1..).zip(all) {
                let at = format!("src/{number}.rs:2");
                let claims = [(at.as_str(), secret, FILE)];
                let unit = Unit::Closing {
                    check: number.to_string(),
                };
                let tree = format!("{}@main", n.app.replace('/', "~"));
                let of = [tree.clone()];
                let one = round(&epic.world.run.epic(), unit, &of, &claims);
                let go = |looked: &[Looked]| send_read(&epic, (&one, read.clone()), None, looked);
                let first = go(&[]).expect("told");
                let asked = first.iter().any(|it| it.starts_with("word 1 B001: "));
                assert_eq!(asked, asks, "{number}: {first:?}");
                if asks {
                    let mut words = worded("B001", "a wait", &format!("{tree}/{at}"));
                    words.at = forge.state().issues.keys().cloned().collect();
                    let issue = filed(&go(&[words]).expect("filed")[0]);
                    let body = forge.state().issues[&issue].body.clone();
                    assert!(!body.contains(secret), "{body}");
                }
            }
        }
    }

    /// An issue names the change of its own project, in whatever order the PRs are, and
    /// none where its project has none.
    #[test]
    fn an_issue_names_the_change_of_its_own_project() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let n = epic.names();
            let [app, lib] = [n.app, n.lib].map(|it| format!("{it}#9"));
            let at = format!("{}@main/src/a.rs:2", n.lib.replace('/', "~"));
            let claims = [(at.as_str(), "an old stop", FILE)];
            for (step, of) in [("s1", [&app, &lib]), ("s2", [&lib, &app])] {
                let unit = Unit::Child {
                    step: step.to_owned(),
                };
                let of = of.map(Clone::clone);
                let one = round(&epic.world.run.epic(), unit, &of, &claims);
                let title = format!("a stop in {step}");
                let mut words = worded("B001", &title, &at);
                let told = send(&epic, &one, None, &[words.clone()]).expect("told");
                words.at = (told.iter())
                    .filter_map(|it| it.strip_prefix("maybe 1 B001 "))
                    .map(|it| it.split(' ').next().expect("an issue").to_owned())
                    .collect();
                let told = if words.at.is_empty() {
                    told
                } else {
                    send(&epic, &one, None, &[words]).expect("filed")
                };
                let body = epic.world.forge.state().issues[&filed(&told[0])]
                    .body
                    .clone();
                assert!(body.contains(&format!("Found while {lib} was")), "{body}");
                assert!(!body.contains(&app), "{body}");
            }
        }
    }

    /// An epic that is tracked in a project of its own counts among the projects, and an
    /// issue of another one doesn't name it.
    #[test]
    fn an_issue_of_another_project_names_no_epic() {
        let epic = in_one_project(ForgeKind::GitHub);
        let mut table = epic.world.run.table().expect("table");
        let own = format!("{}#", epic.names().app);
        for step in &mut table.steps {
            for of in step.issue.iter_mut().chain(&mut step.mr) {
                *of = of.replace(&own, "a/elsewhere#");
            }
        }
        epic.world.run.save_table(&table).expect("table");
        epic.world.forge.add_project("a/elsewhere");
        let unit = Unit::Child {
            step: "s1".to_owned(),
        };
        let claims = [("src/a.rs:2", "an old stop", FILE)];
        let of = ["a/elsewhere#9".to_owned()];
        let one = round(&epic.world.run.epic(), unit, &of, &claims);
        let told = send(&epic, &one, None, &[]).expect("told");
        assert!(told[0].starts_with("word 1 B001: "), "{told:?}");
        for (project, named) in [("a/elsewhere", false), (epic.names().app, true)] {
            assert_eq!(
                epic_for(&epic.world.run.epic(), project).contains('#'),
                named
            );
        }
    }

    /// A long title is redacted whole, and then cut.
    #[test]
    fn a_title_is_redacted_before_it_is_cut() {
        let secret = format!("ghp_{}", "a1B2c3D4".repeat(5));
        for before in [150, 185, 192] {
            let epic = in_one_project(ForgeKind::GitHub);
            let title = format!("{} {secret} waits", "x".repeat(before));
            let mut one = child(&epic, "s1", &[("src/a.rs:1", title.as_str(), FILE)]);
            one.claims[0].texts = vec!["Situation: it waits".to_owned()];
            let told = send(&epic, &one, None, &[]).expect("filed");
            let issue = epic.world.forge.state().issues[&filed(&told[0])].clone();
            assert!(!issue.title.contains("ghp_"), "{}", issue.title);
            assert!(issue.title.starts_with("xxx") && issue.title.chars().count() <= 200);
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
            ("a~web@main/src/a.rs:2", "it reads too much", FILE),
            ("the epic's goal", "nobody says when", FILE),
            (
                "a~app@main/src/a.rs:3→a~lib@main/src/b.rs:7",
                "both wait",
                FILE,
            ),
        ];
        let told = send(&epic, &grand(&epic, &claims), None, &[]).expect("told");
        assert_eq!(
            told,
            [
                "private 1 B001: may be about security, so not filed",
                "private 1 B002: not one project's alone, so not filed",
                "private 1 B003: not one project's alone, so not filed",
                "private 1 B004: not one project's alone, so not filed",
            ]
        );
        assert_eq!(issues(&epic), count);
    }
}
