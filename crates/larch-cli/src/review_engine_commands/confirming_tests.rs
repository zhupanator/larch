#[cfg(test)]
mod review_engine_confirming_tests {
    use super::super::{
        confirming::{Asked, Stands, confirm, confirmed, demands, keep_confirmed},
        driving::{Brought, Ended, change},
        keeping_tests::review_engine_keeping_tests::ledger,
    };
    use crate::{
        checks_run_commands::records::{RESULT_FILE, asked_place, reserve, write_json},
        implement_epic_commands::evidence_gate::hold_to_failure,
    };
    use larch_core::{
        VendorProgram,
        checked_run::{CheckEnd, CheckRecord, Subject, Verdict},
        implement_epic::cost::prices::Billing,
        review_engine::{
            call::{CallId, Duty},
            confirmed::{Confirmed, Demands},
            conversation::{Ran, RunsOn, Spent},
            left::Cause,
            panel::Setup,
            record::write,
            subject::{Assignment, Commit, Party, Place, Revision, Unit},
        },
    };
    use larch_test_support::{RunFolder, git};
    use std::{cell::Cell, fs, path::PathBuf};

    const LINT: [&str; 2] = ["make", "lint"];

    /// A step's directory with a clone of a repository that has instructions.
    struct Step {
        folder: RunFolder,
        head: Commit,
    }

    impl Step {
        fn new() -> Self {
            let folder = RunFolder::new();
            let clone = folder.path().join("clones/work-1");
            fs::create_dir_all(&clone).expect("clone");
            git(&clone, &["init", "--quiet", "-b", "main"]);
            fs::write(clone.join("AGENTS.md"), "Run `make lint`.\n").expect("rules");
            git(&clone, &["add", "AGENTS.md"]);
            git(&clone, &["commit", "-q", "-m", "rules"]);
            let head = Commit::new(&git(&clone, &["rev-parse", "HEAD"])).expect("head");
            Self { folder, head }
        }

        fn checkout(&self) -> PathBuf {
            self.folder.path().join("clones/work-1")
        }

        fn list(&self, name: &str, checks: &[&[&str]]) {
            let checks: Vec<_> = (checks.iter())
                .map(|words| serde_json::json!({"rule": "AGENTS.md:1", "words": words}))
                .collect();
            let list = serde_json::json!({"read": ["AGENTS.md"], "checks": checks});
            fs::write(self.folder.path().join(name), list.to_string()).expect("list");
        }

        /// A run of `words` on the clone's commit that ended with `verdict`, with
        /// other `tools` than now when given, and the owner's word for it.
        fn ran(&self, words: &[&str], verdict: Verdict, tools: Option<&str>, word: Option<&str>) {
            let place = asked_place(&self.checkout(), None, self.folder.path()).expect("place");
            let words = words.iter().map(|word| (*word).to_owned()).collect();
            let mut start = place.start(words, None);
            if let (Some(subject), Some(tools)) = (&mut start.subject, tools) {
                *subject = Subject {
                    tools: tools.to_owned(),
                    ..subject.clone()
                };
            }
            let (directory, _lock) = reserve(&place.checks, &start).expect("reserved");
            let record = CheckRecord {
                start,
                seconds: 1,
                end: match verdict {
                    Verdict::Signal => CheckEnd::Signal,
                    Verdict::Failed => CheckEnd::Exited(1),
                    _ => CheckEnd::Exited(0),
                },
                verdict,
                why: String::new(),
                exit: 0,
                log_complete: true,
                stdout_bytes: 0,
                stderr_bytes: 0,
                tests: None,
                hooks: None,
                warnings: 0,
                held: true,
                vouchable: true,
                repeats: None,
                left_to: None,
            };
            write_json(&directory, RESULT_FILE, &record).expect("result");
            // Two lines of standard output, then more of the other than anybody is shown.
            let log = format!("one\nall fine\n{}", "warning\n".repeat(70));
            fs::write(directory.join("redacted.log"), log).expect("log");
            fs::write(directory.join("redacted.shape"), "2").expect("shape");
            if let Some(word) = word {
                let word = serde_json::json!({ "text": word }).to_string();
                fs::write(directory.join("vouched.json"), word).expect("word");
            }
        }

