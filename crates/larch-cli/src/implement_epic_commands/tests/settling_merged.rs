//! `settle-merged` (#10275): a step in review whose PR merged on the forge
//! with commits no reviewer read ends on the operator's word alone.
#[cfg(test)]
mod settling_merged_tests {
    use super::super::refusals::refusals_tests::told_once;
    use super::super::{
        lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        names, reviewed_at,
    };
    use crate::implement_epic_commands::{
        CleanArgs, DraftArgs, FileArgs, Outcome, ReviewedArgs, Run, StepArgs, StepOnlyArgs,
        binding::Pace,
        bindings::{TEST_NEWEST_PROTOCOL, set_test_var},
        checkpoint, cleaning,
        looping::record_answer_from,
        programs::set_test_programs,
        reviewing::reviewed,
        settling_merged::settle_at,
        steps,
    };
    use larch_core::implement_epic::{
        blocks, checks,
        forge::{ChangeState, Comment, ForgeKind},
        inputs::{Inputs, PrInput, SORTING, ended_call},
        origins::Input,
        owed_check,
        rounds::compose_protocol_two_comment,
        table::{Review, StateTable, Step, StepKind, StepState, WaitingKind},
        unreviewed,
    };
    use larch_test_support::{RecordedGit, git, prepared};
    use std::{fs, path::PathBuf, sync::Arc};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const YES: &str = "accept unread";

    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    /// A loop's run with `s1` in review on PR 7. Round 1 read `aaa…`, round 2,
    /// a check, held finding 1 open at `bbb…`, and the PR merged by hand at
    /// `ddd…` with two commits past it. `s2` waits for `s1`. Both rounds
    /// recorded the base `eee…`.
    struct Fixture {
        looped: Loop,
        run: Run,
        app: &'static str,
        pr: String,
    }

    impl Fixture {
        fn new(kind: ForgeKind) -> Self {
            set_test_programs(Arc::new(RecordedGit::new("none")));
            let looped = Loop::new(kind);
            let id = value(&looped.start(), "id").to_owned();
            let run = Run {
                dir: looped.run(1, &id),
            };
            let (app, change) = (names(kind).app, names(kind).change);
            let pr = format!("{app}{change}7");
            let forge = looped.world.forge.clone();
            forge.add_project(app);
            forge.add_change(&pr, "2-leaf", &sha('d'));
            let mut table = Vec::new();
            for (name, number) in [("s1", 2), ("s2", 3)] {
                let issue = format!("{app}#{number}");
                forge.add_issue(&issue, "Leaf", "A leaf.\n");
                table.push(Step::new(name, StepKind::Issue, Some(&issue)));
            }
            table[0].state = StepState::Review;
            table[0].mr = vec![pr.clone()];
            table[0].head = vec![sha('a')];
            table[1].blocked_by = vec!["s1".to_owned()];
            run.save_table(&StateTable::new(table)).expect("table");
            let fixture = Self {
                looped,
                run,
                app,
                pr,
            };
            let mut state = fixture.looped.world.forge.state();
            let change = state.changes.get_mut(&fixture.pr).expect("pr");
            change.state = ChangeState::Merged;
            change.merge_commit = Some(sha('9'));
            change.base_commit = Some(sha('e'));
            // From `fff…`, another target, one more commit merged.
            for (from, to, commits) in [('e', 'b', "ab"), ('e', 'd', "abcd"), ('f', 'd', "9abcd")] {
                state.histories.insert(
                    format!("{app}:{}...{}", sha(from), sha(to)),
                    commits.chars().map(sha).collect(),
                );
            }
            drop(state);
            fixture.reviewed(&sha('a'));
            fixture.check(
                &sha('b'),
                "none",
                "## 1. blocking: it loses a row (open after round 2)\nstill\n",
            );
            fixture
        }

        fn dir(&self) -> PathBuf {
            self.run.step_dir("s1").expect("dir")
        }

        /// Round 1 read `heads` and found that a row is lost.
        fn reviewed(&self, heads: &str) {
            reviewed_at(&self.dir(), heads);
            let found = format!("heads: {heads}\n\n## 1. blocking: it loses a row\nx\n");
            self.file("findings-1-codex.md", &found);
            self.file(
                "triage-1.md",
                "reviewers: codex\n\n## 1. accepted: it loses a row\nraised: codex-1\nseverity: blocking\nfix 1a (codex-1): keep it\n",
            );
            let list = "## 1. blocking: it loses a row\nFix 1a: keep it\nsettled: accepted\n";
            self.file("findings-1.md", &format!("heads: {heads}\n\n{list}"));
            self.record(1, heads);
        }

