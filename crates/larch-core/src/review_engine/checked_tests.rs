#[cfg(test)]
mod review_engine_checked_tests {
    use super::super::{
        call::{CallId, Duty},
        checked::{Checked, Reach, form, read_answer, smaller, together},
        claims::{Claim, Group, Inventory, Outcome, Sorting},
        conversation::{Began, Conversation, End, Launch, Launched, RunsOn, Terms},
        evidence::Texts,
        figures::{Checks, figures},
        left::Cause,
        material::{Material, Origin, PrChange, Push, files},
        panel::Setup,
        posted::{Answer, answer_comments, conversation_comments, record_comments, restore},
        record::{RecordRef, read, write},
        repairs::{Due, Repairs, answered},
        subject::{
            Assignment, ClaimId, Commit, Digest, FindingRef, ItemId, Party, Place, Revision,
            Severity, Unit,
        },
        verdict::Side,
    };
    use crate::{
        VendorProgram,
        implement_epic::{
            cost::prices::{Billing, Rate},
            rounds::IdComment,
        },
    };
    use std::slice::from_ref;

    fn one_comment(answer: &impl Answer) -> Result<String, String> {
        let comments = answer_comments(answer)?;
        assert_eq!(comments.len(), 1);
        Ok(comments.concat())
    }

    fn commit(digit: char) -> Commit {
        Commit::new(&digit.to_string().repeat(40)).expect("commit")
    }

    fn place(round: u8) -> Place {
        Place {
            subject: "acme/widgets#7".to_owned(),
            unit: Unit::Child {
                step: "7b".to_owned(),
            },
            round,
        }
    }

    fn revisions() -> Vec<Revision> {
        vec![Revision {
            of: "acme/widgets#12".to_owned(),
            base: commit('a'),
            head: commit('c'),
        }]
    }

    fn call() -> CallId {
        CallId {
            place: place(2),
            reviewer: Party::new("child-generic").expect("party"),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty: Duty::Check,
            part: 1,
            attempt: 1,
        }
    }

    fn due(cause: Cause) -> Due {
        Due {
            cause,
            severity: Severity::Critical,
            failure: "a cut file reads as empty".to_owned(),
            required: "it is refused by name".to_owned(),
            cases: Vec::new(),
            proof: "cut the file after each byte".to_owned(),
            evidence: Vec::new(),
        }
    }

    /// Two items that are answered as repaired, and a job that is left.
    fn repairs() -> (Repairs, RecordRef) {
        let item = |id: &str| Cause::Item(ItemId::new(id).expect("item id"));
        let due = [
            due(item("7b-1")),
            due(item("7b-2")),
            due(Cause::Job("CI/test".to_owned())),
        ];
        let fixed = |id: &str| {
            format!(
                "## {id}. fixed in {}\nchange: it asks for the length\nfailed: run checks/1: it fails\ncase 1: test cut: refused\nnearby: none: no other reader\nrecovery: none: it writes nothing\nelsewhere: no other\n",
                commit('c')
            )
        };
        let text = format!(
            "{}{}## job CI/test. left: target: main has it too\n",
            fixed("7b-1"),
            fixed("7b-2")
        );
        let repairs = answered((&place(1), &revisions()), &due, &text, &|_| true).expect("answers");
        let text = write(&repairs).expect("written");
        let named = RecordRef::of(&repairs, &text);
        (repairs, named)
    }

    fn answer(body: &str) -> String {
        format!(
            "I looked.\n<<<IMPLEMENT-EPIC-ANSWER\nheads: ccccccc\nread: src/a.rs\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n"
        )
    }

    fn check(body: &str) -> Result<Checked, String> {
        let (repairs, named) = repairs();
        read_answer(&call(), (&repairs, &named), &revisions(), &answer(body))
            .map_err(|fault| fault.to_string())
    }

