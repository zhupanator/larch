#[cfg(test)]
mod review_engine_repairs_tests {
    use super::super::{
        left::Cause,
        record::{read, write},
        repairs::{
            Answer, Because, Due, Repairs, Shown, answered, asked, contested, form, refusal,
        },
        settled::{Condition, Item, Settled},
        subject::{
            ClaimId, ClaimRef, Commit, Evidence, EvidenceKind, ItemId, Place, Revision, Severity,
            Unit,
        },
    };

    fn commit(digit: char) -> Commit {
        Commit::new(&digit.to_string().repeat(40)).expect("commit")
    }

    fn place() -> Place {
        Place {
            subject: "acme/widgets#7".to_owned(),
            unit: Unit::Child {
                step: "7b".to_owned(),
            },
            round: 1,
        }
    }

    fn revisions() -> Vec<Revision> {
        vec![Revision {
            of: "acme/widgets#12".to_owned(),
            base: commit('a'),
            head: commit('c'),
        }]
    }

    fn item(cases: &[&str]) -> Due {
        Due {
            cause: Cause::Item(ItemId::new("7b-1").expect("item id")),
            severity: Severity::Critical,
            failure: "a cut file reads as empty".to_owned(),
            required: "a cut file is refused by name\n## and never read".to_owned(),
            cases: cases.iter().map(|case| (*case).to_owned()).collect(),
            proof: "cut the file after each byte".to_owned(),
            evidence: Vec::new(),
        }
    }

    fn job(name: &str) -> Due {
        Due {
            cause: Cause::Job(name.to_owned()),
            severity: Severity::Blocking,
            failure: "missing field `x`".to_owned(),
            required: "the tests pass".to_owned(),
            cases: Vec::new(),
            proof: "the tests pass".to_owned(),
            evidence: Vec::new(),
        }
    }

    const COMPLETE: &str = "\
## 7b-1. fixed in cccccccccccccccccccccccccccccccccccccccc

change: the reader took a short read for the end
  and now asks for the length
failed: run checks/3: the test fails without the repair
case 1: test reads_a_cut_file: refused at every byte
case 1: run checks/4: the test passes
case 2: test reads_an_empty_file: still reads as nothing
nearby: code src/b.rs:9: the other reader asks for the length too
recovery: test a_stop_while_writing: the old file stays
elsewhere: every caller of `read`: none other took a short read
";

    fn read_all(due: &[Due], text: &str) -> Result<Repairs, Vec<String>> {
        answered((&place(), &revisions()), due, text, &|given| {
            *given == commit('c')
        })
    }

    /// The faults of `text`, on one line.
    fn faults(due: &[Due], text: &str) -> String {
        read_all(due, text).expect_err("a refusal").join("; ")
    }

    #[test]
    fn a_filled_form_is_read_as_the_answers() {
        let due = [item(&["cut", "empty"]), job("build.x")];
        let mut filled = form(&due);
        for (blank, given) in [
            ("<full commit id>", "c".repeat(40)),
            (
                "<test, contract, code or run> <where>",
                "run checks/3".to_owned(),
            ),
            ("<file>:<line>", "src/b.rs:9".to_owned()),
            ("<its name>", "reads_a_cut_file".to_owned()),
        ] {
            filled = filled.replace(blank, &given);
        }
        let filled = filled.replace(['<', '>'], "");
        let repairs = read_all(&due, &filled).expect("the form is what is read");
        assert_eq!(repairs.answers.len(), 2);
    }

    #[test]
    fn a_complete_answer_is_read_and_carries_its_evidence() {
        let due = [item(&["cut", "empty"])];
        let repairs = read_all(&due, COMPLETE).expect("complete");
        let Answer::Fixed(fix) = &repairs.answers[0] else {
            panic!("a repair");
        };
        assert_eq!(fix.commit, commit('c'));
        assert_eq!(
            fix.change,
            "the reader took a short read for the end\nand now asks for the length"
        );
        assert_eq!(fix.cases[0].len(), 2);
        assert!(fix.evidence().contains(&Evidence {
            kind: EvidenceKind::Test,
            reference: "a_stop_while_writing".to_owned(),
            shows: "the old file stays".to_owned(),
        }));
        assert_eq!(read_all(&due, &repairs.text()), Ok(repairs.clone()));
        let text = write(&repairs).expect("written");
        assert_eq!(read("repairs", Some(&text), &place()), Ok(Some(repairs)));
    }