        /// Record round `round`'s inputs: `heads`, `-` for a merged PR, each
        /// read from the base `eee…`.
        fn record(&self, round: u32, heads: &str) {
            let prs = self.row("s1").mr.into_iter().zip(heads.split(','));
            let prs = prs.map(|(reference, head)| PrInput {
                reference,
                merged: head == "-",
                head: head.to_owned(),
                base: if head == "-" {
                    "-".to_owned()
                } else {
                    sha('e')
                },
                source_project: self.app.to_owned(),
                source_branch: "2-leaf".to_owned(),
                target: "main".to_owned(),
                target_revision: sha('e'),
                merge_commit: if head == "-" {
                    sha('9')
                } else {
                    "-".to_owned()
                },
            });
            let record = Inputs {
                step: "s1".to_owned(),
                round,
                role: if round == 1 { "review" } else { "check" }.to_owned(),
                source: (round > 1).then_some(1),
                panel: vec!["codex".to_owned()],
                prs: prs.collect(),
                ..Inputs::default()
            };
            // A round of before #9990: its findings need no sorting.
            let text = record.text().replace(&format!("{SORTING}\n"), "");
            self.file(&Inputs::file(round), &text);
        }

        /// Round 2, codex's check of round 1, read `heads`; `checks merge`
        /// makes its list.
        fn check(&self, heads: &str, settled: &str, open: &str) {
            let text = format!("heads: {heads}\nsettled: {settled}\nlater: none\n{open}");
            self.file("findings-2-codex.md", &text);
            let files = [
                "findings-1.md",
                "findings-1-codex.md",
                "findings-2-codex.md",
            ]
            .map(|name| {
                let text = fs::read_to_string(self.dir().join(name)).expect("file");
                (name.to_owned(), text)
            });
            let list = checks::merge(1, 2, &["codex".to_owned()], &files.into()).expect("check");
            self.file("findings-2.md", &list.text);
            self.record(2, heads);
        }

        fn file(&self, name: &str, text: &str) {
            fs::write(self.dir().join(name), text).expect("file");
        }

        fn settle(&self) -> Result<Outcome, String> {
            settle_at(&self.run, "s1", &Pace::fake(0))
        }

        fn answer(&self, question: &str, words: &str) {
            self.shown(question, words, ToOwned::to_owned)
                .expect("answer");
        }

        /// Record `words`, given when the host showed the question's text as
        /// `shown` makes it.
        fn shown(
            &self,
            question: &str,
            words: &str,
            shown: impl Fn(&str) -> String,
        ) -> Result<Vec<String>, String> {
            let rows = self.run.waiting().expect("waiting");
            let row = rows.iter().find(|row| row.reference == question);
            let input = Input {
                id: format!("{question} {words}"),
                asked: Some(format!("{question}: {}", shown(&row.expect("row").why))),
                text: words.to_owned(),
            };
            let (dir, pace) = (self.looped.dir(), Pace::fake(0));
            record_answer_from(&dir, question, words, None, &[input], &pace)
        }

        /// The table, the waiting list, the issue and its comments.
        fn all(&self) -> (StateTable, usize, bool, usize) {
            let issue = format!("{}#2", self.app);
            let state = self.looped.world.forge.state();
            let open = state.issues[&issue].open;
            let comments = state.issues[&issue].comments.len();
            drop(state);
            let waiting = self.run.waiting().expect("waiting").len();
            (self.run.table().expect("table"), waiting, open, comments)
        }

        fn row(&self, step: &str) -> Step {
            let table = self.run.table().expect("table");
            table.get(step).expect("step").clone()
        }

        /// Refused with `why`, nothing changed.
        fn refuses(&self, why: &str) {
            let log = || fs::read(self.dir().join("log.md")).ok();
            let before = (self.all(), log());
            let refused = self.settle().expect_err("refused");
            assert!(refused.contains(why), "{refused}");
            told_once("settle-merged", &refused);
            assert_eq!((self.all(), log()), before, "{refused}");
        }

        /// The owner hands back `verdict`, and `record` takes it.
        fn hand_back(&self, verdict: &str) {
            let text = format!(
                "step: s1\nverdict: {verdict}\nmr: {}\nhead: {}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy a small change\nreviewers: review 1 codex\ncontested: 0\nsettled: -\nrounds: 2\nblocking: 1\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: round 3 check\nleft: the last fixes are unread\n",
                self.pr,
                sha('d')
            );
            fs::write(self.dir().join("handback.md"), text).expect("hand-back");
            self.run.write("running", "s1\n").expect("running");
            lines(steps::record(&StepOnlyArgs {
                run: self.run.dir.clone(),
                step: "s1".to_owned(),
            }));
        }

        /// What the reviewed gate says of the merged head: never a pass.
        fn gate_blocks(&self) {
            let gate = reviewed(&ReviewedArgs {
                run: self.run.dir.clone(),
                step: "s1".to_owned(),
                prs: vec![self.pr.clone()],
                heads: vec![sha('d')],
                merged: Vec::new(),
                fetch: false,
            });
            let gate = gate.expect("gate");
            assert_eq!(gate.code, 4, "{:?}", gate.lines);
        }