    /// #10762: where two finders gave an example each, the repair of one alone isn't done,
    /// and the checker can't pass over the other.
    #[test]
    fn a_repair_of_one_example_alone_is_not_done() {
        let mut both = due(Cause::Item(ItemId::new("7b-1").expect("item id")));
        both.cases = vec!["a cut file".to_owned(), "an empty file".to_owned()];
        let text = format!(
            "## 7b-1. fixed in {}\nchange: it asks for the length\nfailed: run checks/1: it fails\ncase 1: test cut: refused\ncase 2: test empty: refused\nnearby: none: no other reader\nrecovery: none: it writes nothing\nelsewhere: no other\n",
            commit('c')
        );
        let repairs = answered((&place(1), &revisions()), &[both], &text, &|_| true);
        let repairs = repairs.expect("answers");
        let named = RecordRef::of(&repairs, &write(&repairs).expect("written"));
        let says = |body: &str| {
            let text = answer(&format!("{body}\nnew: 0"));
            read_answer(&call(), (&repairs, &named), &revisions(), &text)
                .map_err(|fault| fault.to_string())
        };
        let one = "case 1: holds: refused\ncase 2: fails: it reads";
        let error = says(&format!("## 7b-1. done: refused\n{one}")).expect_err("one fails");
        assert!(error.contains("its case 2 fails"), "{error}");
        let error = says("## 7b-1. done: refused\ncase 1: holds: refused").expect_err("one lacks");
        assert!(error.contains("2 cases, and 1 of them"), "{error}");
        let open = says(&format!("## 7b-1. not done: it reads\n{one}")).expect("a check");
        assert_eq!(open.still_due(&repairs).len(), 1);
        let all = "## 7b-1. done: refused\ncase 1: holds: refused\ncase 2: holds: refused";
        assert_eq!(says(all).expect("a check").still_due(&repairs), []);
    }

    /// [`check`] of a cycle's repairs in an epic's review, of them alone with `only`.
    fn check_with(only: bool, body: &str) -> Result<Checked, String> {
        let (mut repairs, _) = repairs();
        repairs.place.unit = Unit::Repairs {
            cycle: 2,
            check: "repairs".to_owned(),
        };
        repairs.only_repairs = only;
        let named = RecordRef::of(&repairs, &write(&repairs).expect("written"));
        let call = CallId {
            place: repairs.place.clone(),
            ..call()
        };
        let form = form(&repairs, &revisions());
        for offered in [
            "\nchange: <",
            "a line `beside:`",
            "`smaller`",
            "`data`, `private`, `security` or `unusable`",
        ] {
            assert_eq!(form.contains(offered), only, "{form}");
        }
        read_answer(&call, (&repairs, &named), &revisions(), &answer(body))
            .map_err(|fault| fault.to_string())
    }

    /// An answer with one new claim, which says `reach` of where it lies.
    fn raising(reach: &str) -> String {
        format!(
            "## 7b-2. done: refused\n## 7b-1. done: refused\n## new 1. the lock stays\nat: src/a.rs:20\n{reach}After a cut it stays.\nAssumption: none\nRepair: free it\nnew: 1"
        )
    }

    /// #10655: once no search of the epic follows, a new claim says which change brings
    /// it or why it is ultra-serious.
    #[test]
    fn a_claim_beside_the_repairs_is_ultra_serious_or_only_named() {
        let reach =
            |line: &str| check_with(true, &raising(line)).map(|it| it.raised[0].reach.clone());
        assert_eq!(
            reach("change: src/a.rs:9\n"),
            Ok(Some(Reach::Change("src/a.rs:9".to_owned())))
        );
        for ground in ["data", "private", "security", "unusable"] {
            let what = format!("{ground}: src/a.rs:20 shows it");
            let read = reach(&format!("beside: {what}\n"));
            assert_eq!(read, Ok(Some(Reach::Beside(what))));
        }
        assert_eq!(reach("beside: smaller\n"), Ok(Some(Reach::Smaller)));
        for (bad, why) in [
            ("", "neither a `change:` nor a `beside:` line"),
            ("change:\n", "names nothing"),
            ("beside: data\n", "neither `smaller` nor"),
            ("beside: speed: it is slow\n", "neither `smaller` nor"),
            ("change: a.rs:1\nbeside: smaller\n", "says twice"),
        ] {
            let refused = reach(bad).expect_err(bad);
            assert!(refused.contains(why), "{refused}");
        }
        // A check that an earlier larch began, and any other, is asked and read as before.
        let before = check_with(false, &raising("")).expect("read");
        assert_eq!(before.raised[0].reach, None);
    }

