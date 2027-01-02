#[cfg(test)]
mod review_engine_confirmed_tests {
    use super::super::{
        call::{CallId, Duty},
        confirmed::{ASKED, Confirmed, Demands, LeftToCi, Output, OwnersWord, Tail, split},
        conversation::{Began, Launch, RunsOn},
        evidence::AnswerFile,
        panel::Setup,
        posted::Answer as _,
        record::{read, write},
        subject::{Assignment, Commit, Party, Place, Revision, Unit},
    };
    use crate::{VendorProgram, implement_epic::cost::prices::Billing};

    fn call(reviewer: &str) -> CallId {
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: Unit::Child {
                    step: "7b".to_owned(),
                },
                round: 2,
            },
            reviewer: Party::new(reviewer).expect("party"),
            stands_for: None,
            assignment: Assignment::whole(),
            duty: Duty::Confirm,
            part: 1,
            attempt: 1,
        }
    }

    fn demands() -> Demands {
        let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
        let list = r#"{"read": ["AGENTS.md"], "checks": []}"#;
        Demands {
            lists: vec![
                ("demanded.json".to_owned(), Some(list.to_owned())),
                ("demanded-merge.json".to_owned(), None),
            ],
            words: vec![OwnersWord {
                check: "`make lint` at ccc".to_owned(),
                says: "12 files, all fine".to_owned(),
                record: "/step/checks/3".to_owned(),
                output: Some(Output {
                    file: "/step/checks/3/redacted.log".to_owned(),
                    streams: vec![Tail {
                        name: "standard output",
                        left_out: 7,
                        lines: vec!["12 files".to_owned(), "all fine".to_owned()],
                    }],
                }),
            }],
            left: vec![LeftToCi {
                of: "acme/widgets#12".to_owned(),
                check: "`make test` at ccc".to_owned(),
                by: "tests".to_owned(),
                why: "the machine is busy".to_owned(),
            }],
            repaired: vec!["job make lint, at ddd".to_owned()],
            revisions: vec![Revision {
                of: "acme/widgets#12".to_owned(),
                base: commit("a"),
                head: commit("c"),
            }],
        }
    }

    fn answer(body: &str) -> String {
        format!("<<<IMPLEMENT-EPIC-ANSWER\nheads: ccccccc\n{body}\nIMPLEMENT-EPIC-ANSWER>>>\n")
    }

    const HOLDS: &str = "## lists. holds: AGENTS.md demands nothing before a push\n## word 1. holds: 12 files\nand no fault";

    fn said(reviewer: &str, body: &str) -> Confirmed {
        let answer = demands().read_answer(&call(reviewer), &answer(body));
        answer.expect("an answer")
    }

    /// A search that is asked for this too gives its own answer and this one, and one
    /// that leaves it out has only its own.
    #[test]
    fn the_word_of_another_call_is_its_own_answer() {
        let demands = demands();
        let mut files = vec![("brief.md".to_owned(), "Look.\n".to_owned())];
        demands.join(&mut files);
        assert!(files[0].1.starts_with("Look.\n") && files[0].1.contains("## word 1. <holds"));
        let asked = files
            .iter()
            .find(|(name, _)| name == ASKED)
            .expect("a digest");
        assert_eq!(asked.1, demands.digest().expect("a digest").as_str());

        let own = "result: none\nfindings: 0";
        let (search, word) = split(&answer(&format!("{own}\n{HOLDS}"))).expect("both");
        assert_eq!(search, answer(own));
        assert_eq!(word, answer(HOLDS));
        assert_eq!(split(&answer(own)), None);
        let by = CallId {
            duty: Duty::Search,
            ..call("child-generic")
        };
        let both = answer(&format!("{own}\n{HOLDS}"));
        let confirmed = demands.read_joined(&by, &both).expect("read");
        assert_eq!(confirmed.call, by);
        let short = answer(&format!("{own}\n## lists. holds: AGENTS.md"));
        assert_eq!(demands.read_joined(&by, &short), None);
    }

    /// A heading that an answer quotes in a fence is no heading of its own (G-Md-3).
    #[test]
    fn a_quoted_heading_is_no_judgment() {
        let quote = "```markdown\n## lists. holds: an example\n## word 1. fails: another\n```";
        let own = format!("## repair-1. done: it says\n{quote}\nnew: 0");
        assert_eq!(split(&answer(&own)), None);
        let (repairs, word) = split(&answer(&format!("{own}\n{HOLDS}"))).expect("both");
        assert_eq!(repairs, answer(&own));
        assert_eq!(word, answer(HOLDS));
        let quoted = HOLDS.replace("and no fault", &format!("as in\n{quote}"));
        let confirmed = said("child-generic", &quoted);
        assert!(confirmed.words[0].why.contains("another"));
        assert_eq!(confirmed.opens(&demands()), Ok(()));
    }

    /// Only a frontier reviewer's yes to all of it, and to exactly this, opens it.
    #[test]
    fn it_opens_only_what_was_confirmed() {
        let confirmed = said("child-generic", HOLDS);
        assert_eq!(confirmed.words[0].why, "12 files\nand no fault");
        assert_eq!(confirmed.opens(&demands()), Ok(()));
        let refused = |it: &Confirmed, demands: &Demands| it.opens(demands).expect_err("refused");
        for (body, why) in [
            (
                HOLDS.replace("lists. holds", "lists. fails"),
                "lists: AGENTS.md",
            ),
            (
                HOLDS.replace("word 1. holds", "word 1. fails"),
                "word 1: 12 files",
            ),
        ] {
            let refused = refused(&said("child-generic", &body), &demands());
            assert!(refused.contains(why), "{refused}");
            // `--once` would count on the run whose word was just refused.
            assert_eq!(
                refused.contains("without `--once`"),
                why.starts_with("word")
            );
        }
        let other = said("child-proposer", HOLDS);
        assert!(refused(&other, &demands()).contains("may check"));

        let changes: [fn(&mut Demands); 5] = [
            |it| it.lists[1].1 = Some("{}".to_owned()),
            |it| it.words[0].says.push('!'),
            |it| it.words[0].record.push('0'),
            |it| it.repaired.clear(),
            |it| it.revisions[0].head = it.revisions[0].base.clone(),
        ];
        for change in changes {
            let mut now = demands();
            change(&mut now);
            assert!(refused(&confirmed, &now).contains("due again"));
        }
    }

    #[test]
    fn an_answer_that_leaves_something_out_is_told() {
        for (body, why) in [
            ("## lists. holds: all there", "missing"),
            ("unread: AGENTS.md, it isn't there", "could not read"),
            (
                "## lists. holds: x\n## word 1. holds: x\n- unread: its output",
                "could not read",
            ),
            ("## lists. perhaps: x\n## word 1. holds: x", "no heading"),
            ("## lists. holds: x\n## word 2. holds: x", "no heading"),
            ("## lists. holds: x\n## lists. holds: x", "twice"),
            ("## lists. holds:  \n## word 1. holds: x", "blank"),
            (
                "fine\n## lists. holds: x\n## word 1. holds: x",
                "before the first",
            ),
        ] {
            let fault = demands().read_answer(&call("child-generic"), &answer(body));
            let fault = fault.expect_err("a fault").to_string();
            assert!(fault.contains(why), "{body}: {fault}");
        }
        let other = answer(HOLDS).replace("heads: ccccccc", "heads: ddddddd");
        assert!(
            demands()
                .read_answer(&call("child-generic"), &other)
                .is_err()
        );
    }

    /// The reviewer gets the lists as they are, the words with what was seen, and no
    /// secret. The call has its time and its name.
    #[test]
    fn the_call_is_due_after_the_review_and_gets_no_secret() {
        let mut demands = demands();
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let output = demands.words[0].output.as_mut().expect("an output");
        output.streams[0].lines.push(secret.clone());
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
            resume: Some("s1".to_owned()),
            began: Began::First,
            unseen: Vec::new(),
        };
        let files = demands.files(&launch, Some("no heading"));
        let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
        let due = [
            "brief.md",
            "demanded.json",
            "demanded-merge.json",
            "revisions.md",
            "words.md",
            "repaired.md",
            "left-to-ci.md",
        ];
        assert_eq!(names, due);
        assert!(files.iter().all(|(_, text)| !text.contains(&secret)));
        assert!(files[0].1.contains("## word 1. <holds or fails>"));
        assert!(files[0].1.contains("could not be read: no heading"));
        assert!(files[2].1.contains("no such list"));
        assert!(files[4].1.contains("the owner says: 12 files, all fine"));
        assert!(
            files[4]
                .1
                .contains("with 7 left out before them:\n\n    12 files\n")
        );
        assert!(files[5].1.contains("- job make lint, at ddd"));
        assert!(
            files[6]
                .1
                .contains("`make test` at ccc: it did not run. The CI check `tests` judges it")
        );
        demands.words[0].output = None;
        assert!(demands.files(&launch, None)[4].1.contains("run by hand"));

        let call = call("child-generic");
        let confirmed = said("child-generic", HOLDS);
        let file = confirmed.file();
        assert_eq!(file.to_string(), "confirm-2-child-generic.md");
        assert_eq!(AnswerFile::parse(&file.to_string()), Some(file));
        let text = write(&confirmed).expect("written");
        assert_eq!(read("it", Some(&text), &call), Ok(Some(confirmed)));
    }
}