        fn revisions(&self) -> Vec<Revision> {
            vec![Revision {
                of: "acme/widgets#12".to_owned(),
                base: self.head.clone(),
                head: self.head.clone(),
            }]
        }

        fn demands(&self) -> Result<Demands, String> {
            self.demands_at(&self.revisions(), &[])
        }

        fn demands_at(
            &self,
            revisions: &[Revision],
            repaired: &[String],
        ) -> Result<Demands, String> {
            demands(&Stands {
                step_dir: self.folder.path(),
                clones: &[self.checkout()],
                unread: &["/earlier/clones denied".to_owned()],
                revisions,
                repaired,
            })
        }

        fn missing(&self, why: &str) {
            let missing = self.demands().expect_err("missing");
            assert!(missing.contains(why), "{missing}");
        }
    }

    /// Acceptance 10: what is missing, was killed or can't be read blocks, and so
    /// does a list that isn't there.
    #[test]
    fn a_missing_check_is_no_passed_one() {
        let step = Step::new();
        step.missing("demanded.json isn't in the step's directory");
        step.list("demanded.json", &[]);
        assert_eq!(step.demands().map(|it| it.words), Ok(Vec::new()));
        let read_none = r#"{"read": [], "checks": []}"#;
        fs::write(step.folder.path().join("demanded.json"), read_none).expect("list");
        step.missing("AGENTS.md is at the top of");

        step.list("demanded.json", &[&LINT]);
        step.missing("no run of it on this tree is on record");
        for (verdict, why) in [
            (Verdict::NothingRan, "ran no test"),
            (Verdict::Signal, "ended by a signal"),
            (Verdict::Unverified, "nobody vouched for"),
        ] {
            step.ran(&LINT, verdict, None, None);
            step.missing(why);
        }
        step.ran(&LINT, Verdict::Passed, None, None);
        step.demands().expect("passed");
        // What is due only before the merge is due too.
        step.list("demanded-merge.json", &[&["make", "all"]]);
        step.missing("`make all` at ");
        step.ran(&["make", "all"], Verdict::Passed, None, None);
        step.demands().expect("both passed");

        fs::write(step.folder.path().join("checks/1/result.json"), "{").expect("damaged");
        step.demands().expect_err("a record that can't be read");
    }

    /// An update of a tool ends no pass, and a later failure with the new one does.
    #[test]
    fn a_pass_stands_with_the_tools_it_had() {
        let step = Step::new();
        step.list("demanded.json", &[&LINT]);
        step.ran(&LINT, Verdict::Passed, Some("old"), None);
        step.demands().expect("passed before the update");
        step.ran(&LINT, Verdict::NothingRan, None, None);
        step.missing("ran no test");
        step.ran(&LINT, Verdict::Passed, None, None);
        step.demands().expect("passed again");
        let gone = Commit::new(&"7".repeat(40)).expect("commit");
        let elsewhere = Revision {
            head: gone.clone(),
            ..step.revisions().remove(0)
        };
        let missing = step.demands_at(&[elsewhere], &[]);
        let missing = missing.expect_err("no clone has it");
        assert!(missing.contains(gone.as_str()), "{missing}");
        assert!(missing.contains("/earlier/clones denied"), "{missing}");
    }

    /// Only a demanded check's failure is a cause of a last repair.
    #[test]
    fn a_check_of_the_owners_choice_accounts_for_no_repair() {
        let step = Step::new();
        step.ran(&LINT, Verdict::Failed, None, None);
        let clone = step.checkout();
        let before = step.revisions();
        fs::write(clone.join("a.rs"), "repaired").expect("repair");
        git(&clone, &["add", "a.rs"]);
        git(&clone, &["commit", "-q", "-m", "repair"]);
        let mut now = before.clone();
        now[0].head = Commit::new(&git(&clone, &["rev-parse", "HEAD"])).expect("head");
        let hold = || {
            let causes = [Cause::job("make lint")];
            hold_to_failure(step.folder.path(), &clone, &causes, (&before, &now))
        };
        let refused = hold().expect_err("nobody demands it");
        assert!(refused.contains("no record of job make lint"), "{refused}");
        step.list("demanded.json", &[&LINT]);
        let seen = hold().expect("on record");
        assert_eq!(seen[0].names, ["make lint"]);
    }