    /// The judge gets what may be repaired. One that nobody may read in public stays on
    /// this machine, also where another checker says that a repair brings it.
    #[test]
    fn a_claim_beside_the_repairs_reaches_the_judge_or_is_named() {
        let of = |line: &str| check_with(true, &raising(line)).expect("read");
        let claims = |all: &[Checked]| {
            let place = &all[0].call.place;
            let all = together(place, (all, |_| false), &[])
                .expect("claims")
                .claims;
            let all = all.into_iter().map(|it| (it.beside, it.kept));
            all.collect::<Vec<_>>()
        };
        let data = "data: src/a.rs:20 drops the tail";
        let shown = of(&format!("beside: {data}\n"));
        assert_eq!(claims(&[shown]), [(Some(data.to_owned()), false)]);
        let change = of("change: a.rs:9\n");
        assert_eq!(claims(std::slice::from_ref(&change)), [(None, false)]);
        for ground in ["private", "security"] {
            let hole = of(&format!("beside: {ground}: src/a.rs:20 tells it\n"));
            assert!(claims(std::slice::from_ref(&hole))[0].1);
            let mut peer = hole;
            peer.call.reviewer = Party::new("epic-peer").expect("a party");
            assert_eq!(claims(&[change.clone(), peer]), [(None, true)]);
        }

        let small = of("beside: smaller\n");
        assert_eq!(claims(std::slice::from_ref(&small)), []);
        let named = "src/a.rs:20: the lock stays: After a cut it stays.";
        assert_eq!(smaller(std::slice::from_ref(&small)), [named]);
        // Another checker raised it as a claim: its settlement says what becomes of it.
        assert_eq!(
            smaller(&[small.clone(), change.clone()]),
            Vec::<String>::new()
        );
        // A smaller one at the same place is another defect.
        let mut other = change;
        other.raised[0].text = "The tail is gone.\nRepair: keep it".to_owned();
        assert_eq!(smaller(&[small, other]), [named]);
    }

    const SPLIT: &str = "\
## 7b-2. done: refused at every byte
## 7b-1. not done: an empty tail still passes
  as src/a.rs:9 shows

## new 1. the lock is never released
at: src/a.rs:20
older: main has the same lines

After a refusal the lock stays.
Assumption: none
Repair: let it go on every way out
new: 1";

    /// An incomplete repair stays due under its own condition, and the
    /// regression is a claim for the judge.
    #[test]
    fn an_incomplete_repair_and_a_new_claim_stay_apart() {
        let (repairs, _) = repairs();
        let checked = check(SPLIT).expect("read");
        assert_eq!(checked.still_due(&repairs), repairs.due[..1]);
        assert_eq!(
            checked.verdicts[0].why,
            "an empty tail still passes\n  as src/a.rs:9 shows"
        );
        // Its author is told why, and not of a job that fails at a later commit.
        let mut later = revisions();
        later[0].head = commit('d');
        let mut of_job = checked.clone();
        of_job.verdicts[0].cause = Cause::job("CI/test");
        let job = [due(Cause::job("CI/test"))];
        for (of, due, told) in [(&checked, &repairs.due[..], 1), (&of_job, &job, 0)] {
            assert_eq!(of.missing(due, &revisions()).len(), 1);
            assert_eq!(of.missing(due, &later).len(), told);
        }
        let inventory = checked.inventory(&[]).expect("inventory");
        assert_eq!(inventory.sorting, Sorting::Pending);
        assert_eq!(inventory.claims.len(), 1);
        assert_eq!(inventory.claims[0].at, "src/a.rs:20");
        assert_eq!(
            inventory.claims[0].older.as_deref(),
            Some("main has the same lines")
        );
        assert_eq!(
            inventory.claims[0].texts,
            [
                "After a refusal the lock stays.\nAssumption: none\nRepair: let it go on every way out"
            ]
        );
        assert_eq!(
            check(SPLIT)
                .expect("again")
                .inventory(&[])
                .expect("inventory"),
            inventory
        );
        write(&inventory).expect("an inventory its reader takes");
        let text = write(&checked).expect("written");
        assert_eq!(read("check", Some(&text), &call()), Ok(Some(checked)));
    }