    /// #9830's item 5: the answer is refused with the item named.
    #[test]
    fn an_answer_without_its_evidence_is_refused_by_name() {
        let due = [item(&["cut", "empty"])];
        for (part, fault) in [
            ("change: ", "7b-1 needs one `change:` line"),
            ("failed: ", "7b-1 has no evidence for `failed`"),
            ("case 2: ", "7b-1 has no evidence for `case 2`"),
            ("nearby: ", "7b-1 has no evidence for `nearby`"),
            ("recovery: ", "7b-1 has no evidence for `recovery`"),
            ("elsewhere: ", "7b-1 needs one `elsewhere:` line"),
        ] {
            let kept = COMPLETE.lines().filter(|line| !line.starts_with(part));
            let text = kept.collect::<Vec<_>>().join("\n");
            assert!(faults(&due, &text).contains(fault), "{part}");
        }
        assert_eq!(faults(&due, ""), "7b-1 has no answer");
        assert!(faults(&due, &COMPLETE.replace("run checks/3: ", "I saw ")).contains("`failed`"));
        assert!(faults(&due, &COMPLETE.replace("case 2", "case 3")).contains("no `case 3`"));
        assert!(faults(&due, &format!("{COMPLETE}{COMPLETE}")).contains("answered twice"));
        assert!(
            faults(&due, &format!("{COMPLETE}\n## 7b-9. fixed in x\n"))
                .contains("`7b-9. fixed in x` answers nothing that was asked")
        );
    }

    #[test]
    fn a_repair_is_a_commit_since_the_reviewed_head() {
        let due = [item(&["cut", "empty"])];
        let old = COMPLETE.replace(commit('c').as_str(), commit('b').as_str());
        assert!(faults(&due, &old).contains("is no commit since the reviewed head"));
        let short = COMPLETE.replace(commit('c').as_str(), "ccccccc");
        assert!(faults(&due, &short).contains("7b-1: `ccccccc` is no "));
    }

    #[test]
    fn a_repair_without_a_test_says_why() {
        let due = [item(&["cut", "empty"])];
        let untested = COMPLETE.replace("case 1: test", "case 1: code");
        let untested = untested.replace("case 2: test", "case 2: contract");
        assert!(faults(&due, &untested).contains("7b-1 is shown by no test"));
        let said = format!("{untested}no test: a text for a person\n");
        assert!(read_all(&due, &said).is_ok());
        assert!(faults(&due, &format!("{untested}no test:\n")).contains("reason for no test"));
    }

    #[test]
    fn a_part_that_does_not_apply_needs_its_reason() {
        let due = [item(&["cut", "empty"])];
        let line = "recovery: test a_stop_while_writing: the old file stays";
        let none = COMPLETE.replace(line, "recovery: none: it writes nothing");
        let repairs = read_all(&due, &none).expect("a reason");
        let Answer::Fixed(fix) = &repairs.answers[0] else {
            panic!("a repair");
        };
        assert_eq!(
            fix.recovery,
            Shown::Not {
                why: "it writes nothing".to_owned()
            }
        );
        assert!(faults(&due, &COMPLETE.replace(line, "recovery: none:")).contains("recovery"));
    }

    #[test]
    fn a_failure_with_no_cases_is_itself_the_case() {
        let due = [item(&[])];
        assert!(asked(&due).contains("case 1: a cut file reads as empty\n"));
        assert!(asked(&due).contains("\n  ## and never read\n"));
        let one = COMPLETE.replace("case 2", "case 1");
        assert!(read_all(&due, &one).is_ok());
    }

    #[test]
    fn a_heading_or_label_in_a_fence_is_text() {
        let due = [item(&["cut", "empty"])];
        let text = COMPLETE.replace(
            "  and now",
            "```\n## 7b-2. fixed in x\nelsewhere: no\n```\n  and now",
        );
        let repairs = read_all(&due, &text).expect("read");
        let Answer::Fixed(fix) = &repairs.answers[0] else {
            panic!("a repair");
        };
        assert!(fix.change.contains("## 7b-2. fixed in x\nelsewhere: no"));
    }

