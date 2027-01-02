//! What the three are asked about a harm that is left (#9568).
#[cfg(test)]
mod asked_tests {
    use super::super::{
        left::Cause,
        localizing::Audience,
        remedies::{Choice, Inventory, Judgment, Landed, Open, Question, Weighed, chosen, plans},
        repairs::Due,
        subject::{ItemId, Party, Severity},
    };
    use crate::implement_epic::{
        grand_review::{Finding, Told},
        panel_answer::{CLOSE, OPEN},
    };

    fn open(name: &str, project: &str) -> Open {
        let defect = ItemId::new(name).expect("item");
        Open {
            project: project.to_owned(),
            unworded: false,
            finding: Finding {
                number: 1,
                first: None,
                severity: Severity::Blocking,
                private: false,
                told: Some(Box::new(Told {
                    title: format!("title of {name}"),
                    due: Due {
                        cause: Cause::Item(defect.clone()),
                        severity: Severity::Blocking,
                        failure: "it stops".to_owned(),
                        required: "it goes on".to_owned(),
                        cases: Vec::new(),
                        proof: "a test".to_owned(),
                        evidence: Vec::new(),
                    },
                    repair: "try again".to_owned(),
                    fell_short: Vec::new(),
                })),
                defect,
            },
        }
    }

    fn landed(pr: &str, project: &str, below: &[&str]) -> Landed {
        Landed {
            pr: pr.to_owned(),
            project: project.to_owned(),
            step: "a1".to_owned(),
            below: below.iter().map(|it| (*it).to_owned()).collect(),
        }
    }

    /// What `lines` answer about `options` of a harm in the first project.
    fn answer(options: &[Choice], leaving: bool, lines: &str) -> Result<Weighed, String> {
        let mut harm = [open("C3-R1-B001", "acme/app")];
        let told = harm[0].finding.told.as_mut().expect("its text");
        told.due.cases = vec!["a stop in the middle".to_owned()];
        let projects = ["acme/app", "acme/web"].map(str::to_owned);
        let landed = [
            landed("acme/app#1", "acme/app", &["acme/app#2", "acme/web#3"]),
            landed("acme/app#2", "acme/app", &[]),
            landed("acme/web#3", "acme/web", &[]),
        ];
        let question = Question {
            harm: "h1",
            open: &harm,
            also: &[],
            change: options.contains(&Choice::Revert).then_some("acme/app#1"),
            options,
            leaving,
            before: "",
            audience: Audience {
                projects: &projects,
                closed: &["acme/app#4".to_owned()],
            },
            landed: &landed,
            criteria: &[("acme/app#7:exit:1".to_owned(), "It lists all".to_owned())],
        };
        let role = Party::new("epic-peer").expect("party");
        let request = question.request(&role).expect("request");
        assert!(request.text.contains("it stops"));
        assert!(request.text.contains("can read\n\n- `acme/app#4`\n"));
        assert!(request.text.contains("\n> case: a stop in the middle\n"));
        assert!(request.text.contains("Built on it: acme/app#2, acme/web#3"));
        let first = request.text.lines().next().unwrap_or_default();
        let text = format!("{OPEN}\n{first}\n{lines}\n{CLOSE}\n");
        question
            .take(&request, &text)
            .map_err(|fault| fault.to_string())
    }

    const REVERT: &str = "## revert\njudgment: better: it takes it away\nbreaks: the list\n";
    const PLAN: &str = "title: Take the list back\ndo: revert it\nchanges: src/a.rs\n";

    #[test]
    fn a_revert_takes_what_was_built_on_it_along() {
        let own = format!("{REVERT}## revert in acme/app\n{PLAN}reverts: acme/app#1\n");
        let why = answer(&[Choice::Revert], false, &own).expect_err("dependents");
        assert!(why.contains("acme/app#2 was built on a PR"), "{why}");
        assert!(why.contains("acme/web#3 was built on a PR"), "{why}");
        let stands = own.replace(
            "breaks: the list\n",
            "breaks: the list\nstands: acme/web#3: it has a way without\n",
        );
        let whole = format!("{stands}reverts: acme/app#2\n");
        let taken = answer(&[Choice::Revert], false, &whole).expect("whole");
        let plan = &plans(std::slice::from_ref(&taken), Choice::Revert)[0];
        assert_eq!(plan.reverts, ["acme/app#1", "acme/app#2"]);
        // What was built on a change goes before it, in another project too.
        let web = format!(
            "{REVERT}## revert in acme/app\n{PLAN}reverts: acme/app#1\nreverts: acme/app#2\n## revert in acme/web\n{PLAN}reverts: acme/web#3\n"
        );
        let why = answer(&[Choice::Revert], false, &web).expect_err("no order");
        assert!(why.contains("needs a `needs:` line"), "{why}");
        let needs = |on: &str| {
            web.replacen(
                "reverts: acme/app#1",
                &format!("needs: {on}: it calls the list\nreverts: acme/app#1"),
                1,
            )
        };
        let taken = answer(&[Choice::Revert], false, &needs("acme/web")).expect("in order");
        let plan = &plans(std::slice::from_ref(&taken), Choice::Revert)[0];
        assert_eq!(plan.needs[0].0, "acme/web");
        let twice = needs("acme/web: it reads it\nneeds: acme/web");
        let why = answer(&[Choice::Revert], false, &twice).expect_err("twice");
        assert!(why.contains("is named twice"), "{why}");
        for (on, expected) in [("acme/app", "needs itself"), ("acme/x", "doesn't change")] {
            let why = answer(&[Choice::Revert], false, &needs(on)).expect_err(on);
            assert!(why.contains(expected), "{why}");
        }
        let foreign = whole.replace("reverts: acme/app#2", "reverts: acme/web#3");
        let why = answer(&[Choice::Revert], false, &foreign).expect_err("foreign");
        assert!(why.contains("no PR of the epic that landed in acme/app"));
        let another = own.replace("reverts: acme/app#1", "reverts: acme/app#2");
        let why = answer(&[Choice::Revert], false, &another).expect_err("another change");
        assert!(
            why.contains("leaves out acme/app#1, which brought"),
            "{why}"
        );
    }