    /// It is redacted as it is read, and comes back from its comment whole.
    #[test]
    fn a_check_comes_back_from_its_comment() {
        let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        let split = SPLIT.replace("the lock stays", &format!("it logs {token}"));
        let checked = check(&split).expect("read");
        assert!(!write(&checked).expect("written").contains(&token));
        let body = one_comment(&checked).expect("comment");
        let mut conversation = Conversation::new(&checked.call);
        let on = RunsOn {
            setup: Setup {
                cli: VendorProgram::Codex,
                model: "m".to_owned(),
                effort: None,
            },
            account: "own".to_owned(),
            billing: Billing::Metered,
        };
        conversation.plan(&checked.call, &on).expect("planned");
        let terms = Terms {
            session: "s-1",
            run: "run-1",
            at: "2026-01-01T00:00:00Z",
            rate: Rate {
                input: 1,
                output: 1,
                cache_read: 1,
                write_5m: 1,
                write_1h: 1,
                long: None,
            },
        };
        conversation.start(&checked.call, terms).expect("started");
        (conversation.end(&checked.call, End::Answered, None)).expect("ended");
        let conversation = conversation_comments(&conversation).expect("a conversation");
        let comments = [body, conversation.concat()].map(|body| IdComment {
            id: "1".to_owned(),
            author: "me".to_owned(),
            body,
        });
        let place = &checked.call.place;
        let restored = restore(&place.subject, &place.unit, &comments, &["me"]);
        assert_eq!(restored.skipped, [""; 0]);
        assert_eq!(restored.checks.values().collect::<Vec<_>>(), [&checked]);
        let mark = format!("-----BEGIN {} KEY-----", "PRIVATE");
        let refused = check(&SPLIT.replace("the lock stays", &mark));
        assert!(refused.expect_err("a key").contains("private key"));
    }

    /// A claim's reference leads to the check that raised it, and to no other.
    #[test]
    fn a_claim_of_a_check_resolves_to_the_checkers_own_text() {
        let checked = check(SPLIT).expect("read");
        let inventory = checked.inventory(&[]).expect("inventory");
        let name = &inventory.claims[0].from[0];
        let texts = Texts::of([], [&checked]).expect("texts");
        let source = texts.resolve(name).expect("there");
        assert_eq!(source.text, checked.raised[0].text);
        assert_eq!(source.revisions, checked.revisions);
        let mut other = checked.clone();
        other.revisions[0].head = commit('e');
        for left in [&[][..], &[other]] {
            let texts = Texts::of([], left).expect("texts");
            let why = texts.resolve(name).expect_err("the check is gone");
            assert!(
                why.contains("child-generic-1") && why.contains("missing"),
                "{why}"
            );
        }
    }

    #[test]
    fn a_check_with_nothing_new_leaves_nothing_due() {
        let checked = check("## 7b-1. done: a\n## 7b-2. done: b\nnew: 0").expect("read");
        assert_eq!(checked.still_due(&repairs().0), []);
        let inventory = checked.inventory(&[]).expect("inventory");
        assert_eq!(inventory.claims, []);
        assert_ne!(inventory.sorting, Sorting::Pending, "no judge is needed");
        write(&inventory).expect("an inventory its reader takes");
        let mut foreign = checked;
        foreign.repairs.place.subject = "acme/widgets#8".to_owned();
        foreign.inventory(&[]).expect_err("of another review");
        Texts::of([], [&foreign]).expect_err("of another review");
    }

