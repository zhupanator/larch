//! `own-text` (#10685) on both fake forges: what a landed PR says of itself is replaced
//! for a settled finding about it, and every other text stays.
#[cfg(test)]
mod own_text_tests {
    use super::super::{
        block_on, epic_check::epic_check_tests::repaired_again,
        loop_ledger::loop_ledger_tests::Loop, names, phases::phases_tests,
    };
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Run, dispatch, epic_snapshot,
        fell_short::{By, refusal},
    };
    use clap::Parser as _;
    use larch_core::{
        implement_epic::{
            epic_snapshot::file_name,
            fell_short::FellShort,
            forge::{Account, ChangeText, FailureKind, ForgeKind},
            grand_review::{Repair, Told},
            landed::{How, Landed, Landing, Paths, Sure, digest},
            own_text::{Texts, whole},
            table::StepState,
        },
        review_engine::{
            left::Cause,
            repairs::Due,
            subject::{Evidence, EvidenceKind, ItemId, Severity},
        },
    };
    use larch_test_support::{CallHook, run_account};
    use std::{fs, path::PathBuf, rc::Rc};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const OLD: &str = "It keeps the blue word.\n\n<!-- larch:x -->";
    const NEW: &str = "It keeps the word.\n\n<!-- larch:x -->";

    #[derive(clap::Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// A step that repairs a finding about what the first of two landed PRs says.
    struct Epic {
        looped: Rc<Loop>,
        run: Run,
        pr: String,
        other: String,
    }

    fn landing(pr: &str, text: Option<&str>) -> Landing {
        Landing {
            pr: pr.to_owned(),
            step: "s1".to_owned(),
            branch: "main".to_owned(),
            how: How::Unseen,
            reviewed: None,
            head: None,
            before: None,
            last: None,
            sure: Sure::Unknown("nobody looked".to_owned()),
            within: None,
            identity: None,
            undo: None,
            paths: Paths::of(&[], false),
            text: text.map(digest),
            left: Vec::new(),
        }
    }

    impl Epic {
        fn new(kind: ForgeKind) -> Self {
            let looped = Rc::new(phases_tests::looped(kind));
            phases_tests::larch_runs(3);
            let (run, _) = phases_tests::session(&looped, 1, 3);
            let n = names(kind);
            let pr = |number: u8| format!("{}{}{number}", n.app, n.change);
            let (pr, other) = (pr(11), pr(12));
            for one in [&pr, &other] {
                looped.world.forge.add_change(one, "b", "c0ffee1");
            }
            let told = Told {
                title: "A word is told".to_owned(),
                due: Due {
                    cause: Cause::Item(ItemId::new("C1-R1-B001").expect("item")),
                    severity: Severity::Critical,
                    failure: "it says too much".to_owned(),
                    required: "it says less".to_owned(),
                    cases: Vec::new(),
                    proof: "read it".to_owned(),
                    evidence: [("changes", &pr), ("sources", &run.epic())]
                        .map(|(folder, of)| Evidence {
                            kind: EvidenceKind::Contract,
                            reference: format!("review/epic/{folder}/{}.md:3", file_name(of)),
                            shows: "the word".to_owned(),
                        })
                        .to_vec(),
                },
                repair: Repair::Agreed {
                    text: "say less".to_owned(),
                },
                // A check found it still open after the last repair.
                fell_short: vec![FellShort {
                    untold: false,
                    cycle: 1,
                    operation: None,
                    why: "it is there".to_owned(),
                }],
            };
            repaired_again(&run, n.app, Some(Box::new(told)));
            let mut table = run.table().expect("table");
            let step = table.steps.iter_mut().find(|it| it.name == "x9");
            step.expect("the step").state = StepState::Doing;
            run.save_table(&table).expect("table");
            let epic = Self {
                looped,
                run,
                pr,
                other,
            };
            epic.says(&epic.pr, OLD);
            epic.says(&epic.other, OLD);
            epic.landed(Some(&format!("One\n\n{OLD}")));
            epic
        }

        /// What both PRs said at their landings, where it was recorded.
        fn landed(&self, text: Option<&str>) {
            let landed = Landed {
                landings: [&self.pr, &self.other].map(|it| landing(it, text)).to_vec(),
                ..Landed::default()
            };
            self.run.write("landed", &landed.render()).expect("landed");
        }

        fn says(&self, pr: &str, description: &str) {
            let mut state = self.looped.world.forge.state();
            let change = state.changes.get_mut(pr).expect("a PR");
            "One".clone_into(&mut change.title);
            description.clone_into(&mut change.description);
            drop(state);
        }

        fn said(&self, pr: &str) -> String {
            let state = self.looped.world.forge.state();
            whole(&ChangeText {
                title: state.changes[pr].title.clone(),
                description: state.changes[pr].description.clone(),
            })
        }

        /// How many times a text was written.
        fn writes(&self) -> usize {
            let calls = self.looped.world.forge.state().calls.clone();
            let writes = calls.iter().filter(|it| it.starts_with("write-text "));
            writes.count()
        }

        fn verb(&self, more: &[&str]) -> Result<Vec<String>, String> {
            let dir = self.run.dir.display().to_string();
            let words = ["implement-epic", "own-text", "--step", "x9", "--run", &dir];
            let line = Line::try_parse_from(words.iter().chain(more)).expect("a verb");
            dispatch(line.verb).map(|done| done.lines)
        }

        /// Whether words alone may end the step, which a check found insufficient before.
        fn may_end(&self) -> bool {
            let table = self.run.table().expect("table");
            let step = table.get("x9").expect("the step");
            let forge = self.looped.world.forge.as_ref();
            let why = refusal(forge, &self.run, step, By::Words("it is over"));
            block_on(why).expect("read").is_none()
        }

        fn replaces(&self, pr: &str, text: &str) -> Result<Vec<String>, String> {
            let file = self.run.dir.join("new.md");
            fs::write(&file, text).expect("the text");
            self.verb(&["--pr", pr, "--text", &file.display().to_string()])
        }

        fn record(&self) -> PathBuf {
            epic_snapshot::folder(&self.run).with_file_name("own-texts.json")
        }

        /// The forge fails the next write and the read after it: nobody knows what came
        /// of it. It lands first if `lands`.
        fn cuts(&self, lands: bool) {
            let forge = self.looped.world.forge.clone();
            if lands {
                let mut state = forge.state();
                state.lost_answers.insert("write_change_text".to_owned());
            } else {
                forge.script_refusal("write_change_text", FailureKind::Timeout, "cut");
            }
            let own = forge.clone();
            let hook = move || own.script_refusal("read_change", FailureKind::Timeout, "cut");
            let hook = CallHook(Box::new(hook));
            forge
                .state()
                .before
                .insert("write_change_text".to_owned(), hook);
        }
    }

    /// The owner reads the text, writes another, and is told how to hand back. The text
    /// before stays in a private file, and a secret goes to nobody.
    #[test]
    fn a_text_of_the_run_is_replaced() {
        use std::os::unix::fs::PermissionsExt as _;
        for kind in KINDS {
            let epic = Epic::new(kind);
            let lines = epic.verb(&[]).expect("the texts");
            let file = lines[0].strip_prefix(&format!("text {} ", epic.pr));
            let file = file.unwrap_or_else(|| panic!("{lines:?}"));
            assert!(lines[1].starts_with("how: "), "{lines:?}");
            assert_eq!(
                fs::read_to_string(file).expect("file"),
                format!("One\n\n{OLD}")
            );
            assert_eq!(epic.writes(), 0);
            assert!(!epic.may_end());
            let secret = format!("ghp_{}", "a1B2c3D4e5".repeat(4).split_at(36).0);
            let new = format!("Two\n\n{NEW}\n{secret}\n");
            let lines = epic.replaces(&epic.pr, &new).expect("replaced");
            assert_eq!(lines[0], format!("replaced {}", epic.pr));
            assert!(lines[1].starts_with("done_by: larch replaced"), "{lines:?}");
            assert!(lines[2].starts_with("history: "), "{lines:?}");
            let said = epic.said(&epic.pr);
            assert!(said.starts_with("Two\n\nIt keeps the word."), "{said}");
            assert!(!said.contains(&secret), "{said}");
            assert_eq!(epic.said(&epic.other), format!("One\n\n{OLD}"));
            assert!(epic.may_end());
            // Again it does nothing more.
            assert_eq!(epic.replaces(&epic.pr, &new), Ok(lines));
            assert_eq!(epic.writes(), 1);
            let kept = fs::read_to_string(epic.record()).expect("the record");
            let kept: Texts = serde_json::from_str(&kept).expect("the record");
            assert_eq!(kept.entries[0].before.description, OLD);
            let mode = fs::metadata(epic.record()).expect("the record");
            assert_eq!(mode.permissions().mode() & 0o777, 0o600);
            // A later repair begins with that text, and a person's stays.
            assert!(epic.replaces(&epic.pr, &format!("Two\n\n{NEW}")).is_ok());
            assert_eq!(epic.writes(), 2);
            epic.says(&epic.pr, OLD);
            let lines = epic.verb(&[]).expect("read");
            assert!(lines[0].starts_with("left "), "{lines:?}");
            assert_eq!(epic.writes(), 2);
        }
    }

    /// Each text that isn't the run's stays, and the hand-back can say so.
    #[test]
    fn a_text_that_may_be_a_persons_stays() {
        let other = || Account {
            id: "7".to_owned(),
            login: "person".to_owned(),
        };
        for kind in KINDS {
            for (case, why) in [
                ("unrecorded", "no record shows"),
                ("changed", "it was changed"),
                ("author", "another writer"),
                ("editor", "another writer"),
            ] {
                let epic = Epic::new(kind);
                match case {
                    "unrecorded" => epic.landed(None),
                    "changed" => epic.says(&epic.pr, "A person's."),
                    _ => {
                        let mut state = epic.looped.world.forge.state();
                        let change = state.changes.get_mut(&epic.pr).expect("a PR");
                        change.writers = if case == "author" {
                            vec![other()]
                        } else {
                            vec![run_account(), other()]
                        };
                        drop(state);
                    }
                }
                let before = epic.said(&epic.pr);
                for lines in [epic.verb(&[]), epic.replaces(&epic.pr, "One\n\nNew.")] {
                    let lines = lines.expect("left");
                    let left = format!("left {}: ", epic.pr);
                    assert!(lines[0].starts_with(&left), "{case}: {lines:?}");
                    assert!(lines[0].contains(why), "{case}: {lines:?}");
                    assert!(lines[1].starts_with("done_by: "), "{case}: {lines:?}");
                    assert!(lines[1].contains("number 11 of "), "{case}: {lines:?}");
                }
                assert_eq!(epic.said(&epic.pr), before, "{case}");
                assert_eq!(epic.writes(), 0, "{case}");
            }
        }
    }

    /// What the owner names as left stays. An issue that the finding is about ends it, a PR
    /// that the owner keeps doesn't alone, and no other place can be named.
    #[test]
    fn a_place_is_left_by_name() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let issue = epic.run.epic();
            let over = |lines: &[String]| {
                let done = lines.iter().find(|it| it.starts_with("done_by: "));
                done.cloned()
            };
            for one in ["x/y#1", &epic.other] {
                let said = epic.verb(&["--left", one]).expect_err("refused");
                assert!(said.contains("no settled finding of x9"), "{said}");
            }
            let kept = epic.verb(&["--left", &epic.pr]).expect("kept");
            assert!(kept[0].contains("nothing in it has to change"), "{kept:?}");
            assert_eq!(over(&kept), None, "{kept:?}");
            assert!(!epic.may_end(), "its owner's word disarms no check");
            // Reading again doesn't forget it.
            assert_eq!(epic.verb(&[]).expect("read")[0], kept[0]);
            let lines = epic.verb(&["--left", &issue]).expect("left");
            let left = format!("left {issue}: larch replaces no text of an issue");
            assert!(lines.iter().any(|it| it.starts_with(&left)), "{lines:?}");
            let done = over(&lines).expect("over");
            assert!(epic.may_end());
            assert!(
                done.contains(", since larch replaces no text of an issue"),
                "{done}"
            );
            assert_eq!(epic.writes(), 0);
            // The owner may think better of it.
            let new = format!("One\n\n{NEW}");
            epic.replaces(&epic.pr, &new).expect("replaced");
            assert_eq!(epic.writes(), 1);
        }
    }

    /// What no finding names, and what larch wouldn't post, is refused.
    #[test]
    fn a_text_that_larch_would_not_post_is_refused() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let refused = |pr: &str, text: &str, why: &str| {
                let said = epic.replaces(pr, text).expect_err("refused");
                assert!(said.contains(why), "{said}");
                assert_eq!(epic.writes(), 0, "{why}");
            };
            let new = format!("One\n\n{NEW}");
            refused(&epic.other, &new, "no settled finding of x9");
            refused(&epic.pr, &new, "hasn't read what");
            epic.verb(&[]).expect("the texts");
            refused(
                &epic.pr,
                "One\n\nIt keeps the word.",
                "larch's own comments",
            );
            refused(&epic.pr, "\n", "no title");
            refused(&epic.pr, &format!("One\n\n{OLD}"), "says already");
            let long = format!("One\n\n{NEW}{}", "é".repeat(1_100_000));
            refused(&epic.pr, &long, "its description has more than");
            let mut table = epic.run.table().expect("table");
            let step = table.steps.iter_mut().find(|it| it.name == "x9");
            step.expect("the step").state = StepState::Done;
            epic.run.save_table(&table).expect("table");
            refused(&epic.pr, &new, "step x9 is over");
        }
    }

    /// Cut off before the forge has the text or after it, the next call ends the repair,
    /// and the text is written once.
    #[test]
    fn a_repair_that_was_cut_off_is_ended_once() {
        for kind in KINDS {
            for lands in [false, true] {
                let epic = Epic::new(kind);
                epic.verb(&[]).expect("the texts");
                epic.cuts(lands);
                let new = format!("One\n\n{NEW}");
                epic.replaces(&epic.pr, &new).expect_err("cut off");
                assert_eq!(epic.writes(), usize::from(lands));
                let kept = fs::read_to_string(epic.record()).expect("the record");
                assert!(kept.contains("\"writing\""), "{kept}");
                let lines = epic.replaces(&epic.pr, &new).expect("ended");
                assert_eq!(lines[0], format!("replaced {}", epic.pr));
                assert_eq!(epic.said(&epic.pr), new);
                assert_eq!(epic.writes(), 1);
            }
        }
    }

    /// A person's edit between larch's read and its write is never lost.
    #[test]
    fn an_edit_just_before_the_write_stays() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            epic.verb(&[]).expect("the texts");
            let (forge, pr) = (epic.looped.world.forge.clone(), epic.pr.clone());
            let own = forge.clone();
            let hook = move || {
                let mut state = own.state();
                let change = state.changes.get_mut(&pr).expect("a PR");
                "A person's.".clone_into(&mut change.description);
                drop(state);
            };
            let hook = CallHook(Box::new(hook));
            forge
                .state()
                .before
                .insert("write_change_text".to_owned(), hook);
            let lines = epic.replaces(&epic.pr, &format!("One\n\n{NEW}"));
            let lines = lines.expect("left");
            assert!(lines[0].starts_with("left "), "{lines:?}");
            assert_eq!(epic.said(&epic.pr), "One\n\nA person's.");
            assert_eq!(epic.writes(), 0);
        }
    }
}