    const LEFT: &str = "## document\nremains: as it is\nunmet: acme/app#7:exit:1\n## document in acme/app\ntitle: It stops\neffect: it stops\nmitigation: ask twice\nchanges: docs/a.md\n";

    #[test]
    fn an_answer_judges_all_that_is_left_and_only_that() {
        let repair = "## repair\njudgment: worse: it breaks more\nbreaks: all\n";
        let text = format!("{repair}{LEFT}");
        let taken = answer(&[Choice::Repair], true, &text).expect("taken");
        assert_eq!(taken.opinions[0].judgment, Judgment::Worse);
        assert_eq!(
            taken.leaving.expect("leaving").notes[0].mitigation,
            "ask twice"
        );
        for (options, lines, expected) in [
            (&Choice::REMEDIES[..2], text.clone(), "judged 0 times"),
            (&[Choice::Repair][..], repair.to_owned(), "is missing"),
            (&[], text.clone(), "is not asked"),
            (
                &[Choice::Repair],
                text.replace("worse:", "good:"),
                "is no `<better, worse",
            ),
            (
                &[Choice::Repair],
                text.replace("worse:", "better:"),
                "needs a `repair in <project>` part",
            ),
            (
                &[Choice::Repair],
                text.replace("exit:1", "exit:9"),
                "no exit criterion's id",
            ),
            (
                &[Choice::Repair],
                text.replace("ask twice", "see acme/web"),
                "names another project",
            ),
            (
                &[Choice::Repair],
                text.replace("ask twice", "see #4"),
                "not everyone in the epic's projects can read",
            ),
            (
                &[Choice::Repair],
                text.replace("docs/a.md", "acme~web@main/docs/a.md"),
                "`document in acme/app` names another project",
            ),
            (
                &[Choice::Repair],
                text.replace("document in acme/app", "document in acme/web"),
                "nothing is left there",
            ),
        ] {
            let why = answer(options, true, &lines).expect_err("refused");
            assert!(why.contains(expected), "{expected}: {why}");
        }
    }

    #[test]
    fn the_first_choice_that_two_want_is_taken() {
        let better = |choice: &str| {
            format!(
                "## {choice}\njudgment: better: yes\nbreaks: nothing\n## {choice} in acme/app\n{PLAN}"
            )
        };
        let worse = |choice: &str| format!("## {choice}\njudgment: worse: no\nbreaks: all\n");
        let options = [Choice::Undo, Choice::Disable];
        let of = |lines: &str| answer(&options, false, lines).expect("taken");
        let both = of(&(better("disable") + &better("undo")));
        let last = of(&(worse("undo") + &better("disable")));
        let none = of(&(worse("undo") + &worse("disable")));
        let all = [none.clone(), both.clone(), last];
        assert_eq!(chosen(&all, &options), Some(Choice::Disable));
        assert_eq!(chosen(&[both, none.clone(), none], &options), None);
        assert_eq!(plans(&all, Choice::Disable).len(), 1);
    }

    #[test]
    fn every_harm_is_in_one_group_with_its_paths() {
        let open = ["C3-R1-B001", "C3-R1-B002"].map(|it| open(it, "acme/app"));
        let inventory = Inventory {
            open: &open,
            is_there: &|path| path.as_str().ends_with("a.rs"),
        };
        let request = inventory.request().expect("request");
        let first = request.text.lines().next().unwrap_or_default();
        let take = |lines: &str| {
            let text = format!("{OPEN}\n{first}\n{lines}\n{CLOSE}\n");
            let taken = inventory.take(&request, &text);
            taken.map_err(|fault| fault.to_string())
        };
        let whole = "## 1\nharm: C3-R1-B001\npath: acme~app@main/a.rs\n## 2\nharm: C3-R1-B002\npath: unknown\n";
        let taken = take(whole).expect("taken");
        assert_eq!((taken[0].paths.len(), taken[1].paths.len()), (1, 0));
        // In doubt it may lie anywhere.
        let doubt = whole.replace("a.rs\n", "a.rs\npath: unknown\n");
        assert_eq!(take(&doubt).expect("taken")[0].paths, []);
        for (from, to, expected) in [
            ("B002", "B001", "is there twice"),
            ("harm: C3-R1-B002\n", "", "is in no group"),
            ("/a.rs", "/b.rs", "is in no tree"),
            ("path: unknown\n", "", "needs a `path:` line"),
        ] {
            let why = take(&whole.replace(from, to)).expect_err("refused");
            assert!(why.contains(expected), "{expected}: {why}");
        }
    }
}