    #[test]
    fn an_answer_that_misses_or_adds_something_is_refused() {
        for (body, fault) in [
            ("## 7b-1. done: a\nnew: 0", "not judged: 7b-2"),
            (
                "## 7b-1. done: a\n## 7b-1. done: a\nnew: 0",
                "7b-1 is judged twice",
            ),
            ("## 7b-1. perhaps\nnew: 0", "neither `done: `"),
            (
                "## 7b-1. done: a\n## job CI/test. done: a\nnew: 0",
                "is no repair checked",
            ),
            (
                "## 7b-1. done: a\n## 7b-2. done: b\nnew: 1",
                "differs from the 0 new claims",
            ),
            ("## 7b-1. done: a\n## 7b-2. done: b", "no `new: <count>`"),
            ("## 7b-1. done:  \n## 7b-2. done: b\nnew: 0", "7b-1"),
            (
                "## 7b-1. done: a\n## 7b-2. done: b\n## new 2. x\nnew: 1",
                "not numbered",
            ),
            (
                "## 7b-1. done: a\n## 7b-2. done: b\n## new 1. x\ntext\nnew: 1",
                "new claim 1",
            ),
            ("so\n## 7b-1. done: a\nnew: 0", "text before"),
            ("unread: answers.md, it is empty", "you could not read"),
            (
                "## 7b-1. done: a\nunread: src/a.rs, it is cut\n## 7b-2. done: b\nnew: 0",
                "you could not read",
            ),
            (
                "## 7b-1. done: a\n## 7b-2. done: b\n## new 1. x\nat: a:1\ntext\nRepair: y\nnew: 1",
                "new claim 1 has no `Assumption:` line",
            ),
            ("new: 0", "not judged: 7b-1, 7b-2"),
        ] {
            let why = check(body).expect_err(body);
            assert!(why.contains(fault), "{body}: {why}");
        }
        let (repairs, named) = repairs();
        let other = answer(SPLIT).replace("ccccccc", "ddddddd");
        assert!(read_answer(&call(), (&repairs, &named), &revisions(), &other).is_err());
        assert!(read_answer(&call(), (&repairs, &named), &revisions(), "I looked.").is_err());
    }

    #[test]
    fn the_form_names_every_repair_and_no_job_that_was_left() {
        let (repairs, _) = repairs();
        let form = form(&repairs, &revisions());
        assert!(form.contains(&format!("heads: {}\n", commit('c'))));
        assert!(form.contains("## 7b-1. <done or not done>") && form.contains("## 7b-2. "));
        assert!(!form.contains("CI/test"));
        assert!(form.contains("\nAssumption: <") && form.contains("\nRepair: <"));
    }

    /// The files of a check whose session is resumed or begins as `began`.
    fn staged(resume: bool, began: Began, refused: Option<&str>) -> Vec<(String, String)> {
        let (repairs, _) = repairs();
        let [now] = &revisions()[..] else {
            panic!("one PR");
        };
        let change = PrChange {
            reviewed: Revision {
                head: commit('b'),
                ..now.clone()
            },
            now: now.clone(),
            goes_on: true,
            pushes: vec![Push {
                head: commit('c'),
                commits: vec![
                    (Origin::Target, commit('d'), "theirs".to_owned()),
                    (Origin::Own, commit('c'), "the repair".to_owned()),
                ],
            }],
            files: vec![
                (Origin::Own, "src/a.rs".to_owned()),
                (Origin::Target, "docs/x.md".to_owned()),
            ],
            own: "own".to_owned(),
            target: "theirs".to_owned(),
            resolutions: String::new(),
        };
        let review = [("diff-1.patch".to_owned(), "the whole".to_owned())];
        let material = Material {
            note: "the note",
            directions: "",
            repairs: &repairs,
            changes: &[change],
            review: &review,
            before: &[discarded()],
        };
        let launch = Launch {
            runs_on: RunsOn {
                setup: Setup {
                    cli: VendorProgram::Codex,
                    model: "m".to_owned(),
                    effort: None,
                },
                account: "a".to_owned(),
                billing: Billing::Metered,
            },
            resume: resume.then(|| "s1".to_owned()),
            began,
            unseen: if began == Began::StandIn {
                vec![Launched {
                    call: call(),
                    launch: 1,
                }]
            } else {
                Vec::new()
            },
        };
        files(&material, &launch, refused)
    }

    /// A round in which the proposer alone raised something, and the judge
    /// discarded it.
    fn discarded() -> Inventory {
        let id = ClaimId::new("B007").expect("claim id");
        Inventory {
            place: place(1),
            revisions: revisions(),
            answered: Vec::new(),
            coverage: Vec::new(),
            claims: vec![Claim {
                id: id.clone(),
                title: "the name is long".to_owned(),
                at: "src/a.rs:9".to_owned(),
                texts: vec!["it wraps\n# twice".to_owned()],
                from: vec![FindingRef {
                    place: place(1),
                    finder: Party::new("child-proposer").expect("party"),
                    assignment: Assignment::new("whole").expect("assignment"),
                    number: 1,
                    record: Digest::of("its findings"),
                }],
                older: None,
                beside: None,
                carried: std::collections::BTreeSet::new(),
                kept: false,
            }],
            known: Vec::new(),
            sorting: Sorting::Ended {
                calls: Vec::new(),
                groups: vec![Group {
                    claims: vec![id],
                    outcome: Outcome::tested(Side::Leave),
                }],
            },
        }
    }