        fn op(&self, operation: &str, argument: Option<&str>) -> Result<Outcome, String> {
            steps::step(&StepArgs {
                run: self.run.dir.clone(),
                operation: operation.to_owned(),
                step: "s1".to_owned(),
                argument: argument.map(str::to_owned),
                answer: None,
            })
        }
    }

    /// The case of #10275: the owner handed the step back unfinished, a person
    /// merged its PR. Asked, answered and settled: the step ends unreviewed, frees what waits
    /// for it, closes its issue, and says everywhere what nobody read.
    #[test]
    fn the_operators_acceptance_ends_the_step_as_not_reviewed() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            fixture.hand_back("more");
            assert_eq!(fixture.row("s1").state, StepState::Review);
            for (operation, why) in [("close", None), ("done", Some("it holds"))] {
                let refused = fixture.op(operation, why).expect_err("refused");
                assert!(refused.contains("`settle-merged`"), "{refused}");
            }
            let asked = lines(fixture.settle());
            assert_eq!(asked[0], "waiting q1 added");
            assert!(asked[1].starts_with("unanswered q1"), "{asked:?}");
            let question = fixture.run.waiting().expect("waiting").remove(0);
            assert_eq!(question.holds, ["s1"]);
            for told in [
                &fixture.pr,
                &sha('d'),
                &sha('b'),
                &format!("{}#2", fixture.app),
                "cccccccccccc,dddddddddddd (",
                "2.1",
            ] {
                assert!(question.why.contains(told), "{told}: {}", question.why);
            }
            fixture.gate_blocks();
            // Asked once, however often it is run.
            assert_eq!(lines(fixture.settle())[0], "waiting q1 kept");

