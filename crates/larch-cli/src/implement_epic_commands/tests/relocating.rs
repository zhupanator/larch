//! `loop-relocate` (#10130): a run that its repository's move stopped goes on
//! under the present name.
#[cfg(test)]
mod relocating_tests {
    use super::super::{
        FakeWorkspace, World,
        approvals_restore::approvals_restore_tests::killed_lift,
        block_on, lines,
        loop_ledger::loop_ledger_tests::{Loop, value},
        publishing::publishing_tests::{inputs, place},
        reviewed_at,
    };
    use crate::implement_epic_commands::{
        ApprovalsRestoreArgs, CheckpointArgs, LoopRelocateArgs, RoundFetchArgs, Run,
        WaitingAddArgs,
        account::EpicAccount,
        approvals::approvals_restore,
        attempts::land,
        binding::{Pace, epic_host},
        bindings::{self, set_test_var},
        checkpoint::checkpoint_verb,
        granting::give,
        installation, lasting,
        ledger::{self, ledger},
        locks, looping, moving,
        programs::set_test_programs,
        recording::keep_line_in,
        recovering::RECOVERED,
        relocating::{relocate, set_test_break},
        round_files::round_fetch,
        steps::waiting_add,
    };
    use larch_adapters::accounts::AccountError;
    use larch_core::accounts::AccountDecision;
    use larch_core::implement_epic::{
        blocks::{self, DurableState},
        forge::{ChangeState, FailureKind, ForgeKind, Moved},
        handback::{
            recording::{RecordLine, digest},
            unfinished::Unfinished,
        },
        landing::{SentAs, SentMerge, lock_line},
        last_line,
        ledger::{ledger_running, loop_key, state_name},
        lift::disk,
        relocation::{RELOCATIONS, Relocation, rename_project},
        rounds::compose_protocol_two_comment,
        shared_notes,
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::{AnsweringRunner, git};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::Arc,
    };

    const CONTINUATION: &str =
        "#### Where the run stands\nPR a/app#8.\n#### First\nx\n#### Instructions\nx\n";
    const PROSE: &str = "It moved from a/app once.\n";

    fn key(epic: &str) -> String {
        loop_key(&epic_host(epic).expect("its host"), epic)
    }

    /// The folder of `epic` in larch's state directory.
    fn epic_dir(epic: &str) -> PathBuf {
        let all = bindings::state_dir().expect("the state directory");
        all.join(state_name(&key(epic)))
    }

    /// A loop whose only session a move stopped, and what it left.
    struct Stopped {
        looped: Loop,
        old: PathBuf,
        run: PathBuf,
        number: String,
        /// The limit the next session starts with.
        limit: Option<&'static str>,
    }

    fn there(to: &str) -> Moved {
        Moved {
            from: "a/app".to_owned(),
            id: Some(7),
            to: Some(to.to_owned()),
        }
    }

    /// Move `a/app`, its issues and its changes to `new/r` on the forge.
    fn moves(world: &World) {
        let mut state = world.forge.state();
        let issues = std::mem::take(&mut state.issues);
        state.issues = issues
            .into_iter()
            .map(|(name, issue)| (name.replace("a/app#", "new/r#"), issue))
            .collect();
        state
            .moved_projects
            .insert("a/app".to_owned(), there("new/r"));
    }

    fn sent_merge(pr: &str) -> String {
        let head = "1".repeat(40);
        format!("{pr}\t{head}\t{head}\tmerge\t5\n")
    }