    /// #10500's faults: a group's name is any line, and it can be left, whole
    /// or in part. A settled item can't.
    #[test]
    fn a_job_can_be_left_and_an_item_cannot() {
        let due = [job("a::b / c"), job("a::b / c. d")];
        let fixed = COMPLETE.replace("case 2", "case 1");
        let fixed = fixed.replace("## 7b-1.", "## job a::b / c.");
        let text = format!(
            "## job a::b / c. d. left: infrastructure: the runner died\n{fixed}left: two of them, for the next push\n"
        );
        let repairs = read_all(&due, &text).expect("read");
        assert_eq!(
            repairs.answers[1],
            Answer::Left {
                because: Because::Infrastructure,
                why: "the runner died".to_owned()
            }
        );
        let Answer::Fixed(fix) = &repairs.answers[0] else {
            panic!("a repair");
        };
        assert_eq!(fix.left.as_deref(), Some("two of them, for the next push"));
        assert_eq!(read_all(&due, &repairs.text()), Ok(repairs));

        let item = [item(&["cut", "empty"])];
        assert_eq!(
            faults(&item, "## 7b-1. left: unrepaired: later\n"),
            "7b-1 can't be left"
        );
        assert!(faults(&item, &format!("{COMPLETE}left: a part\n")).contains("left in part"));
        assert!(faults(&due[..1], "## job a::b / c. left: later\n").contains("no known reason"));
        assert!(faults(&[job("a\nb")], "").contains("has no answer"));
    }

    #[test]
    fn a_long_refusal_says_how_much_it_leaves_out() {
        let due: Vec<Due> = (0..300).map(|at| job(&format!("group {at}"))).collect();
        let text = refusal(&read_all(&due, "").expect_err("no answers"));
        assert_eq!(text.lines().count(), 21);
        assert!(text.ends_with("and 280 more\n"), "{text}");
        assert_eq!(refusal(&["one".to_owned()]), "one\n");
    }

    /// A request has the condition of its item and what it was settled on.
    #[test]
    fn a_settled_item_says_what_its_repair_must_achieve() {
        let mut settled = Item {
            id: ItemId::new("7b-1").expect("item id"),
            claims: vec![ClaimRef {
                place: place(),
                claim: ClaimId::new("B001").expect("claim id"),
            }],
            finders: Vec::new(),
            outcome: Settled::Repair {
                severity: Severity::Blocking,
                condition: Condition {
                    failure: "a cut file reads as empty".to_owned(),
                    required: "refuse it by name".to_owned(),
                    cases: Vec::new(),
                    proof: "cut it".to_owned(),
                    ways: Vec::new(),
                },
            },
            evidence: vec![Evidence {
                kind: EvidenceKind::Run,
                reference: "crash_run".to_owned(),
                shows: "the tail is gone\n## for good".to_owned(),
            }],
            said: Vec::new(),
            apart: None,
            known: None,
        };
        let due = Due::of(&settled).expect("a repair");
        assert_eq!(due.required, "refuse it by name");
        let evidence = "settled on: run crash_run: the tail is gone\n  ## for good\n";
        assert!(asked(&[due]).contains(evidence));
        settled.outcome = Settled::Left;
        assert_eq!(Due::of(&settled), None);
    }

    /// The owner contests items alone, each with a fact, and repairs nothing with it.
    #[test]
    fn a_contest_names_items_and_facts_alone() {
        let due = [item(&["cut"]), job("CI/test")];
        let name = due[0].cause.to_string();
        let one = format!("## {name}. contested: src/a.rs:9 refuses it\nbefore the write\n");
        let all = contested(&due, &one).expect("a contest").expect("taken");
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].fact, "src/a.rs:9 refuses it\nbefore the write");
        for (text, why) in [
            (format!("## {name}. contested:\n"), "without a fact"),
            (format!("{one}{one}"), "contested twice"),
            (
                format!("{one}## job CI/test. contested: src/a.rs:9"),
                "only a settled item",
            ),
            (
                format!("{one}## job CI/test. left: target: it is red there"),
                "contest first",
            ),
        ] {
            let faults = contested(&due, &text).expect("a contest").expect_err(&text);
            assert!(faults.concat().contains(why), "{faults:?}");
        }
        assert_eq!(
            contested(&due, &form(&due)),
            None,
            "an answer is no contest"
        );
    }

    /// The owner's brief shows a form that is taken as it stands.
    #[test]
    fn the_form_in_the_owners_brief_is_complete() {
        let brief = include_str!("../../../../skills/implement-epic/references/v3/owner.md");
        let (_, part) = brief.split_once("\n## Repairs\n").expect("the part");
        let (_, form) = part.split_once("```text\n").expect("a fence");
        let (form, _) = form.split_once("```").expect("its end");
        let form = form.replace("<full commit id>", commit('c').as_str());
        let due = [item(&["cut", "empty"]), job("<name>")];
        let repairs = read_all(&due, &form).expect("complete");
        assert!(matches!(repairs.answers[1], Answer::Left { .. }));
    }
}