    fn call() -> CallId {
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: Unit::Child {
                    step: "7b".to_owned(),
                },
                round: 1,
            },
            reviewer: Party::new("child-generic").expect("party"),
            stands_for: None,
            assignment: Assignment::whole(),
            duty: Duty::Confirm,
            part: 1,
            attempt: 1,
        }
    }

    /// Ask the reviewer about `demands`, who answers `word` on the owner's.
    fn ask(
        (step, dir): (&Step, &str),
        launches: &Cell<u32>,
        demands: &Demands,
        word: &str,
    ) -> Confirmed {
        match tried((step, dir), launches, demands, Some(word)) {
            Ended::Answered(answer) => answer,
            other => panic!("{other:?}"),
        }
    }

    /// The same, where each call fails without a `word`.
    fn tried(
        (step, dir): (&Step, &str),
        launches: &Cell<u32>,
        demands: &Demands,
        word: Option<&str>,
    ) -> Ended<Confirmed> {
        let runs_on = RunsOn {
            setup: Setup {
                cli: VendorProgram::Codex,
                model: "m".to_owned(),
                effort: None,
            },
            account: "a".to_owned(),
            billing: Billing::Metered,
        };
        let ended = confirm(
            &Asked {
                dir: &step.folder.path().join(dir),
                call: &call(),
                runs_on: Ok(&runs_on),
                demands,
                holds: &|_| Ok(true),
                ledger: ledger(),
                lost: None,
            },
            &mut |_, _, stage| {
                launches.set(launches.get() + 1);
                let words = fs::read_to_string(stage.join("words.md")).expect("words");
                assert!(words.contains("the owner says: it says"), "{words}");
                let ran = word.map_or_else(
                    || Ran::Failed {
                        why: "exit 1".to_owned(),
                    },
                    |_| Ran::Answered,
                );
                let word = word.unwrap_or_default();
                let answer = format!(
                    "<<<IMPLEMENT-EPIC-ANSWER\nheads: {}\n## lists. holds: AGENTS.md:1\n## word 1. {word}\nIMPLEMENT-EPIC-ANSWER>>>\n",
                    step.head
                );
                Ok(Brought {
                    ran,
                    answer,
                    session: Some("s1".to_owned()),
                    spent: Spent {
                        whole: true,
                        ..Spent::default()
                    },
                })
            },
        );
        ended.expect("asked")
    }

    /// A step's directory that is somewhere else asks nothing anew, and shows the output
    /// that it has.
    #[test]
    fn a_moved_directory_has_the_same_demands() {
        let step = Step::new();
        step.list("demanded.json", &[&LINT]);
        let said = Some("it says all fine");
        step.ran(&LINT, Verdict::Unverified, None, said);
        // One more that ran nothing counts on it.
        step.ran(&LINT, Verdict::Unverified, None, said);
        let checks = step.folder.path().join("checks");
        let file = checks.join("2").join(RESULT_FILE);
        let text = fs::read_to_string(&file).expect("result");
        let mut result: serde_json::Value = serde_json::from_str(&text).expect("result");
        result["repeats"] = checks.join("1").display().to_string().into();
        fs::write(&file, result.to_string()).expect("result");
        fs::remove_file(checks.join("2/redacted.log")).expect("log");
        let before = step.demands().expect("vouched");

        let other = RunFolder::new();
        let there = other.path().join("step");
        fs::rename(step.folder.path(), &there).expect("moved");
        let there = fs::canonicalize(there).expect("there");
        let after = demands(&Stands {
            step_dir: &there,
            clones: &[there.join("clones/work-1")],
            unread: &[],
            revisions: &step.revisions(),
            repaired: &[],
        })
        .expect("vouched");
        assert_eq!(after.digest(), before.digest());
        let output = after.words[0].output.as_ref().expect("an output");
        assert!(
            std::path::Path::new(&output.file).starts_with(&there),
            "{output:?}"
        );
        fs::rename(&there, step.folder.path()).expect("moved back");
    }

    /// The owner's word counts once the reviewer confirmed it, and another word is a
    /// new question in the same conversation.
    #[test]
    fn the_owners_word_waits_for_the_reviewers() {
        let step = Step::new();
        step.list("demanded.json", &[&LINT]);
        step.ran(&LINT, Verdict::Unverified, None, Some("it says all fine"));
        let first = step.demands().expect("vouched");
        let shape = step.folder.path().join("checks/1/redacted.shape");
        fs::write(&shape, "80").expect("damaged");
        step.missing("72 lines, and 80 were written");
        fs::write(&shape, "2").expect("repaired");
        let output = first.words[0].output.clone().expect("an output");
        let shown = output
            .streams
            .iter()
            .map(|it| (it.left_out, it.lines.len()));
        assert_eq!(shown.collect::<Vec<_>>(), [(0, 2), (10, 60)]);
        assert_eq!(output.streams[0].lines, ["one", "all fine"]);
        let (dir, place) = (step.folder.path(), call().place);
        fs::create_dir_all(dir.join("review-1")).expect("round");
        fs::create_dir_all(dir.join("reviewer")).expect("conversation");
        let due = confirmed(dir, &place, &first).expect_err("due");
        assert!(due.contains("that call is due"), "{due}");

        let launches = Cell::new(0);
        let fails = "fails: it says only that it is fine";
        let own = (&step, "reviewer");
        let answer = ask(own, &launches, &first, fails);
        keep_confirmed(dir, &answer).expect("kept");
        let refused = confirmed(dir, &place, &first).expect_err("refused");
        assert!(refused.contains("only that it is fine"), "{refused}");
        // The same question calls nobody again.
        ask(own, &launches, &first, "holds: never asked");
        assert_eq!(launches.get(), 1);

        let word = Some("it says 12 files, all fine");
        step.ran(&LINT, Verdict::Unverified, None, word);
        let second = step.demands().expect("vouched");
        let due = confirmed(dir, &place, &second).expect_err("due");
        assert!(due.contains("due again"), "{due}");
        // So it is where the first answer came back from its comment.
        let kept = dir.join("restored/confirm-1-1/child-generic-1");
        fs::create_dir_all(&kept).expect("restored");
        fs::write(kept.join("restored.json"), write(&answer).expect("written")).expect("answer");
        let conversation = dir.join("reviewer/conversation.json");
        fs::copy(conversation, dir.join("restored/conversation.json")).expect("conversation");
        let restored = (&step, "restored");
        let again = ask(restored, &Cell::new(0), &first, "holds: never asked");
        assert_eq!(again, answer);
        let next = ask(restored, &Cell::new(0), &second, "holds: 12 files");
        assert_eq!(next.call.part, 2);

        // #10608: an outage at the new question is waited for by itself.
        let out = tried(own, &launches, &second, None);
        assert_eq!(out, Ended::Failed("exit 1".to_owned()));
        let out = change(&dir.join("reviewer"), |conversation| {
            let out = conversation.outages().into_iter();
            let out: Vec<CallId> = out.map(|it| it.call.clone()).collect();
            conversation.wait_for(&out, "2026-12-31T10:00:00Z");
            conversation.renew();
            out
        });
        let parts = out
            .expect("kept")
            .iter()
            .map(|it| it.part)
            .collect::<Vec<_>>();
        assert_eq!(parts, [2]);

        let answer = ask(own, &launches, &second, "holds: 12 files");
        assert_eq!((answer.call.part, launches.get()), (2, 4));
        keep_confirmed(dir, &answer).expect("kept");
        assert_eq!(confirmed(dir, &place, &second), Ok(()));
    }
}
