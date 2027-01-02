//! Settled rounds of an epic, told to one project and to two.

#[cfg(test)]
mod told_tests {
    use super::super::*;
    use crate::implement_epic::epic_snapshot::{Role, Source, kept_private};
    use crate::implement_epic::fell_short::tell;
    use crate::implement_epic::going_on::{self, Harm, Repaired, Verified};
    use crate::implement_epic::grand_result::answered;
    use crate::implement_epic::sorting::record::settled_to_file;
    use crate::review_engine::{
        asking::Request,
        call::{CallId, Duty},
        claims::{Claim, Coverage, Examined, Known, Sorting},
        left::Cause,
        localizing::{Audience, request, take},
        record::{RecordRef, write},
        settled::{Condition, Counts, Item, Said},
        subject::{
            Assignment, ClaimId, Commit, Digest, Evidence, EvidenceKind, FindingRef, Obligation,
            Party,
        },
        verdict::{Grade, Side, Verdict},
    };

    const APP: &str = "acme/app";
    const WEB: &str = "acme/app-web";

    fn place(cycle: u8, round: u8) -> Place {
        Place {
            subject: "acme/app#7".to_owned(),
            unit: Unit::Epic { cycle },
            round,
        }
    }

    fn revision(project: &str) -> Revision {
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        Revision {
            of: format!("{}@main", project.replace('/', "~")),
            base: commit("a"),
            head: commit("b"),
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn finding(finder: &str, at: &Place) -> FindingRef {
        FindingRef {
            place: at.clone(),
            finder: party(finder),
            assignment: Assignment::whole(),
            number: 1,
            record: Digest::of(finder),
        }
    }

    fn claim_ref(at: &Place, claim: usize) -> ClaimRef {
        ClaimRef {
            place: at.clone(),
            claim: ClaimId::new(&format!("B{claim:03}")).expect("claim"),
        }
    }

    fn evidence(project: &str) -> Evidence {
        Evidence {
            kind: EvidenceKind::Code,
            reference: format!("{}@main/src/a.rs:3", project.replace('/', "~")),
            shows: "it drops the tail".to_owned(),
        }
    }

    /// One settled round, whose claims are the items one for one.
    struct Round {
        inventory: Inventory,
        settlement: Settlement,
        known: Vec<Earlier>,
        /// What not everyone in its projects can read.
        closed: Vec<String>,
    }

    impl Round {
        /// A round that read `projects` and settled a defect for each of `texts`.
        fn new(at: &Place, projects: &[&str], texts: &[&str]) -> Self {
            let claims = (1..).zip(texts).map(|(number, text): (usize, _)| Claim {
                id: claim_ref(at, number).claim,
                title: format!("Defect {number}"),
                at: "src/a.rs:3".to_owned(),
                texts: vec![(*text).to_owned()],
                from: vec![finding("epic-data", at)],
                older: None,
                beside: None,
                carried: std::collections::BTreeSet::new(),
                kept: false,
            });
            let inventory = Inventory {
                place: at.clone(),
                revisions: projects.iter().map(|it| revision(it)).collect(),
                answered: Vec::new(),
                coverage: Vec::new(),
                claims: claims.collect(),
                known: Vec::new(),
                sorting: Sorting::Pending,
            };
            let items = (1..).zip(texts).map(|(number, text)| Item {
                id: id(at, number),
                claims: vec![claim_ref(at, number)],
                finders: vec![finding("epic-data", at)],
                outcome: Settled::Repair {
                    severity: Severity::Blocking,
                    condition: Condition {
                        failure: (*text).to_owned(),
                        required: "nothing is lost".to_owned(),
                        cases: Vec::new(),
                        proof: "cut it at every byte".to_owned(),
                        ways: vec!["keep the tail".to_owned()],
                    },
                },
                evidence: vec![evidence(projects[0])],
                said: vec![said("epic-generic", "src/a.rs:3 drops the tail")],
                apart: None,
                known: None,
            });
            let settlement = Settlement {
                calls: Vec::new(),
                place: at.clone(),
                claims: RecordRef {
                    record: Inventory::KIND.to_owned(),
                    place: at.clone(),
                    digest: Digest::of("claims"),
                },
                verdicts: vec![RecordRef {
                    record: "review-verdicts".to_owned(),
                    place: at.clone(),
                    digest: Digest::of("verdicts"),
                }],
                contest: None,
                counts: Counts {
                    claims: texts.len(),
                    ..Counts::default()
                },
                items: items.collect(),
            };
            Self {
                inventory,
                settlement,
                known: Vec::new(),
                closed: Vec::new(),
            }
        }

        fn findings(&self, locals: Option<&Locals>) -> Result<Vec<Findings>, String> {
            let told = (locals, &self.closed[..]);
            findings(&self.settlement, &self.inventory, told, &self.known)
        }

        /// What it confirmed, for the next round.
        fn earlier(&self, told: &[Findings]) -> Result<Vec<Earlier>, String> {
            earlier(&[(&self.settlement, &self.inventory)], told)
        }

        /// With the call that raised its claims.
        fn searched(&mut self) {
            self.inventory.answered.push(CallId {
                place: self.inventory.place.clone(),
                reviewer: party("epic-data"),
                stands_for: None,
                assignment: Assignment::whole(),
                duty: Duty::Search,
                part: 1,
                attempt: 1,
            });
        }

        /// Settle the claims as they are now.
        fn bind(&mut self) {
            let text = write(&self.inventory).expect("claims");
            self.settlement.claims = RecordRef::of(&self.inventory, &text);
        }

        fn projects(&self) -> Vec<String> {
            projects(&self.inventory.revisions).expect("projects")
        }

        fn audience<'a>(&'a self, projects: &'a [String]) -> Audience<'a> {
            Audience {
                projects,
                closed: &self.closed,
            }
        }

        fn request(&self) -> Option<Request> {
            let projects = self.projects();
            let audience = self.audience(&projects);
            request(&self.settlement, &self.inventory, audience).expect("request")
        }

        fn words(&self, answer: &str) -> Result<Locals, String> {
            let request = self.request().expect("asked");
            let binding = request.text.lines().next().expect("binding");
            let answer =
                format!("<<<IMPLEMENT-EPIC-ANSWER\n{binding}\n{answer}IMPLEMENT-EPIC-ANSWER>>>");
            let projects = self.projects();
            let taken = take(
                &request,
                &self.settlement,
                self.audience(&projects),
                &answer,
            );
            taken.map_err(|it| it.to_string())
        }
    }

    fn said(by: &str, why: &str) -> Said {
        Said {
            by: party(by),
            exchange: 0,
            verdict: Verdict {
                claim: ClaimId::new("B001").expect("claim"),
                side: Side::Repair,
                grade: Grade::Moderate,
                why: why.to_owned(),
                changed: None,
            },
        }
    }

    fn id(at: &Place, number: usize) -> ItemId {
        let Unit::Epic { cycle } = at.unit else {
            panic!("a cycle");
        };
        ItemId::new(&format!("C{cycle}-R{}-B{number:03}", at.round)).expect("item")
    }

    fn local(item: &ItemId, project: &str, failure: &str) -> String {
        let tree = project.replace('/', "~");
        format!(
            "## {item} in {project}\ntitle: A page is lost\nfailure: {failure}\nrequired: every page comes\nproof: count them\nevidence: code {tree}@main/src/b.rs:9: it stops early\nrepair: read to the end\n"
        )
    }

    /// What was handed on is answered where a search found it in order or has a repair for
    /// it. A claim that was turned down answers nothing.
    #[test]
    fn only_a_repair_or_a_look_answers_what_was_handed_on() {
        let at = place(2, 1);
        let item = ItemId::new("cycle-1.open.b1.repair.1").expect("item");
        let mut round = Round::new(&at, &[APP], &["a"]);
        let answered = |round: &Round| {
            let all = answered(&round.inventory, &round.settlement, &[]);
            all.contains(&item)
        };
        assert!(!answered(&round), "nobody looked");
        round.inventory.coverage.push(Coverage {
            what: Obligation::Carried(item.clone()),
            reviewer: party("epic-generic"),
            assignment: Assignment::whole(),
            result: Examined::Yes {
                evidence: Vec::new(),
            },
        });
        assert!(answered(&round));
        round.inventory.claims[0].carried.insert(item.clone());
        assert!(answered(&round));
        round.settlement.items[0].outcome = Settled::Left;
        assert!(!answered(&round));
    }

    /// Acceptance 3 of #9565.
    #[test]
    fn a_finding_is_picked_by_its_reference_from_two_cycles() {
        let (first, second) = (place(1, 1), place(2, 1));
        let mut all = Round::new(&first, &[APP], &["a", "b"])
            .findings(None)
            .expect("one");
        all.extend(
            Round::new(&second, &[APP], &["c", "d"])
                .findings(None)
                .expect("two"),
        );
        for record in &all {
            let text = write(record).expect("text");
            let read = crate::review_engine::record::read("f", Some(&text), &record.id());
            assert_eq!(read, Ok(Some(record.clone())));
        }
        let name: Reference = "acme/app C2-R1-F2".parse().expect("name");
        let told = named(&all, &name)
            .and_then(|it| it.told.as_ref())
            .expect("told");
        assert_eq!(
            (told.due.failure.as_str(), told.title.as_str()),
            ("d", "Defect 2")
        );
        assert_eq!(told.due.cause, Cause::Item(id(&second, 2)));
        assert_eq!(told.repair, "keep the tail");
        for other in [
            "acme/app C3-R1-F1",
            "acme/app C2-R1-F3",
            "acme/web C2-R1-F1",
        ] {
            assert_eq!(named(&all, &other.parse().expect("name")), None, "{other}");
        }
        for bad in [
            "acme/app",
            "acme/app C1-R1",
            "acme/app C01-R1-F1",
            "acme/app C1-R1-F1-F2",
        ] {
            assert!(bad.parse::<Reference>().is_err(), "{bad}");
        }
    }

    /// Acceptance 4 and 7 of #9565: two projects, each with a finding 1 of its own,
    /// and a defect that needs both.
    #[test]
    fn each_project_is_told_its_own_part() {
        let at = place(1, 1);
        let round = Round::new(&at, &[APP, WEB], &["the app's", "the web's", "both's"]);
        let asked = round.request().expect("asked").text;
        assert!(asked.contains("- `acme/app-web`") && asked.contains("## C1-R1-B003. Defect 3"));
        assert!(
            round
                .findings(None)
                .expect_err("words")
                .contains("has not worded")
        );
        let [app, web, both] = [1, 2, 3].map(|number| id(&at, number));
        let words = [
            local(&app, APP, "the store forgets"),
            local(&web, WEB, "the view is stale"),
            local(&both, APP, "it sends no end mark"),
            local(&both, WEB, "it waits for an end mark"),
        ];
        let locals = round.words(&words.concat()).expect("words");
        let all = round.findings(Some(&locals)).expect("findings");
        let [one, two] = all.as_slice() else {
            panic!("a record for each project");
        };
        let (one, two) = (write(one).expect("text"), write(two).expect("text"));
        assert!(!one.contains("app-web") && !one.contains("app~web") && !one.contains("stale"));
        assert!(!two.contains("acme~app@") && !two.contains("forgets"));
        for settled in ["the app's", "the web's", "both's", "keep the tail"] {
            assert!(
                !one.contains(settled) && !two.contains(settled),
                "{settled}"
            );
        }
        let names: Vec<String> = (all.iter())
            .flat_map(|of| of.findings.iter().map(move |it| (of, it)))
            .filter(|(_, it)| it.defect == both)
            .map(|(of, it)| of.reference(it.number).to_string())
            .collect();
        assert_eq!(names, ["acme/app C1-R1-F2", "acme/app-web C1-R1-F2"]);
        let new = new_defects(&round.settlement);
        assert_eq!(
            (new.critical, new.blocking),
            (0, 3),
            "the defect of both is one"
        );
    }

    #[test]
    fn words_that_would_cross_a_project_are_refused() {
        let at = place(1, 1);
        let round = Round::new(&at, &[APP, WEB], &["a"]);
        let item = id(&at, 1);
        let good = local(&item, APP, "it is lost");
        assert!(round.words(&good).is_ok());
        let web = local(&item, WEB, "it is lost");
        let source = |it| Source::new(Role::Child, it, "", "", String::new()).file();
        // #10638: the files of another project that a reviewer reads tell its name too.
        let web_text = format!("epic/sources/{}", source("acme/app-web#12"));
        let web_patch = web_text
            .replace("sources", "changes")
            .replace(".md", ".patch");
        let own_text = format!("epic/sources/{} asks for it", source("acme/app-web#12"));
        assert!(round.words(&web.replace("it is lost", &own_text)).is_ok());
        for (bad, why) in [
            (
                good.replace("it is lost", "Acme/App-Web waits"),
                "another project",
            ),
            (
                good.replace("acme~app@", "acme~app-web@"),
                "another project",
            ),
            (
                web.replace("it is lost", "acme/app is late"),
                "another project",
            ),
            (
                good.replace("it is lost", &format!("{web_text} asks for it")),
                "another project",
            ),
            (
                good.replace("it is lost", &format!("{web_patch} loses it")),
                "another project",
            ),
            (
                good.replace("acme~app@main/", ""),
                "not in this project's tree",
            ),
            (
                good.replace("in acme/app", "in acme/other"),
                "lands nothing in",
            ),
            (
                good.replace("proof: count them\n", ""),
                "needs a `proof:` line",
            ),
            (
                good.replace("proof:", "judgment:"),
                "begins with no label of the form",
            ),
            (
                good.replace("C1-R1-B001", "C1-R1-B002"),
                "worded for no project",
            ),
            (format!("{good}{good}"), "named twice"),
            (String::new(), "worded for no project"),
        ] {
            let refused = round.words(&bad).expect_err(why);
            assert!(refused.contains(why), "{refused}");
        }
        assert!(round.words(&web).is_ok(), "its own longer name");
        // Each kind of evidence tells whose it is.
        for kind in ["test", "contract", "run"] {
            let evidence = |at: &str| {
                let own = "code acme~app@main/src/b.rs:9";
                good.replace(own, &format!("{kind} {at}"))
            };
            assert!(round.words(&evidence("acme~app@main/tests/b.rs:9")).is_ok());
            let why = round
                .words(&evidence("tests/fees.rb:17"))
                .expect_err("whose?");
            assert!(why.contains("not in this project's tree"), "{kind}: {why}");
        }
        assert!(
            round
                .words(&good.replace("code acme~app@main/src/b.rs:9", "contract acme/app#3"))
                .is_ok()
        );
        assert!(Round::new(&at, &[APP], &["a"]).request().is_none());
        let clean = Round::new(&at, &[APP, WEB], &[]).findings(None);
        assert_eq!(clean.expect("clean").len(), 2);
    }

    /// An epic that lands in one project can be reviewed by texts of another.
    #[test]
    fn one_project_is_told_in_its_own_words_what_others_keep() {
        for closed in ["acme/plans#1", "acme&5", "acme/app#4"] {
            let at = place(1, 1);
            let mut round = Round::new(&at, &[APP], &["the plan says so"]);
            round.closed = vec![closed.to_owned()];
            let why = round.findings(None).expect_err("no words");
            assert!(why.contains("has not worded"), "{why}");
            let asked = round.request().expect("asked").text;
            assert!(asked.contains(&format!("- `{closed}`")), "{asked}");
            let words = local(&id(&at, 1), APP, "it is lost");
            let locals = round.words(&words).expect("words");
            let told = round.findings(Some(&locals)).expect("findings");
            let text = write(&told[0]).expect("text");
            assert!(
                text.contains("it is lost") && !text.contains("the plan"),
                "{text}"
            );
            let other = round.words(&words.replace("it is lost", "acme/plans#1 asks for it"));
            assert_eq!(other.is_err(), closed == "acme/plans#1");
        }
    }

    /// What not everyone in the project can read is named in no way, also where it is the
    /// project's own.
    #[test]
    fn a_closed_issue_of_the_project_is_named_in_no_finding() {
        let at = place(1, 1);
        let mut round = Round::new(&at, &[APP], &["a"]);
        round.closed = vec!["acme/app#4".to_owned(), "acme&5".to_owned()];
        let words = local(&id(&at, 1), APP, "it is lost");
        for said in [
            "acme/app#4 asks for it",
            "as #4 says",
            "sources/acme~app+4.md:3 has it",
            "https://gitlab.com/acme/app/-/issues/4 has it",
            "https://gitlab.com/groups/acme/-/epics/5 has it",
            "acme&5 has it",
        ] {
            let why = round.words(&words.replace("it is lost", said));
            let why = why.expect_err(said);
            assert!(
                why.contains("not everyone in the epic's projects can read"),
                "{why}"
            );
        }
        let cited = "contract acme/app#4: it is asked";
        let evidence = "code acme~app@main/src/b.rs:9: it stops early";
        assert!(round.words(&words.replace(evidence, cited)).is_err());
        for said in ["as #40 and acme/app#41 say", "the 4 pages are lost"] {
            assert!(
                round.words(&words.replace("it is lost", said)).is_ok(),
                "{said}"
            );
        }
    }

    /// Every settled case is worded for a project, and told without its number.
    #[test]
    fn no_settled_case_gets_lost_in_the_wording() {
        let at = place(1, 1);
        let mut round = Round::new(&at, &[APP, WEB], &["a"]);
        let Settled::Repair { condition, .. } = &mut round.settlement.items[0].outcome else {
            panic!("a repair");
        };
        condition.cases = vec!["an empty page".to_owned(), "a cut page".to_owned()];
        let asked = round.request().expect("asked").text;
        assert!(asked.contains("> case: 2: a cut page\n"), "{asked}");
        let words = |project, cases: &str| {
            let words = local(&id(&at, 1), project, "it is lost");
            words.replace("proof:", &format!("{cases}proof:"))
        };
        for (one, other, why) in [
            ("", "", "no project has a `case: 1: ...` line"),
            (
                "case: 1: no row\n",
                "",
                "no project has a `case: 2: ...` line",
            ),
            ("case: no row\n", "case: 2: half\n", "begins with no number"),
            (
                "case: 1: no row\n",
                "case: 3: half\n",
                "begins with no number",
            ),
        ] {
            let refused = round.words(&(words(APP, one) + &words(WEB, other)));
            let refused = refused.expect_err(why);
            assert!(refused.contains(why), "{refused}");
        }
        let all = words(APP, "case: 1: no row\n") + &words(WEB, "case: 2: half: a row\n");
        let locals = round.words(&all).expect("words");
        let told = round.findings(Some(&locals)).expect("findings");
        let cases = told.iter().map(|it| it.findings[0].told.as_ref());
        let cases: Vec<_> = cases.map(|it| &it.expect("told").due.cases[..]).collect();
        assert_eq!(cases, [["no row"], ["half: a row"]]);
    }

    /// What is about security is posted by its name alone.
    #[test]
    fn a_private_finding_has_no_posted_text() {
        let at = place(1, 1);
        let mut round = Round::new(&at, &[APP], &["any user may exploit it", "it is slow", "b"]);
        round.settlement.items[2].finders = vec![finding("epic-security", &at)];
        let all = round.findings(None).expect("findings");
        assert!(
            all[0].findings.iter().all(|it| it.told.is_some()),
            "whole here"
        );
        let public = all[0].public().expect("public");
        let told: Vec<bool> = public.findings.iter().map(|it| it.told.is_some()).collect();
        assert_eq!(told, [false, true, false]);
        let text = write(&public).expect("text");
        assert!(text.contains("C1-R1-B001") && !text.contains("exploit"));
        let mut silent = public;
        silent.findings[0].private = false;
        assert!(
            write(&silent)
                .expect_err("no text")
                .contains("isn't said to be private")
        );
    }

    /// One word of security, wherever it was said of a defect, withholds its text
    /// from every project.
    #[test]
    fn a_defect_is_private_in_every_project_or_in_none() {
        let at = place(1, 1);
        let word = "any user may exploit it".to_owned();
        let private = |round: &Round, web: &str| {
            let item = id(&at, 1);
            let words = local(&item, APP, "it is late") + &local(&item, WEB, web);
            let locals = round.words(&words).expect("words");
            let all = round.findings(Some(&locals)).expect("findings");
            assert_eq!(all.len(), 2);
            let public = all.iter().map(|it| it.public().expect("public"));
            let told: Vec<bool> = public.map(|it| it.findings[0].told.is_none()).collect();
            assert_eq!(told[0], told[1], "one decision");
            told[0]
        };
        let new = || Round::new(&at, &[APP, WEB], &["it is slow"]);
        assert!(!private(&new(), "it is late"));
        assert!(private(&new(), &word), "one project's words");
        let changes: [fn(&mut Round, String); 8] = [
            // Said by a voice that gave way, and by why it did.
            |round, word| {
                round.settlement.items[0]
                    .said
                    .insert(0, said("epic-peer", &word));
            },
            |round, word| round.settlement.items[0].said[0].verdict.changed = Some(word),
            |round, word| round.settlement.items[0].apart = Some(word),
            |round, word| round.inventory.claims[0].at = word,
            |round, word| round.inventory.claims[0].older = Some(word),
            |round, word| round.settlement.items[0].evidence[0].shows = word,
            |round, word| {
                let item = &mut round.settlement.items[0].outcome;
                if let Settled::Repair { condition, .. } = item {
                    condition.proof = word;
                }
            },
            |round, word| {
                if let Settled::Repair { condition, .. } = &mut round.settlement.items[0].outcome {
                    condition.ways.push(word);
                }
            },
        ];
        for (number, change) in changes.iter().enumerate() {
            let mut round = new();
            change(&mut round, word.clone());
            assert!(private(&round, "it is late"), "change {number}");
        }
    }

    /// A defect stays private whenever it is back, however mildly it is told then,
    /// and also when only a later occurrence showed it to be about security.
    #[test]
    fn a_private_defect_stays_private_when_it_is_back() {
        let (first, second, third) = (place(1, 1), place(1, 2), place(2, 1));
        let secret = "any user may exploit it";
        for (one, two) in [(secret, "it is slow"), ("it is slow", secret)] {
            let one = Round::new(&first, &[APP], &[one]);
            let mut told = one.findings(None).expect("first");
            let mut two = Round::new(&second, &[APP], &[two]);
            two.settlement.items[0].known = Some(id(&first, 1));
            two.known = one.earlier(&told).expect("known");
            told.extend(two.findings(None).expect("second"));
            assert!(told[1].findings[0].private);
            let mut three = Round::new(&third, &[APP], &["it is late", "new"]);
            three.settlement.items[0].known = Some(id(&first, 1));
            three.known = one.earlier(&told).expect("known");
            let all = three.findings(None).expect("third");
            let public = all[0].public().expect("public");
            assert_eq!(public.findings[0].told, None);
            assert!(public.findings[1].told.is_some());
        }
    }

    /// The security specialist that repeats a claim word for word is on record in
    /// the inventory alone.
    #[test]
    fn a_defect_that_the_security_specialist_repeats_is_private() {
        let (first, second, third) = (place(1, 1), place(1, 2), place(1, 3));
        let one = Round::new(&first, &[APP], &["it is slow"]);
        let mut told = one.findings(None).expect("first");
        assert!(!one.earlier(&told).expect("known")[0].private);
        let again = |at: &Place| {
            vec![Known {
                kept: false,
                from: finding("epic-security", at),
                claim: claim_ref(&first, 1),
            }]
        };
        let back = |at: &Place| {
            let mut round = Round::new(at, &[APP], &["it is late"]);
            round.settlement.items[0].known = Some(id(&first, 1));
            round
        };
        // In the round where it is back.
        let mut same = back(&second);
        same.known = one.earlier(&told).expect("known");
        same.inventory.known = again(&second);
        assert!(same.findings(None).expect("second")[0].findings[0].private);
        // In a round between.
        let mut two = Round::new(&second, &[APP], &["new"]);
        two.inventory.known = again(&second);
        told.extend(two.findings(None).expect("second"));
        let rounds = [&one, &two].map(|it| (&it.settlement, &it.inventory));
        let known = earlier(&rounds, &told);
        let mut three = back(&third);
        three.known = known.expect("known");
        let private: Vec<bool> = three.known.iter().map(|it| it.private).collect();
        assert_eq!(private, [true, false]);
        assert!(three.findings(None).expect("third")[0].findings[0].private);
    }

    /// What the repair of a private finding left is private in the next cycle, in
    /// words that don't tell it.
    #[test]
    fn a_defect_that_was_handed_on_as_private_is_private() {
        let handed = id(&place(1, 1), 1);
        for (item, private) in [
            (handed.clone(), false),
            (kept_private(&handed).expect("an item"), true),
        ] {
            let mut round = Round::new(&place(2, 1), &[APP], &["it is slow"]);
            round.inventory.claims[0].carried.insert(item);
            let told = round.findings(None).expect("findings");
            assert_eq!(told[0].findings[0].private, private);
            // A claim on what nobody had settled says it itself.
            round.inventory.claims[0].carried.clear();
            round.inventory.claims[0].kept = private;
            let told = round.findings(None).expect("findings");
            assert_eq!(told[0].findings[0].private, private);
        }
    }

    /// Two items of one round may both be the same earlier defect.
    #[test]
    fn one_round_withholds_a_defect_in_each_of_its_items() {
        let (first, second) = (place(1, 1), place(1, 2));
        let one = Round::new(&first, &[APP], &["it is slow"]);
        let known = one.earlier(&one.findings(None).expect("first"));
        let mut two = Round::new(&second, &[APP], &["it is late", "it waits", "new"]);
        two.known = known.expect("known");
        for item in &mut two.settlement.items[..2] {
            item.known = Some(id(&first, 1));
        }
        two.settlement.items[1].finders = vec![finding("epic-security", &second)];
        let all = two.findings(None).expect("second");
        let private: Vec<bool> = all[0].findings.iter().map(|it| it.private).collect();
        assert_eq!(private, [true, true, false]);
    }

    /// Acceptance 5 of #9565: what the voices settle as older is to be
    /// filed in its one project, and anything about security isn't.
    #[test]
    fn an_older_defect_that_was_settled_on_is_filed_in_its_project() {
        let at = place(1, 1);
        let texts = ["it is slow", "any user may exploit it", "late"];
        let mut round = Round::new(&at, &[APP, WEB], &texts);
        for item in &mut round.settlement.items {
            item.outcome = Settled::File;
        }
        for (number, claim) in (1..).zip(&mut round.inventory.claims) {
            claim.from[0].number = number;
            "acme~app@main/src/a.rs:3 and acme~app@main/b/c.py:7".clone_into(&mut claim.at);
        }
        "acme~app-web@main/a.py:1".clone_into(&mut round.inventory.claims[2].at);
        round.searched();
        let older = |round: &Round| settled_to_file(&round.settlement, &round.inventory, &[]);
        let refused = older(&round).expect_err("not these claims");
        assert!(refused.contains("settles other claims"), "{refused}");
        round.bind();
        let all = older(&round).expect("filings");
        let told: Vec<_> = (all.iter())
            .map(|it| (it.private, it.project.as_deref()))
            .collect();
        let own = [
            (false, Some(APP)),
            (true, Some(APP)),
            (false, Some("acme/app-web")),
        ];
        assert_eq!(told, own);
        let files: Vec<&str> = all[0].files.iter().map(String::as_str).collect();
        assert_eq!(files, ["b/c.py", "src/a.rs"]);
        assert!(all[0].older.line.contains("older | not repaired here"));
        // What a voice said counts too.
        let mut said = evidence(APP);
        said.shows = "a credential is printed".to_owned();
        round.settlement.items[0].evidence = vec![said];
        assert!(older(&round).expect("filings")[0].private);
    }

    /// Contract 26 of #10465: an older defect that is an earlier private one, in
    /// words that don't tell it, is private too.
    #[test]
    fn an_older_defect_that_is_a_private_one_come_back_is_private() {
        let (first, second) = (place(1, 1), place(1, 2));
        let one = Round::new(&first, &[APP], &["any user may exploit it"]);
        let known = one
            .earlier(&one.findings(None).expect("findings"))
            .expect("known");
        let mut two = Round::new(&second, &[APP], &["it is slow"]);
        two.settlement.items[0].outcome = Settled::File;
        two.searched();
        two.bind();
        let older = |round: &Round, known: &[_]| {
            settled_to_file(&round.settlement, &round.inventory, known)
        };
        assert!(!older(&two, &known).expect("a new one")[0].private);
        two.settlement.items[0].known = Some(id(&first, 1));
        assert!(older(&two, &known).expect("filings")[0].private);
        let refused = older(&two, &[]).expect_err("not shown");
        assert!(refused.contains("wasn't shown"), "{refused}");
    }

    /// Items of two epics have the same names.
    #[test]
    fn only_the_reviews_own_findings_tell_what_is_private() {
        let at = place(1, 1);
        let one = Round::new(&at, &[APP], &["any user may exploit it"]);
        let elsewhere = Place {
            subject: "acme/app#8".to_owned(),
            ..at
        };
        let other = Round::new(&elsewhere, &[APP], &["it is slow"]);
        let told = other.findings(None).expect("findings");
        let refused = one.earlier(&told).expect_err("another epic's");
        assert!(refused.contains("in no findings of"), "{refused}");
        assert!(
            one.earlier(&one.findings(None).expect("own"))
                .expect("known")[0]
                .private
        );
    }

    /// Acceptance 5 of #9565: a defect that is back is told, and counts once.
    #[test]
    fn a_defect_of_an_earlier_round_counts_once() {
        let (first, second) = (place(1, 1), place(1, 2));
        let one = Round::new(&first, &[APP], &["a", "b"]);
        let mut two = Round::new(&second, &[APP], &["a again", "new"]);
        two.settlement.items[0].known = Some(id(&first, 1));
        two.inventory.known = vec![Known {
            kept: false,
            from: finding("epic-state", &second),
            claim: claim_ref(&first, 2),
        }];
        let count = |of: &Round| new_defects(&of.settlement).blocking;
        assert_eq!((count(&one), count(&two)), (2, 1));
        let mut told = one.findings(None).expect("findings");
        let refused = two.findings(None).expect_err("not shown");
        assert!(refused.contains("which wasn't shown"), "{refused}");
        two.known = one.earlier(&told).expect("known");
        assert!(one.earlier(&[]).expect_err("none").contains("no findings"));
        told.extend(two.findings(None).expect("findings"));
        assert_eq!(told[1].findings[0].first, Some(id(&first, 1)));
        let again = back(&two.inventory, Some(&two.settlement), &[&one.settlement]);
        let all = [(id(&first, 1), false), (id(&first, 2), false)];
        assert_eq!(again, all.into());
        let rounds = [&one, &two].map(|it| (&it.settlement, &it.inventory));
        let known = earlier(&rounds, &told).expect("known");
        let names: Vec<_> = known.into_iter().map(|it| it.id).collect();
        assert_eq!(names, [id(&first, 1), id(&first, 2), id(&second, 2)]);
    }

    /// Acceptance 8 and 10 of #9565, as the projects are told them.
    #[test]
    fn a_defect_that_is_back_is_kept_open_as_it_was() {
        let (first, second, third) = (place(1, 1), place(1, 2), place(2, 1));
        let one = Round::new(&first, &[APP], &["it is slow", "it is late"]);
        let told = one.findings(None).expect("findings");
        let empty = |at: &Place| {
            let mut record = told[0].clone();
            record.place = at.clone();
            record.findings.clear();
            vec![record]
        };
        let back = |it: &ItemId, _: &str| (*it == id(&first, 2)).then_some(false);
        let mut same = empty(&second);
        keep_open(&mut same, &told, back);
        assert_eq!(same[0].findings, [], "it is the same code");
        let mut check = third.clone();
        check.unit = Unit::Repairs {
            cycle: 1,
            check: "repairs".to_owned(),
        };
        // The check of cycle 1 left it, and the search after it finds it again (#10687).
        let known = [told.clone(), {
            let mut left = empty(&check);
            keep_open(&mut left, &told, back);
            left
        }]
        .concat();
        let mut again = empty(&third);
        keep_open(&mut again, &known, back);
        assert_eq!(again[0].findings.len(), 1, "its repair can be in this code");
        for at in [third, check] {
            let mut own = empty(&at);
            for _ in 0..2 {
                keep_open(&mut own, &told, back);
            }
            let [kept] = &own[0].findings[..] else {
                panic!("one finding")
            };
            let was = &told[0].findings[1];
            assert_eq!((kept.number, &kept.defect), (1, &was.defect));
            assert_eq!(kept.told, was.told, "its condition is the same");
            assert_eq!(own[0].check(), Ok(()));
            assert!(own[0].public().expect("public").findings[0].told.is_some());
            // The security specialist repeats it, or it was private elsewhere.
            let mut withheld = empty(&at);
            keep_open(&mut withheld, &told, |_, _| Some(true));
            let public = withheld[0].public().expect("public");
            assert!(public.findings.iter().all(|it| it.told.is_none()));
            let mut other = told.clone();
            other[0].project = "acme/web".to_owned();
            other[0].findings[1].private = true;
            let before = [told.clone(), other].concat();
            let mut withheld = empty(&at);
            keep_open(&mut withheld, &before, back);
            assert!(withheld[0].findings[0].private);
        }
    }

    /// A project's own look at a defect that is back counts for each project that keeps it.
    #[test]
    fn a_defect_that_is_kept_open_stands_alike_in_each_project() {
        let (first, second) = (place(1, 1), place(2, 1));
        let one = Round::new(&first, &[APP], &["it is slow"]);
        let told = one.findings(None).expect("findings");
        let of = |record: &Findings, project: &str, at: &Place| {
            let mut record = record.clone();
            project.clone_into(&mut record.project);
            record.revisions = vec![revision(project)];
            record.place = at.clone();
            record
        };
        let before = [told[0].clone(), of(&told[0], WEB, &first)];
        for private in [false, true] {
            let mut web = of(&told[0], WEB, &second);
            web.findings[0].defect = id(&second, 1);
            web.findings[0].first = Some(id(&first, 1));
            let own = web.findings[0].told.as_mut().expect("told");
            own.due.cause = Cause::Item(id(&second, 1));
            web.findings[0].private = private;
            let mut app = of(&told[0], APP, &second);
            app.findings.clear();
            let mut own = [app, web];
            keep_open(&mut own, &before, |_, _| Some(false));
            for record in &own {
                assert_eq!(record.findings.len(), 1);
                let public = record.public().expect("public");
                assert_eq!(public.findings[0].told.is_none(), private);
            }
        }
    }

    /// A check of the repairs of cycle 1, in which that of the first finding of `one` didn't
    /// hold, and in which something is wrong that a child's review had left.
    fn fell_short(one: &Round, first: &Place) -> Verified {
        let mut check = first.clone();
        check.unit = Unit::Repairs {
            cycle: 1,
            check: "repairs".to_owned(),
        };
        let condition = |number: usize, step: &str, done, why: &str| going_on::Condition {
            finding: format!("{APP} C1-R1-F{number}").parse().expect("a name"),
            step: step.to_owned(),
            done,
            why: why.to_owned(),
        };
        let left = ItemId::new("b1.repair.R1-B005").expect("item");
        Verified {
            noted: Vec::new(),
            place: check,
            revisions: one.inventory.revisions.clone(),
            repairs: vec![Repaired {
                step: "b1".to_owned(),
                prs: vec![format!("{APP}#12")],
                boundaries: Vec::new(),
                private: false,
            }],
            conditions: vec![
                condition(1, "b1", false, "an empty page is lost"),
                condition(2, "b2", true, "it holds"),
            ],
            new: New::default(),
            left: vec![Harm {
                unshown: false,
                due: None,
                defect: left,
                severity: Severity::Blocking,
                private: false,
                findings: Vec::new(),
                why: "the tail is lost at 64 bytes".to_owned(),
                prs: Vec::new(),
                older: false,
            }],
        }
    }

    /// The first of `own` once `check` told it.
    fn told(own: &[Findings], round: &Round, known: &[Findings], check: &Verified) -> Vec<Finding> {
        let mut own = own.to_vec();
        tell(
            &mut own,
            (&round.settlement, &round.inventory),
            known,
            &[(check, false)],
        );
        own.remove(0).findings
    }

    fn why(it: &Finding) -> Vec<String> {
        let all = &it.told.as_ref().expect("told").fell_short;
        all.iter().map(|it| it.why.clone()).collect()
    }

    /// #10649: a finding has what the check said of it: of its own condition, and of what
    /// a child's review had left, by both names that the next cycle can have for it.
    #[test]
    fn a_finding_is_told_why_the_last_repair_fell_short() {
        let (first, next) = (place(1, 1), place(2, 1));
        let one = Round::new(&first, &[APP], &["it is slow", "it is late"]);
        let known = one.findings(None).expect("findings");
        let verified = fell_short(&one, &first);
        let mut of_check = known.clone();
        of_check[0].place = verified.place.clone();
        let own = told(&of_check, &one, &known, &verified);
        assert_eq!(why(&own[0]), ["an empty page is lost"]);
        assert_eq!(why(&own[1]), [""; 0], "its condition is met");
        assert!(own.iter().all(|it| !it.private));
        let mut posted = of_check[0].clone();
        posted.findings = own;
        assert_eq!(posted.public(), of_check[0].public(), "no post changes");
        // Where not everyone can read what the check was given, no issue has its words.
        let mut own = of_check.clone();
        let given = (&one.settlement, &one.inventory);
        tell(&mut own, given, &known, &[(&verified, true)]);
        let said = &own[0].findings[0].told.as_ref().expect("told").fell_short;
        assert_eq!(said[0].why, "an empty page is lost");
        assert!(!said[0].told().contains("an empty page"));

        for name in ["b1.repair.R1-B005", "cycle-1.open.b1.repair.R1-B005"] {
            let mut two = Round::new(&next, &[APP], &["the tail", "other"]);
            let name = ItemId::new(name).expect("item");
            two.inventory.claims[0].carried.insert(name);
            let fresh = two.findings(None).expect("findings");
            let own = told(&fresh, &two, &known, &verified);
            assert_eq!(why(&own[0]), ["the tail is lost at 64 bytes"]);
            assert_eq!(why(&own[1]), [""; 0]);
            assert!(!own[0].private);
            // Its words may tell of the private finding that its step repaired.
            let mut secret = known.clone();
            secret[0].findings[0].private = true;
            assert!(told(&fresh, &two, &secret, &verified)[0].private);
            // So may they where the step is a private one for another reason.
            let mut kept = verified.clone();
            kept.repairs[0].private = true;
            assert!(told(&fresh, &two, &known, &kept)[0].private);
            // Another project isn't told them, and where nobody knows whose they are,
            // they stay private.
            let mut other = fresh.clone();
            other[0].project = WEB.to_owned();
            let own = told(&other, &two, &known, &verified);
            assert_eq!(why(&own[0]), [""; 0]);
            assert!(!own[0].private);
            let mut unknown = verified.clone();
            unknown.repairs.clear();
            for of in [&fresh, &other] {
                let own = told(of, &two, &known, &unknown);
                assert_eq!(why(&own[0]).len(), 1);
                assert!(own[0].private);
            }
        }
        // So may those of another finding of that step, or about an attack or a project.
        for text in [
            "anybody reads the access token without authentication",
            "acme/app-web fails too",
        ] {
            let mut verified = verified.clone();
            verified.revisions.push(revision(WEB));
            assert!(!told(&of_check, &one, &known, &verified)[0].private);
            verified.conditions[0].why = text.to_owned();
            let own = told(&of_check, &one, &known, &verified);
            assert!(own[0].private, "{text}");
        }
    }

    /// What is kept private is known by its marked name too, and told to its project alone.
    #[test]
    fn a_private_item_is_told_why_it_fell_short() {
        let (first, next) = (place(1, 1), place(2, 1));
        let one = Round::new(&first, &[APP], &["it is slow", "it is late"]);
        let known = one.findings(None).expect("findings");
        let verified = fell_short(&one, &first);
        let marked = |it: &str| kept_private(&ItemId::new(it).expect("item")).expect("item");
        let (own, handed) = ("b1.repair.R1-B005", "cycle-1.open.b1.repair.R1-B005");
        let twice = "cycle-1.open.kept-private.b1.repair.R1-B005";
        for (harm, name) in [
            (marked(own), marked(own)),
            (marked(own), ItemId::new(twice).expect("item")),
            (ItemId::new(own).expect("item"), marked(handed)),
        ] {
            let mut two = Round::new(&next, &[APP], &["the tail", "other"]);
            two.inventory.claims[0].carried.insert(name);
            let fresh = two.findings(None).expect("findings");
            let mut kept = verified.clone();
            (kept.left[0].defect, kept.left[0].private) = (harm, true);
            let own = told(&fresh, &two, &known, &kept);
            assert_eq!(why(&own[0]), ["the tail is lost at 64 bytes"]);
            assert!(own[0].private);
            let mut other = fresh;
            other[0].project = WEB.to_owned();
            assert_eq!(why(&told(&other, &two, &known, &kept)[0]), [""; 0]);
        }
    }

    #[test]
    fn a_repeat_by_the_security_specialist_is_told_as_private() {
        let (first, second) = (place(1, 1), place(2, 1));
        let one = Round::new(&first, &[APP], &["it is slow", "it is late", "it is long"]);
        let mut two = Round::new(&second, &[APP], &["new"]);
        let again = |by: &str, number| Known {
            from: finding(by, &second),
            claim: claim_ref(&first, number),
            kept: number == 3,
        };
        // What is kept on this machine is private by whomever it is raised.
        let all = [("epic-security", 1), ("epic-state", 2), ("epic-state", 3)];
        two.inventory.known = all.map(|(by, number)| again(by, number)).into();
        let told = back(&two.inventory, Some(&two.settlement), &[&one.settlement]);
        let all = [
            (id(&first, 1), true),
            (id(&first, 2), false),
            (id(&first, 3), true),
        ];
        assert_eq!(told, all.into());
    }

    /// Nobody prescribes the repair: its author is told every way that a finder named.
    #[test]
    fn a_finding_names_the_finders_ways_to_repair_it() {
        let at = place(1, 1);
        let mut round = Round::new(&at, &[APP], &["a", "b"]);
        for (item, own) in round
            .settlement
            .items
            .iter_mut()
            .zip([&["one", "two"][..], &[]])
        {
            if let Settled::Repair {
                severity,
                condition,
            } = &mut item.outcome
            {
                *severity = Severity::Critical;
                condition.ways = own.iter().map(|it| (*it).to_owned()).collect();
            }
        }
        let all = round.findings(None).expect("findings");
        let repairs: Vec<&str> = (all[0].findings.iter())
            .filter_map(|it| Some(it.told.as_ref()?.repair.as_str()))
            .collect();
        assert_eq!(repairs[0], "one\n\ntwo");
        assert!(repairs[1].contains("chooses how"), "{}", repairs[1]);
        let new = new_defects(&round.settlement);
        assert_eq!((new.critical, new.blocking), (2, 0));
    }
}