    /// The record of one post on `pr`, whose text names the old one.
    fn post(pr: &str, state: &str) -> String {
        format!(
            r#"[
  {{
    "step": "1",
    "pr": "{pr}",
    "account": "larch",
    "file": "findings-1.md",
    "occurrence": 1,
    "digest": "d",
    "source": "s",
    "state": "{state}",
    "sends": 1,
    "comment": null,
    "before": [],
    "body": "in a/app#8"
  }}
]
"#
        )
    }

    /// The receipt of the hand-back `text`, recorded an hour from now: after
    /// any time the file has.
    fn receipt(text: &str) -> RecordLine {
        RecordLine {
            digest: digest(text.as_bytes()),
            path: "handback.md".to_owned(),
            verdict: "agreed".to_owned(),
            when: jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1),
            written: None,
        }
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the record takes a decision that may have failed"
    )]
    fn under(label: &str) -> Result<AccountDecision, AccountError> {
        Ok(AccountDecision {
            label: Some(label.to_owned()),
            ..AccountDecision::default()
        })
    }

    fn stopped() -> Stopped {
        stopped_as(true)
    }

    /// With `ended` false the session has no hand-back and no end, as when the
    /// larch the loop is pinned to is too old to end it, and its driver is gone.
    fn stopped_as(ended: bool) -> Stopped {
        stopped_with(ended, None)
    }

    /// As [`stopped_as`], in a loop of `limit` steps.
    fn stopped_with(ended: bool, limit: Option<&str>) -> Stopped {
        // The one program the relocation starts: it sets a clone's `origin`.
        let sets_url = |line: &[&str]| line.contains(&"set-url");
        set_test_programs(Arc::new(AnsweringRunner::git_in_process(sets_url)));
        let looped = Loop::new(ForgeKind::GitHub);
        let number = looped.epic.split_once('#').expect("reference").1.to_owned();
        let steps = vec![Step::new("1", StepKind::Issue, Some("a/app#5"))];
        let mut table = StateTable::new(steps);
        table.protocol = 2;
        shared_notes::define(&mut table, "rules", "Read a/app#9 first.").expect("shared note");
        shared_notes::join(&mut table, "rules", &["1".to_owned()]).expect("joined");
        let state = DurableState {
            table,
            ..DurableState::default()
        };
        let state = blocks::render_state_for(&state, 2);
        let body = blocks::write_block(PROSE, "state", Some(&state)).expect("state");
        looped
            .world
            .forge
            .state()
            .issues
            .get_mut(looped.epic)
            .expect("epic")
            .body = body;
        let started = looped
            .start_limited(&looped.scratch(), Some("2"), &[], None, limit)
            .expect("loop-start");
        let since = limit.map(|_| value(&started, "limit"));
        let (run, _) = looped.run_limited(1, value(&started, "id"), since);
        let file = run.join("continue.md");
        fs::write(&file, CONTINUATION).expect("continuation");
        let step = run.join("steps/1");
        fs::create_dir_all(step.join("posting/findings-1.md")).expect("step");
        for (name, text) in [
            ("merge-sent.tsv", sent_merge("a/app#8").as_str()),
            ("round-1", "2026-01-01T00:00:00Z\ta/app#8\n"),
            ("handback.md", "mr: a/app#8\n"),
            ("inputs-1.md", "pr: a/app#8\n"),
            ("log.md", "- opened a/app#8\n"),
            (
                "posting/findings-1.md/record.json",
                &post("a/app#8", "unknown"),
            ),
        ] {
            fs::write(step.join(name), text).expect(name);
        }
        let clone = step.join("clones/1-1");
        fs::create_dir_all(&clone).expect("clone");
        git(&clone, &["init", "-q"]);
        let url = "https://github.com/a/app.git";
        git(&clone, &["remote", "add", "origin", url]);
        if ended {
            looped.hand_back(1, "blocked", &run, &file.display().to_string(), "none");
        }
        // Its transcript is empty here: a person settled what it left.
        let settled = format!("{}\t-\tnothing runs\n", value(&started, "id"));
        fs::write(looped.dir().join(RECOVERED), settled).expect("settled");
        moves(&looped.world);
        if ended {
            looped.end_as(false).expect("loop-end");
        } else {
            let env = &crate::implement_epic_commands::bindings::env;
            let locks = looping::epic_locks(looped.epic, env);
            fs::remove_file(locks.expect("locks").looping).expect("the driver's lock");
        }
        // An earlier owner's receipt says nothing of the hand-back there now.
        keep_line_in(&step.join("recorded.tsv"), &receipt("mr: a/app#7\n")).expect("receipt");
        let old = looped.dir();
        Stopped {
            looped,
            old,
            run,
            number,
            limit: limit.map(|_| "2"),
        }
    }

    impl Stopped {
        /// Leave the recording of step 1's hand-back, whose PR is in `project`,
        /// broken off.
        fn leave_recording(&self, project: &str) {
            let run = self.run.display().to_string();
            self.leave_recording_of(project, ("agreed", StepState::Agreed), run);
        }

        /// As [`Self::leave_recording`], of a `verdict` that leads to `state`,
        /// begun in `run`.
        fn leave_recording_of(
            &self,
            project: &str,
            (verdict, state): (&str, StepState),
            run: String,
        ) {
            let mut start = Step::new("1", StepKind::Issue, Some(&format!("{project}#5")));
            start.state = StepState::Review;
            let mut end = start.clone();
            end.state = state;
            end.mr = vec![format!("{project}#8")];
            end.head = vec!["1".repeat(40)];
            let step = self.run.join("steps/1");
            let text = format!("mr: {project}#8\n");
            let kept = Unfinished {
                run,
                digest: digest(text.as_bytes()),
                owner: "-".to_owned(),
                verdict: verdict.to_owned(),
                began: jiff::Timestamp::now(),
                moves: vec![format!("the comment on {project}#5")],
                whole: true,
                rows: vec![start, end],
                unclear: None,
                question: None,
                rest: Vec::new(),
                landing: None,
                shown: None,
            };
            fs::write(step.join("handback.md"), &text).expect("hand-back");
            fs::write(step.join("recording.md"), &text).expect("copy");
            fs::write(step.join("recording.json"), kept.render()).expect("recording");
        }

        /// The run's continuation: it names the step whose recording is open.
        fn continuation(&self) -> String {
            let step = self.run.join("steps/1");
            if step.join("recording.json").exists() {
                CONTINUATION.replace(
                    "\nx\n#### I",
                    &format!("\nCarry {}.\n#### I", step.display()),
                )
            } else {
                CONTINUATION.to_owned()
            }
        }

        /// Hand back the session with a continuation in form: no step has a
        /// receipt that the last checkpoint lacks.
        fn hand_back(&self, verdict: &str) {
            fs::remove_file(self.run.join("steps/1/recorded.tsv")).expect("receipt");
            let file = self.run.join("continue.md").display().to_string();
            self.looped.hand_back(1, verdict, &self.run, &file, "none");
        }

        /// Save step 1 as done.
        fn finish_step(&self) {
            let run = Run {
                dir: self.run.clone(),
            };
            let mut table = run.saved_table().expect("table");
            table.get_mut("1").expect("row").state = StepState::Done;
            run.save_recorded(&table, "1").expect("table");
        }

        fn relocate(&self, to: &str, dry_run: bool) -> Result<Vec<String>, String> {
            let args = LoopRelocateArgs {
                dir: self.old.clone(),
                from: None,
                to: to.to_owned(),
                dry_run,
            };
            relocate(&args, &Pace::fake(0)).map(|outcome| lines(Ok(outcome)))
        }

        /// `loop-relocate` of the repository of a step.
        fn relocate_step(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
            let args = LoopRelocateArgs {
                dir: self.old.clone(),
                from: Some(from.to_owned()),
                to: to.to_owned(),
                dry_run: false,
            };
            relocate(&args, &Pace::fake(0)).map(|outcome| lines(Ok(outcome)))
        }

        /// Before the repository of a step is another's: the histories of its changes of
        /// name are compared first, and no refusal changes one. Where they are, and what
        /// the longer one says.
        fn histories_come_first(
            &self,
            (path, open, ledger): (&Path, &str, &str),
        ) -> ([PathBuf; 2], String) {
            // Another loop recorded more since: both agree before anything changes.
            lasting::begin(&self.old, &key(self.looped.epic)).expect("a lasting place");
            let words = lasting::all_words(&self.old).expect("the words' place");
            let histories = [self.old.as_path(), words.parent().expect("the place")];
            let [own, lasts] =
                histories.map(|dir| dir.join(larch_core::implement_epic::relocation::RELOCATIONS));
            let line = |to: &str| format!("/a\ta/old\t{to}\t7\tdone\n");
            fs::write(&own, line("a/else")).expect("own");
            fs::write(&lasts, line("a/new")).expect("lasting");
            let was = self.looped.world.forge.state().issues[self.looped.epic]
                .body
                .clone();
            let why = self
                .relocate_step("b/lib", "c/lib")
                .expect_err("other changes");
            assert!(why.contains("other changes of name"), "{why}");
            let round = fs::read_to_string(self.run.join("steps/1/round-1"));
            assert_eq!(round.expect("round"), "x\tb/lib!8\n");
            assert_eq!(
                self.looped.world.forge.state().issues[self.looped.epic].body,
                was
            );
            // No refusal changes either of them: here a session that isn't concluded, and a
            // loop that names the place of another epic.
            fs::remove_file(&own).expect("one that knows less");
            fs::write(path, open).expect("ledger");
            let why = self.relocate_step("b/lib", "c/lib").expect_err("open");
            assert!(why.contains("is not concluded"), "{why}");
            assert!(!own.exists());
            fs::write(path, ledger).expect("ledger");
            let state = histories[1]
                .parent()
                .and_then(Path::parent)
                .expect("the state");
            let other = state.join("0".repeat(32)).join("records");
            fs::create_dir_all(&other).expect("another epic's");
            let named = fs::read_to_string(self.old.join("lasting")).expect("the name");
            fs::write(self.old.join("lasting"), other.display().to_string()).expect("damaged");
            fs::write(&own, line("a/new")).expect("own");
            let why = self.relocate_step("b/lib", "c/lib").expect_err("another's");
            assert!(why.contains("doesn't name the records"), "{why}");
            assert_eq!(fs::read_dir(&other).expect("another's").count(), 0);
            fs::write(self.old.join("lasting"), named).expect("put right");
            fs::remove_file(&own).expect("one that knows less");
            ([own, lasts], line("a/new"))
        }

        fn body(&self) -> String {
            self.looped.world.forge.state().issues[&format!("new/r#{}", self.number)]
                .body
                .clone()
        }

        /// Every file of the loops and runs, with its text, and the epic's.
        fn all(&self) -> Vec<(PathBuf, String)> {
            let mut found = vec![(PathBuf::new(), self.body())];
            let mut left = vec![self.looped.scratch()];
            while let Some(dir) = left.pop() {
                for entry in fs::read_dir(&dir).expect("directory") {
                    let path = entry.expect("entry").path();
                    if path.is_dir() {
                        left.push(path);
                    } else {
                        let text = fs::read(&path).expect("file");
                        found.push((path, String::from_utf8_lossy(&text).into_owned()));
                    }
                }
            }
            found.sort();
            found
        }

        /// All of the run has the new name, its history the old one, and the
        /// next session starts from it.
        fn goes_on(mut self) {
            let epic = format!("new/r#{}", self.number);
            let body = self.body();
            assert!(body.starts_with(PROSE), "{body}");
            let state = blocks::read_block(&body, "state").expect("state");
            assert!(state.contains("new/r#5") && !state.contains("\ta/app#"));
            assert!(!self.old.exists());
            let read = |name: &str| fs::read_to_string(self.run.join(name)).expect(name);
            for (name, text) in [
                ("epic", format!("{epic}\n")),
                (
                    "continue.md",
                    self.continuation().replace("a/app#8", "new/r#8"),
                ),
                ("renamed.tsv", "a/app\tnew/r\t7\n".to_owned()),
                ("steps/1/merge-sent.tsv", sent_merge("new/r#8")),
                ("steps/1/handback.md", "mr: new/r#8\n".to_owned()),
                ("steps/1/inputs-1.md", "pr: a/app#8\n".to_owned()),
                ("steps/1/log.md", "- opened a/app#8\n".to_owned()),
                (
                    "steps/1/posting/findings-1.md/record.json",
                    post("new/r#8", "unknown"),
                ),
            ] {
                assert_eq!(read(name), text, "{name}");
            }
            assert!(read("steps/1/round-1").ends_with("\tnew/r#8\n"));
            let clone = self.run.join("steps/1/clones/1-1");
            assert_eq!(
                git(&clone, &["remote", "get-url", "origin"]).trim(),
                "https://github.com/new/r.git"
            );
            let old_epic = self.looped.epic;
            self.looped.epic = Box::leak(epic.clone().into_boxed_str());
            let dir = self.looped.dir();
            assert_eq!(installation::loop_dirs(&epic).expect("record"), [dir]);
            let left = installation::loop_dirs(old_epic).expect("record");
            assert_eq!(left, [] as [PathBuf; 0]);
            // The driver's next session, in the same loop, from the file.
            let started = self.looped.start_limited(
                &self.looped.scratch(),
                Some("2"),
                &[],
                Some(&self.run.join("continue.md")),
                self.limit,
            );
            let started = started.expect("loop-start");
            assert_eq!(value(&started, "session"), "2");
            let since = self.limit.map(|_| value(&started, "limit"));
            let (run, _) = self.looped.run_limited(2, value(&started, "id"), since);
            let state = fs::read_to_string(run.join("state.tsv")).expect("state");
            assert!(state.contains("new/r#5"), "{state}");
            let table = StateTable::parse_for(&state, 2).expect("table");
            let step = table.get("1").expect("row");
            assert_eq!(step.note, "Read new/r#9 first.");
            assert_eq!(
                (&step.shared[..], &step.note_fault),
                (&["rules".to_owned()][..], &None)
            );
            drop(self);
        }
    }

    #[test]
    fn a_stopped_run_goes_on_under_the_new_name() {
        let stopped = stopped();
        let before = stopped.all();
        let shown = stopped.relocate("new/r", true).expect("dry run");
        assert_eq!(shown.last().expect("last"), "nothing was changed");
        assert_eq!(stopped.all(), before);
        let told = stopped.relocate("new/r", false).expect("loop-relocate");
        let epic = format!("new/r#{}", stopped.number);
        assert!(told.contains(&format!("epic\t{epic}")), "{told:?}");
        let resume = told.last().expect("last");
        assert!(resume.starts_with(&format!("resume\t/implement-epic {epic}")));
        let after = stopped.all();
        assert_eq!(
            stopped.relocate("new/r", false),
            Ok(vec![format!("relocated already\t{epic}")])
        );
        assert_eq!(stopped.all(), after);
        stopped.goes_on();
    }

    /// A last session that has no end, of a loop pinned to another larch than
    /// this one, is ended here, and the next one starts under the new name.
    #[test]
    fn a_session_with_no_end_is_ended_by_the_relocation() {
        let verdict = |dir: &Path| ledger(dir).expect("ledger").pop().expect("row").verdict;
        let stopped = stopped_as(false);
        let pin = fs::read(stopped.old.join("installation.tsv")).expect("pin");
        assert_eq!(verdict(&stopped.old), "-");
        let before = stopped.all();
        let said = "conclude\tsession 1 has no end: it gets a `broken` one, which stops the loop";
        let shown = stopped.relocate("new/r", true).expect("dry run");
        assert!(shown.contains(&said.to_owned()), "{shown:?}");
        assert_eq!(stopped.all(), before);
        let told = stopped.relocate("new/r", false).expect("loop-relocate");
        assert!(told.contains(&said.to_owned()), "{told:?}");
        let epic = format!("new/r#{}", stopped.number);
        let [dir] = &installation::loop_dirs(&epic).expect("record")[..] else {
            panic!("one loop");
        };
        assert_eq!(verdict(dir), "broken");
        assert_eq!(fs::read(dir.join("installation.tsv")).expect("pin"), pin);
        stopped.goes_on();

        // One that may still work: its agent, or its driver.
        let stopped = stopped_as(false);
        fs::remove_file(stopped.old.join(RECOVERED)).expect("settled");
        let before = stopped.all();
        let why = stopped.relocate("new/r", false).expect_err("at work");
        assert!(why.contains("is not at rest"), "{why}");
        assert_eq!(stopped.all(), before);
        // The epic of a step's repository that moved can be read.
        let why = stopped
            .relocate_step("b/lib", "c/lib")
            .expect_err("not moved");
        assert!(why.contains("nothing shows"), "{why}");
    }

    /// What a run published goes on fitting its epic under the new name, and
    /// stays the owner's alone.
    #[test]
    fn what_a_run_published_is_relocated_with_its_epic() {
        use std::os::unix::fs::PermissionsExt as _;
        let stopped = stopped();
        let state = blocks::read_block(&stopped.body(), "state").expect("state");
        let shown = blocks::write_block("", "state", Some(state.trim_end())).expect("block");
        let file = stopped.run.join("as-published.json");
        let pair = [(&shown, &shown)];
        fs::write(&file, serde_json::to_string(&pair).expect("text")).expect("published");
        stopped.relocate("new/r", false).expect("loop-relocate");
        let kept: Vec<(String, String)> =
            serde_json::from_str(&fs::read_to_string(&file).expect("kept")).expect("pairs");
        let [(shown, whole)] = &kept[..] else {
            panic!("{kept:?}");
        };
        let now = blocks::read_block(&stopped.body(), "state").expect("state");
        for text in [shown, whole] {
            let state = blocks::read_block(text, "state").expect("state");
            assert_eq!(state.trim_end(), now.trim_end());
        }
        let mode = fs::metadata(&file).expect("kept").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// Whatever the session with no end handed back, its end is `broken`, the
    /// loop is stopped and its standing grant is over. A continuation and a
    /// question that no checkpoint wrote are kept for the resumed loop.
    #[test]
    fn a_session_ended_by_the_relocation_stops_its_loop() {
        for verdict in [None, Some("next"), Some("blocked"), Some("tripwire")] {
            let stopped = stopped_as(false);
            let file = stopped.run.join("continue.md").display().to_string();
            waiting_add(&WaitingAddArgs {
                wall: None,
                run: stopped.run.clone(),
                kind: "question".to_owned(),
                reference: "-".to_owned(),
                holds: "1".to_owned(),
                why: "Which way?".to_owned(),
                lift: None,
            })
            .expect("question");
            if let Some(verdict) = verdict {
                stopped.hand_back(verdict);
            }
            let words = "lift approvals for a/app";
            give(&stopped.old, "a/app", words, &Pace::fake(0)).expect("grant");
            let told = stopped.relocate("new/r", false).expect("loop-relocate");
            let epic = format!("new/r#{}", stopped.number);
            let named = verdict.map_or_default(|_| format!(" {file}"));
            let resume = format!("resume\t/implement-epic {epic}{named}");
            assert_eq!(told.last(), Some(&resume), "{verdict:?}");
            let [dir] = &installation::loop_dirs(&epic).expect("record")[..] else {
                panic!("one loop");
            };
            let rows = ledger(dir).expect("ledger");
            let row = rows.last().expect("row");
            assert_eq!(row.verdict, "broken", "{verdict:?}");
            assert!(row.why.contains(verdict.unwrap_or("handed back no")));
            let stop = ledger::stopped(dir, &rows).expect("stop");
            assert_eq!(stop.as_deref(), Some("moved"), "{verdict:?}");
            assert!(!ledger_running(&rows, false, true));
            let read = |name: &str| fs::read_to_string(dir.join(name)).expect(name);
            let grants = read("grants.tsv");
            assert!(grants.contains("loop ended: broken"), "{grants}");
            assert!(read("held.tsv").contains("Which way?"), "{verdict:?}");
        }
    }

    /// What only the new name can settle is kept, and said.
    #[test]
    fn unsettled_writes_of_the_moved_repository_are_kept_and_said() {
        let stopped = stopped();
        stopped.leave_recording("a/app");
        for dry_run in [true, false] {
            let told = stopped.relocate("new/r", dry_run).expect("loop-relocate");
            for line in [
                "kept\t1\tthe merge sent for new/r#8 is not settled: under the new name, run `land`, which checks it first",
                "kept\t1\tthe post of findings-1.md on new/r#8 is not settled: under the new name, run `round-post` for it again",
                "kept\t1\tthe recording of its `agreed` result is not settled: under the new name, run `record` again",
            ] {
                assert!(told.contains(&line.to_owned()), "{line}: {told:?}");
            }
        }
    }

    /// A recording that saved its step's end but not its receipt, and one
    /// carried in from an earlier run, are open too. One that its step went
    /// past since is not.
    #[test]
    fn a_recording_is_open_until_its_receipt() {
        let done = ("already-done", StepState::Done);
        let own = |stopped: &Stopped, project: &str| {
            let run = stopped.run.display().to_string();
            stopped.leave_recording_of(project, done, run);
            stopped.finish_step();
        };
        let carried = |stopped: &Stopped, project: &str| {
            let run = format!("{}-earlier", stopped.run.display());
            stopped.leave_recording_of(project, done, run);
        };
        let open = "the recording of its `already-done` result";
        for leave in [&own as &dyn Fn(&Stopped, &str), &carried] {
            let words = format!("{open}, of step 1, is not settled");
            refused(&|stopped| leave(stopped, "b/lib"), "new/r", &words);
            let stopped = stopped();
            leave(&stopped, "a/app");
            let told = stopped.relocate("new/r", false).expect("loop-relocate");
            let line =
                format!("kept\t1\t{open} is not settled: under the new name, run `record` again");
            assert!(told.contains(&line), "{told:?}");
        }
        let stopped = stopped();
        carried(&stopped, "b/lib");
        stopped.finish_step();
        let told = stopped.relocate("new/r", false).expect("loop-relocate");
        assert!(!told.iter().any(|line| line.contains(open)), "{told:?}");
    }

    /// A hand-back that was recorded and not written since stays as it was.
    #[test]
    fn a_recorded_hand_back_is_left_byte_for_byte() {
        let stopped = stopped();
        let step = stopped.run.join("steps/1");
        let text = "mr: a/app#8\n";
        keep_line_in(&step.join("recorded.tsv"), &receipt(text)).expect("receipt");
        stopped.relocate("new/r", false).expect("loop-relocate");
        let kept = fs::read_to_string(step.join("handback.md"));
        assert_eq!(kept.expect("hand-back"), text);
    }

    /// Broken off after each write, the relocation of a limited session with no
    /// end, a recording that broke off, a continuation that the epic lacks and
    /// an account of its own: no session starts until the same command has
    /// finished it, which names the command to go on, and the run goes on
    /// under its account and no other.
    #[test]
    fn a_relocation_broken_off_is_finished_by_the_same_command() {
        let account = |epic: &str| EpicAccount::of_epic(epic).expect("record");
        for writes in 1.. {
            let mut stopped = stopped_with(false, Some("3"));
            stopped.leave_recording("a/app");
            let file = stopped.run.join("continue.md");
            fs::write(&file, stopped.continuation()).expect("continuation");
            stopped.hand_back("next");
            let old = stopped.looped.epic;
            account(old).bind(&under("work")).expect("bound");
            let step = stopped.run.join("steps/1");
            let written = || {
                let file = fs::metadata(step.join("handback.md")).expect("hand-back");
                file.modified().expect("time")
            };
            let before = written();
            // Its repository had moved once before: both places tell.
            let earlier = Relocation {
                dir: stopped.old.display().to_string(),
                from: "z/app".to_owned(),
                to: "a/app".to_owned(),
                id: 7,
                done: true,
            };
            fs::write(stopped.old.join(RELOCATIONS), earlier.line()).expect("an earlier move");
            lasting::begin(&stopped.old, &key(old)).expect("a lasting place");
            let words = lasting::all_words(&stopped.old).expect("the words' place");
            fs::create_dir_all(words.join("a-run")).expect("words");
            fs::write(words.join("a-run/as-published.json"), "[]").expect("words");
            set_test_break(Some(writes));
            let broken = stopped.relocate("new/r", false);
            set_test_break(None);
            let whole = broken.is_ok();
            let epic = format!("new/r#{}", stopped.number);
            if let Err(why) = &broken {
                assert_eq!(why, "broken off", "after {writes}");
                let shown = stopped.relocate("new/r", true).expect("dry run");
                stopped.looped.epic = Box::leak(epic.clone().into_boxed_str());
                if !shown[0].starts_with("relocated already") && stopped.looped.dir().exists() {
                    let refused = stopped
                        .looped
                        .start_limited(&stopped.looped.scratch(), Some("2"), &[], None, None)
                        .expect_err("not finished");
                    let told = refused.contains("loop-relocate");
                    assert!(told, "after {writes}: {refused}");
                }
                stopped.looped.epic = old;
            }
            let told = broken.or_else(|_| stopped.relocate("new/r", false));
            let told = told.expect("loop-relocate");
            let resume = format!(
                "resume\t/implement-epic {epic} {} --limit <a new allowance>",
                file.display()
            );
            // After the last write only the answer was lost.
            let already = told[0].starts_with("relocated already");
            assert!(
                already || told.last() == Some(&resume),
                "after {writes}: {told:?}"
            );
            let read = |name: &str| fs::read_to_string(step.join(name)).expect(name);
            let text = "mr: new/r#8\n";
            assert_eq!(read("recording.md"), text, "after {writes}");
            let kept = Unfinished::parse(&read("recording.json")).expect("recording");
            assert_eq!(kept.digest, digest(text.as_bytes()), "after {writes}");
            assert_eq!(kept.moves, ["the comment on new/r#5"]);
            assert_eq!(kept.rows[0].issue.as_deref(), Some("new/r#5"));
            assert_eq!(kept.rows[1].mr, ["new/r#8"]);
            let now = account(&epic);
            now.check(&under("home")).expect_err("another account");
            now.check(&under("work")).expect("its own");
            let run = Run {
                dir: stopped.run.clone(),
            };
            let place = lasting::of(&run).expect("a place");
            assert_eq!(place.parent(), Some(&*epic_dir(&epic)), "after {writes}");
            let words = place.join("words/a-run/as-published.json");
            assert!(words.exists(), "after {writes}");
            assert!(!epic_dir(old).join("records").exists(), "after {writes}");
            // Nothing is left under the old name.
            account(old).check(&under("home")).expect("no record");
            if whole {
                assert!(told.contains(&format!("account\t{epic}")), "{told:?}");
                assert_eq!(written(), before);
                assert!(!already && writes > 18, "{writes} writes");
            }
            stopped.goes_on();
            if whole {
                break;
            }
        }
    }

    /// The same account's record at both names is one that moved already.
    #[test]
    fn an_account_record_at_both_names_moved_already() {
        let account = |epic: &str| EpicAccount::of_epic(epic).expect("record");
        let stopped = stopped();
        let epic = format!("new/r#{}", stopped.number);
        for epic in [stopped.looped.epic, &epic] {
            account(epic).bind(&under("work")).expect("bound");
        }
        stopped.relocate("new/r", false).expect("loop-relocate");
        account(&epic).check(&under("home")).expect_err("another");
    }

    /// After `change`, the relocation to `to` is refused with `words`, and
    /// nothing was changed.
    fn refused(change: &dyn Fn(&Stopped), to: &str, words: &str) {
        let stopped = stopped();
        change(&stopped);
        let before = stopped.all();
        let why = stopped.relocate(to, false).expect_err(words);
        assert!(why.contains(words), "{words}: {why}");
        assert_eq!(stopped.all(), before, "{words}");
    }

    #[test]
    fn a_loop_that_may_not_be_relocated_is_left_as_it_was() {
        // Another repository than the one the old name leads to.
        refused(
            &|_| (),
            "other/r",
            "is new/r now (repository 7), not other/r",
        );
        // The old name answers for itself, or with nothing.
        refused(
            &|stopped| {
                let mut state = stopped.looped.world.forge.state();
                state.moved_projects.clear();
                let epic = state.issues[&format!("new/r#{}", stopped.number)].clone();
                state.issues.insert(stopped.looped.epic.to_owned(), epic);
            },
            "new/r",
            "still answers",
        );
        refused(
            &|stopped| stopped.looped.world.forge.state().moved_projects.clear(),
            "new/r",
            "nothing shows",
        );
        // A new place that could not be read.
        refused(
            &|stopped| {
                let place = Moved {
                    to: None,
                    ..there("new/r")
                };
                let mut state = stopped.looped.world.forge.state();
                state.moved_projects.insert("a/app".to_owned(), place);
            },
            "new/r",
            "its new place is unknown",
        );
        // A job or an agent that may still act.
        refused(
            &|stopped| fs::remove_file(stopped.old.join(RECOVERED)).expect("settled"),
            "new/r",
            "is not at rest",
        );
        // A live loop, of this very process.
        refused(
            &|stopped| {
                let env = &crate::implement_epic_commands::bindings::env;
                let locks = looping::epic_locks(stopped.looped.epic, env);
                let line =
                    locks::loop_line(std::process::id(), None, &stopped.old, "x").expect("line");
                fs::write(locks.expect("locks").looping, line).expect("lock");
            },
            "new/r",
            "a live loop of",
        );
        // A loop lock that tells no holder, and an older larch's live loop.
        let looping = |stopped: &Stopped| {
            let env = &crate::implement_epic_commands::bindings::env;
            looping::epic_locks(stopped.looped.epic, env).expect("locks")
        };
        refused(
            &|stopped| fs::write(looping(stopped).looping, "no process\n").expect("lock"),
            "new/r",
            "names no process",
        );
        refused(
            &|stopped| {
                let temporary = stopped.old.with_file_name("temporary");
                set_test_var("TMPDIR", &temporary.display().to_string());
                let lock = looping(stopped).older_looping.expect("a place");
                fs::create_dir_all(lock.parent().expect("dir")).expect("dir");
                let line =
                    locks::loop_line(std::process::id(), None, &stopped.old, "x").expect("line");
                fs::write(lock, line).expect("lock");
            },
            "new/r",
            "that an older larch started runs",
        );
        // A loop of the present name.
        refused(
            &|stopped| {
                let name = stopped.old.file_name().expect("name").to_string_lossy();
                let there = name.replace("a_2fapp", "new_2fr");
                assert_ne!(there, name);
                fs::create_dir(stopped.old.with_file_name(there)).expect("loop");
            },
            "new/r",
            "is a loop of new/r#",
        );
    }

    /// A landing at work, a write that another repository has to settle, and
    /// an account or an issue that is not the run's (#10130).
    #[test]
    fn a_loop_with_something_unsettled_is_left_as_it_was() {
        // A landing that runs, here in this very process.
        refused(
            &|stopped| {
                let pid = std::process::id();
                let line = locks::started(pid, &lock_line(pid, "1", stopped.looped.epic));
                fs::write(stopped.run.join("steps/1/landing.lock"), line).expect("lock");
            },
            "new/r",
            "a landing of step 1 runs",
        );
        // What another repository than the moved one can settle.
        for (name, text, words) in [
            (
                "merge-sent.tsv",
                sent_merge("b/lib#8"),
                "the merge sent for b/lib#8, of step 1, is not settled",
            ),
            (
                "posting/findings-1.md/record.json",
                post("b/lib#8", "unknown"),
                "the post of findings-1.md on b/lib#8, of step 1, is not settled",
            ),
        ] {
            refused(
                &|stopped| fs::write(stopped.run.join("steps/1").join(name), &text).expect(name),
                "new/r",
                words,
            );
        }
        refused(
            &|stopped| stopped.leave_recording("b/lib"),
            "new/r",
            "the recording of its `agreed` result, of step 1, is not settled",
        );
        // Another account's record under the present name.
        refused(
            &|stopped| {
                let account = |epic: &str| EpicAccount::of_epic(epic).expect("record");
                let own = account(stopped.looped.epic);
                own.bind(&under("work")).expect("bound");
                let there = account(&format!("new/r#{}", stopped.number));
                there.bind(&under("home")).expect("bound");
            },
            "new/r",
            "is another one than that of the old",
        );
        // An issue that was transferred, its repository where it was.
        refused(
            &|stopped| {
                let forge = &stopped.looped.world.forge;
                forge.state().moved_projects.clear();
                let why = "it is in another repository now (repository 7)";
                forge.script_refusal("read_epic", FailureKind::Elsewhere, why);
            },
            "new/r",
            "nothing shows",
        );
    }

    /// A relocated run lands its step under the new name: a merge sent before
    /// the move is checked and not sent again, and a round record posted under
    /// the old name is fetched (#10130).
    #[test]
    fn a_relocated_run_fetches_and_lands_its_step() {
        let mut stopped = stopped();
        stopped.relocate("new/r", false).expect("loop-relocate");
        let epic = format!("new/r#{}", stopped.number);
        stopped.looped.epic = Box::leak(epic.into_boxed_str());
        let file = stopped.run.join("continue.md");
        let looped = &stopped.looped;
        let started = looped.start_limited(&looped.scratch(), Some("2"), &[], Some(&file), None);
        let started = started.expect("loop-start");
        let (dir, _) = looped.run_limited(2, value(&started, "id"), None);
        let run = Run { dir };
        let step_dir = run.step_dir("1").expect("step");
        // The step's PR, its reviews and the merge that was sent for it.
        let (pr, head) = ("new/r#8".to_owned(), "1".repeat(40));
        let forge = &looped.world.forge;
        forge.add_project("new/r");
        forge.add_change(&pr, "5-x", &head);
        let mut record = inputs(1, &["a/app#8".to_owned()]);
        "1".clone_into(&mut record.step);
        "a/app".clone_into(&mut record.prs[0].source_project);
        let body = compose_protocol_two_comment("1", "inputs-1.md", "x", &record.text());
        place(&looped.world, &pr, &body.expect("body"));
        let mut table = run.table().expect("table");
        let row = table.get_mut("1").expect("row");
        row.state = StepState::Agreed;
        row.mr = vec![pr.clone()];
        row.head = vec![head.clone()];
        run.save_table(&table).expect("table");
        fs::remove_file(step_dir.join("inputs-1.md")).ok();
        let fetched = round_fetch(&RoundFetchArgs {
            run: run.dir.clone(),
            step: "1".to_owned(),
            prs: Vec::new(),
        });
        let fetched = lines(fetched);
        assert!(
            !fetched.iter().any(|line| line.contains("skipped")),
            "{fetched:?}"
        );
        let text = fs::read_to_string(step_dir.join("inputs-1.md")).expect("fetched");
        assert_eq!(text, record.text());
        fs::remove_file(step_dir.join("inputs-1.md")).expect("removed");
        reviewed_at(&step_dir, &head);
        let sent = SentMerge {
            pr: "a/app#8".to_owned(),
            head: head.clone(),
            agreed: head,
            how: SentAs::Merge,
            at: 0,
        };
        let sent = rename_project(&sent.line(), "a/app", "new/r");
        fs::write(step_dir.join("merge-sent.tsv"), sent).expect("sent");
        {
            let mut state = forge.state();
            let change = state.changes.get_mut(&pr).expect("change");
            change.state = ChangeState::Merged;
            change.merge_commit = Some("2".repeat(40));
            state.calls.clear();
        }
        let workspace = FakeWorkspace::default();
        let world = &looped.world;
        let landed = block_on(land(
            world.dyn_forge(),
            &world.pace,
            &run,
            &workspace,
            "1",
            None,
        ));
        let landed = landed.expect("land").join("\n");
        let last = last_line(&landed);
        assert!(last.contains("merged"), "{landed}");
        let calls = forge.state().calls.clone();
        assert!(
            !calls.iter().any(|call| call.starts_with("merge ")),
            "{calls:?}"
        );
        assert!(
            !calls.iter().any(|call| call.contains("a/app")),
            "{calls:?}"
        );
        drop(stopped);
    }

    /// A `checkpoint` after the move is refused with both places, and what it
    /// has not written stays for the one after the relocation (#10130).
    #[test]
    fn a_checkpoint_after_a_move_keeps_what_it_has_not_written() {
        let stopped = stopped();
        let run = Run {
            dir: stopped.run.clone(),
        };
        let mut table = run.table().expect("table");
        table.get_mut("1").expect("row").state = StepState::Review;
        run.save_table(&table).expect("table");
        let transcripts = stopped.looped.scratch().join("transcripts");
        fs::create_dir_all(transcripts.join("subagents")).expect("transcripts");
        let table = run.read("state.tsv");
        let body = stopped.body();
        let why = checkpoint_verb(&CheckpointArgs {
            run: run.dir.clone(),
            transcripts: Some(transcripts),
            late: false,
            epic_closed: false,
            note: None,
        })
        .map(|_| ())
        .expect_err("moved");
        assert!(why.contains("a/app has moved to new/r"), "{why}");
        assert!(why.contains("loop-relocate"), "{why}");
        assert_eq!(run.read("state.tsv"), table);
        assert_eq!(stopped.body(), body);
        stopped.relocate("new/r", false).expect("loop-relocate");
        let table = run.table().expect("table");
        let row = table.get("1").expect("row");
        assert_eq!(row.state, StepState::Review);
        assert_eq!(row.issue.as_deref(), Some("new/r#5"));
    }

    /// The loop's own project moved while a lift of its approvals was outstanding.
    /// The loop is refused until they are restored, and the restore finds the
    /// project by its number, so neither waits for the other (#10222).
    #[test]
    fn approvals_lifted_across_a_move_are_restored_and_the_loop_goes_on() {
        let stopped = stopped();
        let forge = &stopped.looped.world.forge;
        forge.add_change("g/p!12", "feature", &"a".repeat(40));
        let file = killed_lift(&stopped.looped.world);
        // The lift was of `a/app`, the repository 7, which is `new/r` now.
        let mut state = disk::read_state(&file).expect("state");
        "a/app!12".clone_into(&mut state.change);
        state.project_id = 7;
        std::fs::remove_file(&file).expect("the fixture's own");
        let file = file.with_file_name("forge.test_7.20261217T000000Z.999999999.json");
        disk::write_state(&file, &state).expect("write");
        let mut projects = std::mem::take(&mut forge.state().lift_projects);
        projects.get_mut("g/p").expect("project").id = 7;
        forge.state().lift_projects = projects;
        forge.move_lift_project("g/p", "new/r");
        assert!(forge.state().moved_projects.contains_key("a/app"));
        let why = stopped.relocate("new/r", false).expect_err("outstanding");
        assert!(
            why.contains("run `implement-epic approvals restore`"),
            "{why}"
        );
        let restored = approvals_restore(&ApprovalsRestoreArgs { state: Vec::new() });
        assert_eq!(lines(restored), [format!("restored {}", file.display())]);
        let setting = forge.state().lift_projects["new/r"].settings[0].clone();
        assert_eq!(setting.value, "2");
        stopped.relocate("new/r", false).expect("relocated");
        stopped.goes_on();
    }

    /// Records under the new name that no relocation put there are another run's: they stay
    /// so, and the loop goes on naming its own.
    #[test]
    fn records_of_another_run_are_not_taken() {
        let stopped = stopped();
        lasting::begin(&stopped.old, &key(stopped.looped.epic)).expect("a lasting place");
        let named = || fs::read_to_string(stopped.old.join("lasting")).expect("the name");
        let was = named();
        fs::remove_dir_all(was.trim()).expect("gone");
        let other = epic_dir(&format!("new/r#{}", stopped.number)).join("records");
        fs::create_dir_all(&other).expect("another's");
        let why = stopped.relocate("new/r", false).expect_err("another's");
        assert!(why.contains("holds records already"), "{why}");
        assert_eq!(named(), was);
        assert_eq!(fs::read_dir(&other).expect("another's").count(), 0);
    }

    /// A step's repository moved, and the epic's did not: the loop keeps its
    /// name and place, and only that repository's is changed.
    #[test]
    fn a_steps_repository_is_relocated_alone() {
        let stopped = stopped();
        let read = |name: &str| fs::read_to_string(stopped.run.join(name)).expect(name);
        // Back where it was: here only the step's `b/lib` moves, to `c/lib`.
        let mut state = stopped.looped.world.forge.state();
        state.moved_projects.clear();
        let name = format!("new/r#{}", stopped.number);
        let mut epic = state.issues.remove(&name).expect("epic");
        epic.body = epic.body.replace("a/app#5", "b/lib#5");
        state.issues.insert(stopped.looped.epic.to_owned(), epic);
        let place = Moved {
            from: "b/lib".to_owned(),
            ..there("c/lib")
        };
        state.moved_projects.insert("b/lib".to_owned(), place);
        drop(state);
        fs::write(stopped.run.join("steps/1/round-1"), "x\tb/lib!8\n").expect("round");
        // Any larch can end a session whose epic it can read.
        let path = stopped.old.join("sessions.tsv");
        let ledger = fs::read_to_string(&path).expect("ledger");
        let open = ledger.replace("\tblocked\ta reason", "\t-\t-");
        assert_ne!(open, ledger);
        fs::write(&path, &open).expect("ledger");
        let why = stopped.relocate_step("b/lib", "c/lib").expect_err("open");
        assert!(why.contains("is not concluded"), "{why}");
        fs::write(&path, &ledger).expect("ledger");
        // `a/app` still answers, so what is open there is settled first.
        for (name, words) in [
            ("merge-sent.tsv", "the merge sent for a/app#8, of step 1,"),
            (
                "posting",
                "the post of findings-1.md on a/app#8, of step 1,",
            ),
        ] {
            let why = stopped.relocate_step("b/lib", "c/lib").expect_err(name);
            assert!(why.contains(words), "{why}");
            let step = stopped.run.join("steps/1");
            fs::rename(step.join(name), stopped.run.join(name)).expect(name);
        }
        let account = EpicAccount::of_epic(stopped.looped.epic).expect("record");
        account.bind(&under("work")).expect("bound");
        let (histories, had) = stopped.histories_come_first((&path, &open, &ledger));
        let told = stopped.relocate_step("b/lib", "c/lib").expect("relocated");
        for path in &histories {
            let history = fs::read_to_string(path).expect("a history");
            assert!(history.starts_with(&had), "{history}");
            assert_eq!(history.lines().count(), 2);
        }
        account.check(&under("home")).expect_err("it stays");
        assert_eq!(told[0], "relocate\tb/lib\tc/lib");
        assert!(stopped.old.exists());
        assert_eq!(read("epic").trim(), stopped.looped.epic);
        assert_eq!(read("steps/1/round-1"), "x\tc/lib!8\n");
        assert_eq!(read("steps/1/handback.md"), "mr: a/app#8\n");
        let body = stopped.looped.world.forge.state().issues[stopped.looped.epic]
            .body
            .clone();
        assert!(
            body.contains("c/lib#5") && !body.contains("b/lib#5"),
            "{body}"
        );
        let record = installation::loop_dirs(stopped.looped.epic).expect("record");
        assert_eq!(record, std::slice::from_ref(&stopped.old));
        let again = stopped.relocate_step("b/lib", "c/lib").expect("again");
        assert_eq!(
            again,
            [format!("relocated already\t{}", stopped.looped.epic)]
        );
        // One that has not moved.
        let why = stopped
            .relocate_step("d/lib", "e/lib")
            .expect_err("not moved");
        assert!(why.contains("nothing shows"), "{why}");
    }

    /// The record of a move to another installation goes along.
    #[test]
    fn the_evidence_of_an_installation_move_goes_along() {
        let stopped = stopped();
        let old = stopped.looped.epic;
        let name = stopped.old.file_name().expect("name").to_string_lossy();
        installation::note_moved(old, &name, true).expect("evidence");
        // Evidence with no record is damage, and stops the relocation there.
        let refused = stopped.relocate("new/r", false).expect_err("damaged");
        assert!(refused.contains("cannot tell"), "{refused}");
        installation::note_moved(old, &name, false).expect("evidence");
        stopped.relocate("new/r", false).expect("again");
        assert!(moving::seen(old).expect("no record").is_none());
        stopped.goes_on();
    }
}