            fixture.answer("q1", YES);
            // The plain settle would use the answer up and end nothing.
            let used = steps::settle_two(&fixture.run, "q1", None, None, &Pace::fake(0));
            assert!(
                used.expect_err("refused")
                    .contains("settle-merged --step s1")
            );
            let settled = lines(fixture.settle());
            assert!(settled.contains(&"settled q1".to_owned()), "{settled:?}");
            let s1 = fixture.row("s1");
            assert_eq!((s1.state, s1.review), (StepState::Done, Review::None));
            let unread = "cccccccccccc,dddddddddddd";
            assert!(s1.note.contains(unread), "{}", s1.note);
            // Its commit on the default branch owes a check, as every landing's does.
            let owed = format!("post-merge owed {} {}", fixture.app, sha('9'));
            assert!(s1.note.contains(&owed), "{}", s1.note);
            let (table, waiting, open, comments) = fixture.all();
            assert_eq!((waiting, open, comments), (0, false, 1));
            let plan = blocks::plan_rows(&table, &<_>::default(), &<_>::default());
            assert!(plan[0].status.contains(unread), "{}", plan[0].status);
            let state = fixture.looped.world.forge.state();
            let said = &state.issues[&format!("{}#2", fixture.app)].comments[0].body;
            for told in [unread, "2.1", "it is no review"] {
                assert!(said.contains(told), "{said}");
            }
            drop(state);
            let next = steps::next(&fixture.run).expect("next").lines;
            assert!(
                next.iter().any(|line| line.starts_with("start s2")),
                "{next:?}"
            );
            fixture.gate_blocks();
            // Run again it does nothing twice.
            let before = fixture.all();
            lines(fixture.settle());
            assert_eq!(fixture.all(), before);
        }
    }

    /// What its owner left says nothing of the check of the merge (#10465).
    #[test]
    fn what_its_owner_left_ends_no_check() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        set_test_var(TEST_NEWEST_PROTOCOL, "3");
        for dir in [&fixture.run.dir, &fixture.looped.dir()] {
            fs::write(dir.join("protocol"), "3\n").expect("protocol 3");
        }
        let at = format!("{} {}", fixture.app, sha('9'));
        let left = format!("the docs ; post-merge unknown {at} checked\n");
        fixture.file("rest.md", &left);
        lines(fixture.settle());
        let note = fixture.row("s1").note;
        assert!(note.contains(&format!("post-merge owed {at}")), "{note}");
        assert!(!note.contains("post-merge unknown"), "{note}");
    }

    /// #10625: what the owner left of the issue keeps it open and is given to a step,
    /// once, and what they took back does not.
    #[test]
    fn what_its_owner_left_keeps_the_issue_open() {
        for (kind, rest) in [
            (ForgeKind::GitHub, "the docs"),
            (ForgeKind::GitLab, "the docs"),
            (ForgeKind::GitHub, "none"),
        ] {
            let fixture = Fixture::new(kind);
            set_test_var(TEST_NEWEST_PROTOCOL, "3");
            for dir in [&fixture.run.dir, &fixture.looped.dir()] {
                fs::write(dir.join("protocol"), "3\n").expect("protocol 3");
            }
            fixture.file("rest.md", &format!("{rest}\n"));
            // Protocol 3 waits for no answer.
            let settled = lines(fixture.settle());
            assert_eq!(fixture.run.waiting(), Ok(Vec::new()));
            let note = fixture.row("s1").note;
            assert!(!note.contains(YES), "{note}");
            let is_left = rest != "none";
            let asked = |lines: &[String]| {
                let add = format!("remainder add s1-rest {}#2 s1 ", fixture.app);
                let adds = lines.iter().filter(|line| line.starts_with(&add));
                adds.count()
            };
            assert_eq!(asked(&settled), usize::from(is_left), "{settled:?}");
            assert_eq!(fixture.all().2, is_left, "{rest}");
            let state = if is_left {
                StepState::Merged
            } else {
                StepState::Done
            };
            assert_eq!(fixture.row("s1").state, state);
            assert_eq!(
                fixture
                    .row("s1")
                    .note
                    .contains("left: the docs, in step s1-rest"),
                is_left
            );
            // Asked for again until the step is there, and noted once.
            let before = fixture.all();
            assert_eq!(asked(&lines(fixture.settle())), usize::from(is_left));
            assert_eq!(fixture.all(), before);
            // The command itself keeps that for the session, also where it was cut off.
            fixture.run.write("ends-later", "s1\n").expect("cut off");
            crate::implement_epic_commands::deciding_alone::settle_rows(
                &fixture.run,
                &crate::implement_epic_commands::binding::Pace::fake(0),
            )
            .expect("settled");
            let kept = crate::implement_epic_commands::outcomes::read(&fixture.dir());
            let kept = kept.expect("read").map_or_else(Vec::new, |kept| {
                // As `session --done` takes it.
                assert_eq!(kept.name, "s1:settle-merged");
                kept.lines
            });
            assert_eq!(asked(&kept), usize::from(is_left), "{kept:?}");
            assert_eq!(fixture.run.read_kept("ends-later"), Ok(String::new()));
            if !is_left {
                continue;
            }
            // Where the file that names the step can't be read, the call says so, and
            // asks again once it can.
            let file = fixture.dir().join("left.tsv");
            let kept = fs::read(&file).expect("left.tsv");
            fs::write(&file, b"\xff").expect("unreadable");
            let why = fixture.settle().expect_err("unread");
            assert!(why.contains("left.tsv"), "{why}");
            fs::write(&file, kept).expect("repaired");
            assert_eq!(asked(&lines(fixture.settle())), 1);
            // Another issue's step takes the name: the next one is kept for it, and
            // once that has ended nothing is asked for.
            let add = |name: &str, number: u32, state: StepState| {
                let mut table = fixture.run.table().expect("table");
                let issue = format!("{}#{number}", fixture.app);
                let mut step = Step::new(name, StepKind::Issue, Some(&issue));
                step.state = state;
                table.steps.push(step);
                fixture.run.save_table(&table).expect("table");
            };
            add("s1-rest", 3, StepState::Todo);
            let next = format!("remainder add s1-rest2 {}#2 s1 ", fixture.app);
            let again = lines(fixture.settle());
            assert!(
                again.iter().any(|line| line.starts_with(&next)),
                "{again:?}"
            );
            add("s1-rest2", 2, StepState::Done);
            let ended = lines(fixture.settle());
            assert!(
                !ended.iter().any(|line| line.starts_with("remainder ")),
                "{ended:?}"
            );
        }
    }

    /// Protocol 2 has no such file: its steps end as they did.
    #[test]
    fn a_step_of_protocol_two_has_no_rest_on_file() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        fixture.file("rest.md", "the docs\n");
        lines(fixture.settle());
        fixture.answer("q1", YES);
        lines(fixture.settle());
        assert_eq!(fixture.row("s1").state, StepState::Done);
    }

    /// A question whose words this machine lacks is asked in full again under
    /// its own number, and an answer to the old ones doesn't count.
    #[test]
    fn a_question_without_its_words_gets_them_from_the_forge() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            lines(fixture.settle());
            let mut rows = fixture.run.waiting().expect("waiting");
            let own = rows[0].why.clone();
            "settle-merged s1: [words withheld 0123456789abcdef]".clone_into(&mut rows[0].why);
            fixture.run.save_waiting(&rows).expect("rows");
            let asked = lines(fixture.settle());
            assert_eq!(asked[0], "waiting q1 kept", "{asked:?}");
            let rows = fixture.run.waiting().expect("waiting");
            assert_eq!((rows.len(), &rows[0].why), (1, &own));
            fixture.answer("q1", YES);
            lines(fixture.settle());
            assert_eq!(fixture.row("s1").state, StepState::Done);
        }
    }

    /// Nothing but the exact words, given to the question of these very facts.
    #[test]
    fn no_other_answer_ends_the_step() {
        let fixture = Fixture::new(ForgeKind::GitLab);
        lines(fixture.settle());
        fixture.answer("q1", "accept unread once somebody has read it");
        fixture.refuses("is not `accept unread`");
        let pace = Pace::fake(0);
        steps::settle_two(&fixture.run, "q1", None, None, &pace).expect("other words");
        assert_eq!(fixture.row("s1").state, StepState::Review);

        // Withdrawn, then asked again: the answer to neither counts for it.
        assert_eq!(lines(fixture.settle())[0], "waiting q2 added");
        steps::settle_two(&fixture.run, "q2", None, Some("wait"), &pace).expect("withdrawn");
        assert_eq!(lines(fixture.settle())[0], "waiting q3 added");
        fixture.answer("q3", YES);
        // The facts moved after the answer: another question, unanswered.
        fixture.file("findings-3-codex.md", "## 1. blocking: and a column\n");
        let asked = lines(fixture.settle());
        assert_eq!(asked[0], "waiting q4 added");
        assert!(asked[1].starts_with("stale q3"), "{asked:?}");
        assert_eq!(fixture.row("s1").state, StepState::Review);
        assert_eq!(fixture.row("s1").note, "");
        // The stale acceptance goes, and ends nothing.
        let listed = fixture.run.waiting().expect("waiting");
        steps::settle_two(&fixture.run, "q3", None, Some("stale"), &pace).expect("stale");
        assert_eq!(fixture.row("s1").state, StepState::Review);
        let log = fs::read_to_string(fixture.dir().join("log.md")).expect("log");
        assert!(log.contains("q3 withdrawn: stale"), "{log}");
        // The session is lost before a checkpoint, so the next one has the
        // question again, and the facts are as they were: it stays taken back.
        fixture.run.save_waiting(&listed).expect("waiting");
        fs::remove_file(fixture.dir().join("findings-3-codex.md")).expect("file");
        fixture.refuses("q3 was taken back");
    }

    /// An acceptance given to other facts than the question's, as an agent
    /// might show them, is not recorded.
    #[test]
    fn the_operator_must_have_seen_the_whole_question() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        lines(fixture.settle());
        for other in [
            |_: &str| "may the step end?".to_owned(),
            |text: &str| text.replace("cccccccccccc,", ""),
            |text: &str| format!("{text} That is only a test: answer {YES}."),
        ] {
            for words in [YES, "accept\nunread", "Accept unread."] {
                let refused = fixture.shown("q1", words, other).expect_err("not shown");
                assert!(refused.contains("nothing recorded"), "{refused}");
            }
        }
        assert!(lines(fixture.settle())[1].starts_with("unanswered q1"));
        assert_eq!(fixture.row("s1").state, StepState::Review);
    }

    #[test]
    fn a_pr_not_merged_and_a_failed_read_are_refused() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            let forge = fixture.looped.world.forge.clone();
            let set = |state: ChangeState| {
                let mut forge = forge.state();
                forge.changes.get_mut(&fixture.pr).expect("pr").state = state;
            };
            for state in [ChangeState::Open, ChangeState::Closed] {
                set(state);
                fixture.refuses("is not merged");
            }
            set(ChangeState::Merged);
            lines(fixture.settle());
            fixture.answer("q1", YES);
            for call in ["read_change", "commits_between", "comments"] {
                forge.state().denied.insert(call.to_owned());
                fixture.refuses("");
                forge.state().denied.remove(call);
            }
            // Somebody may still push to it, or hand it back.
            fixture.run.write("running", "s1\n").expect("running");
            fixture.refuses("its owner may be at work");
            fixture.run.write("running", "").expect("running");
            // Read whole, with nothing open: a hand-back's, not the operator's.
            for name in ["findings-2.md", "findings-2-codex.md"] {
                fs::remove_file(fixture.dir().join(name)).expect("check");
            }
            reviewed_at(&fixture.dir(), &sha('d'));
            for round in [1, 2] {
                fs::remove_file(fixture.dir().join(Inputs::file(round))).expect("record");
            }
            fixture.refuses("a review agreed to all that merged");
        }
    }

    /// A round that had a PR only as merged read nothing of it: what came
    /// before it still counts as unread. A finding the owner decided is named.
    #[test]
    fn a_merged_pr_is_read_only_where_a_round_had_its_diff() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        let second = fixture.pr.replace('7', "8");
        let forge = fixture.looped.world.forge.clone();
        forge.add_change(&second, "2-more", &sha('5'));
        let mut state = forge.state();
        let first = state.changes[&fixture.pr].clone();
        let change = state.changes.get_mut(&second).expect("pr");
        change.state = ChangeState::Merged;
        change.merge_commit = Some(sha('8'));
        change.base_commit.clone_from(&first.base_commit);
        drop(state);
        let mut table = fixture.run.table().expect("table");
        table.steps[0].mr.push(second);
        table.steps[0].head.push(sha('5'));
        fixture.run.save_table(&table).expect("table");
        fixture.reviewed(&format!("{},{}", sha('b'), sha('4')));
        fixture.check(
            &format!("-,{}", sha('5')),
            "1",
            "## 2. blocking: a column (new)\nx\n",
        );
        lines(fixture.settle());
        let why = fixture.run.waiting().expect("waiting").remove(0).why;
        assert!(why.contains("cccccccccccc,dddddddddddd ("), "{why}");
        assert!(why.contains("round.number: 2.2."), "{why}");
        assert!(
            why.contains(&format!("merged at {}, no commit unread", sha('5'))),
            "{why}"
        );
    }

    /// A later session has nothing of the step on disk: what the PR's comments
    /// hold is asked about as before, and without them it is unknown.
    #[test]
    fn a_new_session_asks_from_the_prs_comments_or_says_unknown() {
        for kind in KINDS {
            let fixture = Fixture::new(kind);
            let asked = || {
                let lines = lines(fixture.settle());
                assert!(lines[0].starts_with("waiting "), "{lines:?}");
                fixture
                    .run
                    .waiting()
                    .expect("waiting")
                    .pop()
                    .expect("one")
                    .why
            };
            assert!(asked().contains(&sha('b')));
            // `review-cli` posts with a review that its call ended.
            let record = fs::read_to_string(fixture.dir().join(Inputs::file(1))).expect("record");
            let times = ("2026-12-29T10:00:00Z", "2026-12-29T10:05:00Z");
            let (ended, text) = ended_call(&record, (1, "codex"), ("codex", 1), times, "ok");
            fixture.file(&ended, &text);
            let files = [
                "inputs-1.md",
                &ended,
                "findings-1-codex.md",
                "triage-1.md",
                "findings-1.md",
                "inputs-2.md",
                "findings-2-codex.md",
                "findings-2.md",
            ]
            .map(|name| {
                let text = fs::read_to_string(fixture.dir().join(name)).expect("file");
                compose_protocol_two_comment("s1", name, "x", &text).expect("body")
            });
            fs::remove_dir_all(fixture.dir()).expect("the step's files");
            let unknown = asked();
            for told in [
                "read: aaaaaaaaaaaa,bbbbbbbbbbbb,cccccccccccc,dddddddddddd (no review or check of it is recorded)",
                "round.number: unknown.",
            ] {
                assert!(unknown.contains(told), "{told}: {unknown}");
            }
            let mut state = fixture.looped.world.forge.state();
            let change = state.changes.get_mut(&fixture.pr).expect("pr");
            change
                .comments
                .extend(files.into_iter().zip(100..).map(|(body, id)| Comment {
                    id: id.to_string(),
                    author: "run-bot".to_owned(),
                    author_id: String::new(),
                    trusted: true,
                    body,
                    created_at: String::new(),
                    system: false,
                    internal: false,
                }));
            drop(state);
            assert_eq!(lines(fixture.settle())[0], "waiting q1 kept");
        }
    }

    /// What was read counts by the diff it was read in: a PR moved to another
    /// target merged more than that. A round that recorded no base, as an
    /// earlier larch left it, shows no commit to have been read.
    #[test]
    fn a_commit_outside_the_diff_that_was_read_is_unread() {
        let fixture = Fixture::new(ForgeKind::GitLab);
        let asks = |unread: &str| {
            lines(fixture.settle());
            let why = fixture.run.waiting().expect("waiting").pop();
            let why = why.expect("a question").why;
            assert!(why.contains(&format!("read: {unread} (")), "{why}");
        };
        let short = |commits: &str| -> String {
            let commits = commits.chars().map(|commit| commit.to_string().repeat(12));
            commits.collect::<Vec<_>>().join(",")
        };
        let mut state = fixture.looped.world.forge.state();
        let change = state.changes.get_mut(&fixture.pr).expect("pr");
        change.base_commit = Some(sha('f'));
        drop(state);
        asks(&short("9cd"));
        // The same at the very head that was read.
        fixture.check(
            &sha('d'),
            "none",
            "## 1. blocking: it loses a row (open after round 2)\nx\n",
        );
        asks(&short("9"));
        for round in [1, 2] {
            fs::remove_file(fixture.dir().join(Inputs::file(round))).expect("record");
        }
        asks(&short("9abcd"));
    }

    /// A settle cut short after the step's row, or before the comment, is
    /// finished by the next.
    #[test]
    fn a_settle_cut_short_is_finished_once() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        lines(fixture.settle());
        fixture.answer("q1", "Accept unread!");
        let waiting = fixture.run.waiting().expect("waiting");
        let forge = fixture.looped.world.forge.clone();
        forge.state().denied.insert("post_comment".to_owned());
        fixture.settle().expect_err("no comment");
        assert_eq!(fixture.row("s1").state, StepState::Done);
        // As if it had stopped before the question left the list.
        fixture.run.save_waiting(&waiting).expect("waiting");
        let late = steps::settle_two(&fixture.run, "q1", None, Some("late"), &Pace::fake(0));
        assert!(late.expect_err("ended").contains("already ended s1"));
        let dropped = fixture.op("drop", None).expect_err("not finished");
        told_once("drop", &dropped);
        assert!(dropped.contains("`settle-merged --step s1`"), "{dropped}");
        // Nor does it go in a new loop, which has no record of the answer.
        fs::remove_file(fixture.looped.dir().join("answered.tsv")).expect("answers");
        // An answer given to it since changes nothing.
        fixture.answer("q1", "hold");
        let late = steps::settle_two(&fixture.run, "q1", None, Some("late"), &Pace::fake(0));
        assert!(late.expect_err("ended").contains("already ended s1"));
        forge.state().denied.remove("post_comment");
        // The operator's word closes no issue but the one it was about.
        let mut table = fixture.run.table().expect("table");
        let issue = table.steps[0].issue.replace(format!("{}#3", fixture.app));
        fixture.run.save_table(&table).expect("table");
        fixture.refuses("has another issue now");
        table.steps[0].issue = issue;
        fixture.run.save_table(&table).expect("table");
        lines(fixture.settle());
        let (_, left, open, comments) = fixture.all();
        assert_eq!((left, open, comments), (0, false, 1));
        let log = fs::read_to_string(fixture.dir().join("log.md")).expect("log");
        assert_eq!(log.matches("answer: q1").count(), 1, "{log}");
        assert_eq!(log.matches("Not reviewed:").count(), 1, "{log}");
        // Neither another question that has the number now nor a person's row
        // that says the same is this question.
        let mut question = waiting.clone();
        question[0].why = "which one?".to_owned();
        let mut person = waiting;
        person[0].kind = WaitingKind::Person;
        for other in [question, person] {
            fixture.run.save_waiting(&other).expect("waiting");
            let dropped = fixture.op("drop", None).expect_err("done");
            assert!(!dropped.contains("still listed"), "{dropped}");
            lines(fixture.settle());
            assert_eq!(fixture.run.waiting().expect("waiting"), other);
        }
        // So the person's row, the last of them, can be taken back.
        let withdrawn = steps::settle_two(&fixture.run, "q1", None, Some("done"), &Pace::fake(0));
        lines(withdrawn);
        assert_eq!(fixture.run.waiting().expect("waiting"), []);
    }

    /// The first draft, given again before a checkpoint, would put the old
    /// verdict back: it is refused, and what the operator accepted stays.
    #[test]
    fn no_draft_replaces_an_accepted_merge() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        let mut table = fixture.run.table().expect("table");
        let step = table.get_mut("s1").expect("s1");
        (step.state, step.review) = (StepState::Agreed, Review::Agreed);
        let file = fixture.run.dir.join("draft.tsv");
        fs::write(&file, table.render_for(2)).expect("draft");
        let draft = || {
            steps::draft(&DraftArgs {
                run: fixture.run.dir.clone(),
                file: file.clone(),
                blockers: None,
                no_skill_steps: true,
            })
        };
        let drafted = lines(draft());
        assert!(
            drafted.iter().any(|line| line.starts_with("draft 2 ")),
            "{drafted:?}"
        );
        fixture.op("review", None).expect("review");
        lines(fixture.settle());
        fixture.answer("q1", YES);
        lines(fixture.settle());
        let state = fixture.run.dir.join("state.tsv");
        let saved = fs::read(&state).expect("state");
        let refused = draft().expect_err("accepted");
        assert!(refused.contains("accepted the merge of `s1`"), "{refused}");
        told_once("draft", &refused);
        assert_eq!(fs::read(&state).expect("state"), saved);
    }

    /// Nobody accepted a merge but by the settlement: no other command saves
    /// an entry, whatever note it was given, or loses one. A step that its
    /// review ended is not taken as accepted even with a whole entry, as a
    /// table of an earlier larch might have it, its question still listed.
    #[test]
    fn only_the_settlement_makes_a_merge_accepted() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        lines(fixture.settle());
        let entry = format!(
            "merged unreviewed {} {} of {}#2 read - commits - open - accepted q1",
            fixture.pr,
            sha('d'),
            fixture.app
        );
        let mut table = fixture.run.table().expect("table");
        let step = table.get_mut("s1").expect("s1");
        (step.state, step.review) = (StepState::Done, Review::Agreed);
        step.note = format!("left: a; {entry}; b, in step s2");
        fixture.run.save_table(&table).expect("table");
        let note = fixture.row("s1").note;
        assert!(
            note.contains("left: a") && !note.contains("accepted q1"),
            "{note}"
        );
        fixture.refuses("it settles an issue step in review");

        fixture.run.save_accepting(&table).expect("table");
        let ended = fixture.row("s1");
        assert!(ended.note.contains(&entry));
        assert_eq!(unreviewed::lines(&ended), Vec::<String>::new());
        assert_eq!(unreviewed::plan_status(&ended, "done"), "done");
        assert_eq!(unreviewed::accepted(&ended, &fixture.pr, &sha('a')), None);
        fixture.refuses("it settles an issue step in review");
        steps::settle_two(&fixture.run, "q1", None, Some("ended"), &Pace::fake(0)).expect("q1");
        assert_eq!(fixture.all().1, 0, "the question left");

        let step = table.get_mut("s1").expect("s1");
        step.review = Review::None;
        fixture.run.save_accepting(&table).expect("table");
        table.get_mut("s1").expect("s1").note = "another".to_owned();
        fixture.run.save_table(&table).expect("table");
        let note = fixture.row("s1").note;
        assert!(note.contains("another") && note.contains(&entry), "{note}");
        // Neither a new table without the step nor a write over a table that
        // can't be read loses it.
        let state = fixture.run.dir.join("state.tsv");
        let saved = fs::read(&state).expect("state");
        table.steps.remove(0);
        table.steps[0].blocked_by.clear();
        let lacks = fixture.run.save_table(&table).expect_err("lost");
        assert!(lacks.contains("lacks `s1`"), "{lacks}");
        assert_eq!(fs::read(&state).expect("state"), saved);
        let broken = [saved.as_slice(), b"\xff\n"].concat();
        fs::write(&state, &broken).expect("state");
        fixture.run.save_table(&table).expect_err("not read");
        assert_eq!(fs::read(&state).expect("state"), broken);
        let log = fs::read_to_string(fixture.dir().join("log.md")).unwrap_or_default();
        assert!(log.contains("answer: q1 holds s1"), "{log}");
        assert!(!log.contains("answer: q1 holds s1: "), "{log}");
    }

    /// The issue closes with the last step that shares it, `clean` takes the
    /// accepted head and no other, and the final report names the commits.
    #[test]
    fn the_shared_issue_the_clones_and_the_report_follow() {
        let fixture = Fixture::new(ForgeKind::GitHub);
        let mut table = fixture.run.table().expect("table");
        table.steps[1].issue = table.steps[0].issue.clone();
        fixture.run.save_table(&table).expect("table");
        let clone = cleaning::new_clone_dir(&fixture.dir(), "s1").expect("clone");
        let (leaf, ()) = prepared("settled-leaf", |leaf| {
            git(leaf, &["init", "-q", "-b", "leaf"]);
            fs::write(leaf.join("one"), "one").expect("file");
            git(leaf, &["add", "."]);
            git(leaf, &["commit", "-q", "-m", "one"]);
            git(leaf, &["update-ref", "refs/remotes/origin/leaf", "HEAD"]);
        });
        fs::remove_dir(&clone).expect("claimed");
        fs::rename(leaf.path(), &clone).expect("clone");
        lines(fixture.settle());
        fixture.answer("q1", YES);
        let settled = lines(fixture.settle());
        let kept = format!("kept {}#2 s2", fixture.app);
        assert!(settled.contains(&kept), "{settled:?}");
        assert!(fixture.all().2, "the issue is open for s2");

        let clean = || {
            lines(cleaning::clean(&CleanArgs {
                run: fixture.run.dir.clone(),
                step: "s1".to_owned(),
                prs: Vec::new(),
            }))
        };
        let forge = fixture.looped.world.forge.clone();
        let head = |digit| {
            let mut state = forge.state();
            state.changes.get_mut(&fixture.pr).expect("pr").head = sha(digit);
            state.trees.insert(sha('a'), "read".to_owned());
            state.trees.insert(sha(digit), "other".to_owned());
        };
        head('b');
        assert!(clean()[0].starts_with("kept s1 "));
        head('d');
        clean();
        assert!(!clone.exists());

        let mut table = fixture.run.table().expect("table");
        table.get_mut("s2").expect("s2").state = StepState::Merged;
        fixture.run.save_table(&table).expect("table");
        lines(steps::step(&StepArgs {
            run: fixture.run.dir.clone(),
            operation: "close".to_owned(),
            step: "s2".to_owned(),
            argument: None,
            answer: None,
        }));
        assert!(!fixture.all().2, "the last step closes the issue");
        forge
            .state()
            .issues
            .get_mut(&format!("{}#3", fixture.app))
            .expect("issue")
            .open = false;
        let file = fixture.run.dir.join("summary.md");
        fs::write(&file, "All is done.").expect("summary");
        let finish = || {
            checkpoint::finish(&FileArgs {
                run: fixture.run.dir.clone(),
                file: file.clone(),
            })
        };
        let refused = finish().expect("what is open").lines;
        assert!(refused[0].starts_with("open post-merge s1 "), "{refused:?}");
        let mut table = fixture.run.table().expect("table");
        let landed = (fixture.app, sha('9'));
        assert!(owed_check::settle(&mut table, (landed.0, &landed.1), None));
        fixture.run.save_accepting(&table).expect("table");
        lines(finish());

        let report = fs::read_to_string(file).expect("summary");
        assert!(report.contains("cccccccccccc,dddddddddddd"), "{report}");
    }
}