    fn file<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
        let found = files.iter().find(|(of, _)| of == name);
        found.map_or_else(|| panic!("no {name}"), |(_, text)| text)
    }

    /// #9830's item 4.
    #[test]
    fn a_checker_gets_everything_whether_its_session_goes_on_or_begins() {
        for (resume, began, says) in [
            (true, Began::First, "in this conversation"),
            (false, Began::Lost, "can't be continued"),
            (false, Began::OtherAccount, "Another session"),
            (false, Began::StandIn, "You stand in"),
        ] {
            let files = staged(resume, began, None);
            let brief = file(&files, "brief.md");
            assert!(brief.contains(says), "{brief}");
            assert_eq!(brief.contains("as a new reviewer does"), !resume);
            assert!(brief.contains("## 7b-1. <done or not done>"));
            let earlier = "- `earlier/check-2-1-child-generic.md`, by child-generic";
            assert_eq!(brief.contains(earlier), began == Began::StandIn);
            assert!(!brief.contains("could not be read"));
            assert!(brief.contains("the most serious first") && brief.contains("`unread: <"));
            assert!(file(&files, "settled.md").contains("required: it is refused by name"));
            assert!(file(&files, "answers.md").contains("## 7b-2. fixed in"));
            assert_eq!(
                file(&files, "raised.md"),
                "# Round 1\n\n## B007. the name is long\n\nat: src/a.rs:9\ndecision: leave: leave, moderate. src/a.rs:1 shows it / leave, moderate. src/a.rs:1 shows it\ntext: it wraps\n  # twice\n\n"
            );
            assert_eq!(file(&files, "review/diff-1.patch"), "the whole");
            assert_eq!(file(&files, "target-1.patch"), "theirs");
            let since = file(&files, "revisions.md");
            for line in [
                format!("reviewed: {}", commit('b')),
                format!("now: {}", commit('c')),
                format!("## Push 1: {}", commit('c')),
                format!("- target {} theirs", commit('d')),
                "- own src/a.rs".to_owned(),
                "- target docs/x.md".to_owned(),
            ] {
                assert!(since.contains(&line), "{line}: {since}");
            }
        }
        let again = staged(true, Began::First, Some("not judged: 7b-2"));
        assert!(file(&again, "brief.md").contains("could not be read: not judged: 7b-2."));
    }

    /// The judge gets a check's new claims and not the repair that isn't done.
    /// Of three decisions only the kept claim is taken up, and none of them
    /// changes what is due.
    #[test]
    fn the_judge_decides_new_claims_and_no_repair() {
        let (repairs, _) = repairs();
        let claim = |number: u8| {
            format!(
                "## new {number}. defect {number}\nat: src/a.rs:{number}\nit breaks\nAssumption: none\nRepair: mend it\n"
            )
        };
        let body = format!(
            "## 7b-1. not done: an empty tail still passes\n## 7b-2. done: b\n{}{}{}new: 3",
            claim(1),
            claim(2),
            claim(3)
        );
        let checked = check(&body).expect("read");
        let mut judged = checked.inventory(&[]).expect("inventory");
        let titles: Vec<&str> = judged.claims.iter().map(|it| it.title.as_str()).collect();
        assert_eq!(titles, ["defect 1", "defect 2", "defect 3"]);
        assert_eq!(judged.sorting, Sorting::Pending);
        let sides = [Side::Repair, Side::File, Side::Leave];
        let groups = (judged.claims.iter().zip(sides))
            .map(|(claim, side)| Group {
                claims: vec![claim.id.clone()],
                outcome: Outcome::tested(side),
            })
            .collect();
        judged.sorting = Sorting::Ended {
            calls: vec![CallId {
                reviewer: Party::new("child-generic").expect("party"),
                duty: Duty::Position,
                ..call()
            }],
            groups,
        };
        write(&judged).expect("an inventory its reader takes");
        let role = Party::new("child-generic").expect("party");
        let figures = figures(
            from_ref(&repairs),
            (from_ref(&checked), from_ref(&checked)),
            &[judged],
        )
        .expect("figures");
        assert_eq!(figures.roles[&role].regressions, 1);
        assert_eq!(checked.still_due(&repairs), repairs.due[..1]);
    }

    /// #9830's figures, against a count by hand: in round 2 the first repair
    /// falls short and two claims come up, one of them older. A second part of
    /// that check raises the same two. Round 3 finds both repairs done.
    #[test]
    fn the_figures_agree_with_a_hand_count() {
        let (first, named) = repairs();
        let mut second = check(SPLIT).expect("round 2");
        let mut newer = second.raised[0].clone();
        newer.older = None;
        // Another defect: two of the same place and text would be one claim.
        newer.title.push_str(", newly");
        second.raised.push(newer);
        let mut part = second.clone();
        part.call.part = 2;
        let judged = [&second, &part].map(|check| {
            let mut judged = check.inventory(&[]).expect("inventory");
            let groups = judged.claims.iter().map(|claim| Group {
                claims: vec![claim.id.clone()],
                outcome: Outcome::tested(Side::Repair),
            });
            judged.sorting = Sorting::Ended {
                calls: Vec::new(),
                groups: groups.collect(),
            };
            judged
        });
        let mut third = second.clone();
        third.call.place = place(3);
        third.repairs = named;
        third.raised.clear();
        for verdict in &mut third.verdicts {
            verdict.done = true;
        }
        let mut conflict = first.clone();
        conflict.place = place(2);
        conflict.due[0].cause = Cause::Conflict(commit('e'));
        conflict.due.truncate(1);
        conflict.answers.truncate(1);
        let mut replaced = part.clone();
        replaced.raised[1].text = "another".to_owned();
        let without = [second.clone(), replaced, third.clone()];
        let why = figures(&[], (&without, &without), &judged).expect_err("a check is gone");
        assert!(
            why.contains("child-generic-2") && why.contains("missing"),
            "{why}"
        );
        let checks = [second, part, third];
        let figures = figures(&[first, conflict], (&checks, &checks), &judged).expect("figures");
        // The job that main has too, and the conflict.
        assert_eq!((figures.target, figures.infrastructure), (2, 0));
        let role = Party::new("child-generic").expect("party");
        assert_eq!(figures.roles.len(), 1);
        assert_eq!(
            figures.roles[&role],
            Checks {
                repaired: 2,
                reopened: 1,
                regressions: 2,
                additional_rounds: 1,
            }
        );
    }

    /// The repairs that a check names come back by that very name.
    #[test]
    fn a_checks_repairs_come_back_by_their_reference() {
        let (repairs, named) = repairs();
        let checked = check(SPLIT).expect("read");
        assert_eq!(checked.needs(), [&named]);
        let (name, bodies) = record_comments(&repairs, "acme/app").expect("comments");
        assert_eq!(name, named);
        let comment = |body: String| IdComment {
            id: "1".to_owned(),
            author: "me".to_owned(),
            body,
        };
        let place = &named.place;
        let read_back = |body| restore(&place.subject, &place.unit, &[comment(body)], &["me"]);
        let restored = read_back(bodies.concat());
        assert!(restored.holds(&named), "{:?}", restored.skipped);
        let text = restored.records.get(&named.file()).map(String::as_str);
        assert_eq!(named.resolve::<Repairs>("repairs", text), Ok(repairs));
        let other = read_back(bodies.concat().replacen("ccccccc", "ddddddd", 1));
        assert!(!other.holds(&named) && other.skipped.len() == 1);

        // A cycle's are there for the check of them, which has a unit of its own.
        let mut of_cycle = named.resolve::<Repairs>("repairs", text).expect("there");
        of_cycle.place.unit = Unit::Epic { cycle: 1 };
        let (name, bodies) = record_comments(&of_cycle, "acme/app").expect("comments");
        let check = |cycle| Unit::Repairs {
            cycle,
            check: "7b".to_owned(),
        };
        let read_back = |unit| {
            let comments = [comment(bodies.concat())];
            restore(&place.subject, &unit, &comments, &["me"]).holds(&name)
        };
        assert!(read_back(check(1)) && !read_back(check(2)));
    }
}
