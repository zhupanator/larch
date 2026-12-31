//! What lands under protocol 3 (#9557), on both fake forges: each route by its
//! evidence, the same head without it, and what a block tells the owner. The
//! routes of the judge and the discussion are tested where the rule is, in
//! `review_engine/gate_tests.rs`.
#[cfg(test)]
mod evidence_gate_tests {
    use super::super::{FakeWorkspace, World, block_on, check, names, phases::phases_tests};
    use crate::{
        implement_epic_commands::{
            Outcome, ReviewedArgs, StepOnlyArgs,
            evidence_gate::{Commits, TEST_COMMITS},
            landing::{land, record_landing},
            remainders::publish,
            reviewing::reviewed,
            steps,
        },
        review_engine_commands::{
            child_rounds::{Child, folder, keep_checked, keep_claims},
            driving::save,
        },
    };
    use larch_core::{
        implement_epic::{
            ci::Conclusion,
            forge::{ForgeKind, RunForge},
            table::{StateTable, Step, StepKind, StepState},
        },
        review_engine::{
            call::{CallId, Duty},
            checked::{Checked, Verdict},
            claims::{Inventory, Sorting},
            landing::{Accounted, Landing},
            left::{Cause, Change, Touched},
            record::{RecordRef, read, write},
            repairs::{Due, Push, answered},
            rounds::Next,
            subject::{Assignment, Commit, Digest, Party, Place, Revision, Severity, Unit},
        },
    };
    use std::{
        collections::BTreeMap,
        fmt::Write as _,
        fs,
        path::PathBuf,
        sync::{Arc, Mutex},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const JOB: &str = "test";

    fn sha(digit: char) -> String {
        digit.to_string().repeat(40)
    }

    fn commit(digit: char) -> Commit {
        Commit::new(&sha(digit)).expect("commit")
    }

    /// What a test's commits hold: the change of each head, and the commits that
    /// one conflicts with.
    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Held>>);

    #[derive(Default)]
    struct Held {
        trees: BTreeMap<String, String>,
        conflicts: BTreeMap<String, String>,
    }

    impl Fake {
        fn tree(&self, head: &str) -> Option<String> {
            self.0.lock().expect("held").trees.get(head).cloned()
        }
    }

    impl Commits for Fake {
        fn touched(&self, before: &Revision, now: &Revision) -> Result<Option<Touched>, String> {
            let of = |it: &Revision| self.tree(it.head.as_str());
            let paths = of(now).ok_or("no such commit")?;
            let same = of(before).as_ref() == Some(&paths);
            Ok((before.head != now.head).then(|| Touched {
                change: Change {
                    pr: now.of.clone(),
                    from: before.head.clone(),
                    to: now.head.clone(),
                    digest: Digest::of(&paths),
                },
                paths: (!same).then_some(paths).into_iter().collect(),
                equivalent: same,
            }))
        }

        fn revision(&self, pr: &str, head: &str) -> Result<Revision, String> {
            Ok(Revision {
                of: pr.to_owned(),
                base: commit('9'),
                head: Commit::new(head)?,
            })
        }

        fn stands_on(&self, base: &str, _: &str, _: &[&str]) -> Result<bool, String> {
            Ok(base == sha('0') || base == sha('9'))
        }

        fn same(&self, before: &str, head: &str) -> Result<bool, String> {
            Ok(self.tree(before) == self.tree(head))
        }

        fn conflict(&self, head: &str, with: Option<&str>) -> Result<Option<String>, String> {
            let found = self.0.lock().expect("held").conflicts.get(head).cloned();
            Ok(found.filter(|it| with.is_none_or(|with| with == it)))
        }
    }

    /// A step of protocol 3 whose one PR was reviewed at `a`.
    struct Reviewed {
        world: World,
        project: String,
        pr: String,
        epic: String,
        fake: Fake,
    }

    impl Reviewed {
        fn new(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            phases_tests::larch_runs(3);
            fs::write(world.run.path("protocol"), "3\n").expect("protocol");
            world.forge.add_issue(n.epic, "[EPIC] Ship it", "Plan.\n");
            let project = format!("{}-evidence", n.lib);
            let pr = format!("{project}{}7", n.change);
            world.forge.add_project(&project);
            world.forge.add_change(&pr, "feature", &sha('a'));
            let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{project}#2")));
            step.state = StepState::Review;
            step.mr = vec![pr.clone()];
            step.head = vec![sha('a')];
            let table = StateTable::new(vec![step]);
            world.run.save_table(&table).expect("table");
            let fake = Fake::default();
            let own = fake.clone();
            TEST_COMMITS.set(Some(Arc::new(move |_| {
                Ok(Box::new(own.clone()) as Box<dyn Commits>)
            })));
            let it = Self {
                world,
                project,
                pr,
                epic: n.epic.to_owned(),
                fake,
            };
            it.commit('a', "src/a.rs");
            let claims = Inventory {
                place: it.place(1),
                revisions: it.at('a'),
                answered: ["child-generic", "child-proposer"]
                    .map(|by| it.call(1, Duty::Search, by))
                    .to_vec(),
                coverage: Vec::new(),
                claims: Vec::new(),
                known: Vec::new(),
                sorting: Sorting::Ended {
                    calls: Vec::new(),
                    groups: Vec::new(),
                    maybe_same: Vec::new(),
                    same: Vec::new(),
                },
            };
            keep_claims(&it.dir(), &claims).expect("claims");
            it
        }

        fn dir(&self) -> PathBuf {
            self.world.run.step_dir("s1").expect("dir")
        }

        fn place(&self, round: u8) -> Place {
            Place {
                subject: self.epic.clone(),
                unit: Unit::Child {
                    step: "s1".to_owned(),
                },
                round,
            }
        }

        fn at(&self, head: char) -> Vec<Revision> {
            vec![Revision {
                of: self.pr.clone(),
                base: commit('0'),
                head: commit(head),
            }]
        }

        fn call(&self, round: u8, duty: Duty, reviewer: &str) -> CallId {
            CallId {
                place: self.place(round),
                reviewer: Party::new(reviewer).expect("party"),
                stands_for: None,
                assignment: Assignment::whole(),
                duty,
                part: 1,
                attempt: 1,
            }
        }

        /// A commit whose PR changes `tree`, with green CI.
        fn commit(&self, head: char, tree: &str) {
            let mut commits = self.fake.0.lock().expect("held");
            commits.trees.insert(sha(head), tree.to_owned());
            drop(commits);
            let mut state = self.world.forge.state();
            state.trees.insert(sha(head), tree.to_owned());
            let ci = format!("{}:{}:.gitlab-ci.yml", self.project, sha(head));
            state.contents.insert(ci, b"test: {}".to_vec());
            drop(state);
            self.ci(head, Conclusion::Success);
        }

        fn ci(&self, head: char, end: Conclusion) {
            let checks = vec![vec![check(JOB, end)]];
            let forge = &self.world.forge;
            forge.script_checks(&self.project, &sha(head), checks);
        }

        /// The PR and the step are at `head` now.
        fn moved(&self, head: char) {
            let mut state = self.world.forge.state();
            state.changes.get_mut(&self.pr).expect("pr").head = sha(head);
            drop(state);
            let mut table = self.world.run.table().expect("table");
            table.get_mut("s1").expect("s1").head = vec![sha(head)];
            self.world.run.save_table(&table).expect("table");
        }

        fn state(&self, state: StepState) {
            let mut table = self.world.run.table().expect("table");
            table.get_mut("s1").expect("s1").state = state;
            self.world.run.save_table(&table).expect("table");
        }

        /// Larch read CI red at `head`, in the red round `round`.
        fn red(&self, round: u32, head: char) {
            let record = serde_json::json!({
                "version": 1, "round": round, "subject": self.pr, "head": sha(head),
                "url": "", "first_read": 0, "end": "all", "repeats": [], "running": [],
                "unchecked": [], "repair": null,
                "jobs": [{
                    "id": "1", "name": JOB, "url": "", "faults": [], "unread": [],
                    "read": true, "stopped": false, "before": null,
                    "steps": {"failed": [], "unrun": []},
                }],
            });
            let file = self.dir().join(format!("red-{round}.json"));
            fs::write(file, record.to_string()).expect("red round");
        }

        fn child(&self) -> Child {
            Child::load(&self.dir(), &self.place(1)).expect("loaded")
        }

        /// Answer `cause` as repaired by a push to `head`, `number` its own in the
        /// round, as the author's records have it.
        fn repair(&self, number: usize, head: char, cause: Cause) {
            let child = self.child();
            let due = Due {
                cause,
                severity: Severity::Blocking,
                failure: "it fails".to_owned(),
                required: "it passes".to_owned(),
                cases: Vec::new(),
                proof: "it runs".to_owned(),
                evidence: Vec::new(),
            };
            let next = child.history(|history| history.next(std::slice::from_ref(&due)));
            let Ok(Next::Repair { round, due }) = next else {
                panic!("{next:?}");
            };
            let before = child.history(|history| history.revisions().map(<[Revision]>::to_vec));
            let (before, now) = (before.expect("revisions"), self.at(head));
            let mut text = String::new();
            for due in &due {
                let _ = write!(
                    text,
                    "## {}. fixed in {}\nchange: it waits\nfailed: run crash: it fails\ncase 1: test cut: refused\nnearby: none: no other\nrecovery: none: it writes nothing\nelsewhere: no other\n",
                    due.cause, now[0].head
                );
            }
            let answers = answered((&self.place(round), &now), &due, &text, &|_| true);
            let changed = self.fake.touched(&before[0], &now[0]).expect("a change");
            let push = Push {
                repairs: answers.expect("answers"),
                changes: changed.into_iter().collect(),
            };
            let name = format!("repairs-{number}.json");
            save(&folder(&self.dir(), round), &name, &push).expect("kept");
        }

        /// The last repairs are checked, and done.
        fn checked(&self) {
            let child = self.child();
            let (round, repairs) = child.history(|history| {
                let last = history.rounds.last().expect("a round");
                let repairs = last.repairs.last().expect("repairs").repairs.clone();
                (
                    u8::try_from(history.rounds.len()).expect("few") + 1,
                    repairs,
                )
            });
            let checked = Checked {
                call: self.call(round, Duty::Check, "child-generic"),
                repairs: RecordRef::of(&repairs, &write(&repairs).expect("written")),
                revisions: repairs.revisions.clone(),
                verdicts: (repairs.due.iter())
                    .map(|due| Verdict {
                        cause: due.cause.clone(),
                        done: true,
                        why: "the test shows it".to_owned(),
                    })
                    .collect(),
                raised: Vec::new(),
            };
            keep_checked(&self.dir(), &checked).expect("kept");
        }

        /// Two repairs of red CI, each checked: the last round ends at `c`.
        fn third(&self) {
            for (round, (from, head)) in (1..).zip([('a', 'b'), ('b', 'c')]) {
                self.commit(head, &format!("src/{head}.rs"));
                self.red(round, from);
                self.repair(1, head, Cause::Job(JOB.to_owned()));
                self.checked();
                self.moved(head);
            }
        }

        fn publish(&self) {
            let left = self.child().left().expect("the review ended");
            let forge: &dyn RunForge = &*self.world.forge;
            let of = ("s1", self.pr.as_str());
            block_on(publish(forge, &self.world.run, of, &left))
                .map(drop)
                .expect("published");
        }

        fn gate(&self, head: char) -> Result<Outcome, String> {
            reviewed(&ReviewedArgs {
                run: self.world.run.dir.clone(),
                step: "s1".to_owned(),
                prs: vec![self.pr.clone()],
                heads: vec![sha(head)],
                merged: Vec::new(),
                fetch: true,
            })
        }

        #[track_caller]
        fn passes(&self, head: char) {
            let outcome = self.gate(head).expect("judged");
            assert_eq!(outcome.code, 0, "{:?}", outcome.lines);
        }

        #[track_caller]
        fn blocks(&self, head: char, parts: &[&str]) {
            let outcome = self.gate(head).expect("judged");
            assert_eq!(outcome.code, 4, "{:?}", outcome.lines);
            for part in parts {
                assert!(outcome.lines[0].contains(part), "{part}: {outcome:?}");
            }
        }

        fn land(&self) -> String {
            let (forge, run) = (self.world.dyn_forge(), &self.world.run);
            let workspace = FakeWorkspace::default();
            let lines = block_on(land(forge, &self.world.pace, run, &workspace, "s1"));
            lines.expect("landing").pop().expect("a line")
        }

        fn evidence(&self) -> Landing {
            let name = "review-landing.json";
            let text = fs::read_to_string(self.dir().join(name)).expect("evidence");
            let round = u8::try_from(self.child().history(|it| it.rounds.len())).expect("few");
            read(name, Some(&text), &self.place(round))
                .expect("a record")
                .expect("it is there")
        }

        /// The files that the owner's next request names.
        fn owed(&self) -> Vec<String> {
            let mut texts = Vec::new();
            for entry in fs::read_dir(self.dir()).expect("folder") {
                let path = entry.expect("entry").path();
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if name.starts_with("not-accounted-") {
                    texts.push(fs::read_to_string(&path).expect("text"));
                }
            }
            assert_eq!(self.dir().join("owed-1.json").exists(), !texts.is_empty());
            texts
        }
    }

    /// Acceptance 1 and 8: a review without a claim, CI green before it or after.
    #[test]
    fn a_clean_review_lands_and_nothing_lands_without_it() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.blocks('a', &["what the review left isn't on record"]);
            step.publish();
            step.passes('a');
            let evidence = step.evidence();
            assert_eq!(evidence.prs[0].lands, commit('a'));
            assert_eq!(evidence.prs[0].since, []);

            // Acceptance 5: comments that can't be read are no evidence.
            let failing = &step.world.forge;
            failing.state().failing.insert("comments".to_owned());
            assert!(step.gate('a').is_err());
            step.state(StepState::Agreed);
            assert!(step.land().starts_with("blocked its review unread"));
            failing.state().failing.remove("comments");

            // Missing or red CI on the head that lands.
            step.ci('a', Conclusion::Failure);
            let red = step.land();
            assert!(red.starts_with("red "), "{red}");
            step.ci('a', Conclusion::Success);
            assert_eq!(step.land(), "merged s1");

            // The same head without its review, and with a damaged one.
            let claims = folder(&step.dir(), 1).join("claims.json");
            let text = fs::read_to_string(&claims).expect("claims");
            fs::write(&claims, &text[..text.len() / 2]).expect("cut");
            step.blocks('a', &["claims.json"]);
            fs::remove_file(&claims).expect("removed");
            step.blocks('a', &["nobody has reviewed it"]);
        }
    }

    /// Acceptance 2, 3 and 8: a red head after the review is repaired, and the
    /// repair is checked while a round is left.
    #[test]
    fn a_repair_after_the_review_is_checked_while_a_round_is_left() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            step.commit('b', "src/b.rs");
            step.moved('b');
            // Nothing failed, so the push is nothing's repair.
            step.blocks('b', &["src/b.rs", "take it back"]);
            step.red(1, 'a');
            step.blocks('b', &["src/b.rs", "the red CI (test)", "round 2 checks it"]);
            step.repair(1, 'b', Cause::Job(JOB.to_owned()));
            step.blocks('b', &["the check of round 2 is due"]);
            step.checked();
            step.blocks('b', &["what the review left isn't on record"]);
            step.publish();
            step.passes('b');
            assert_eq!(step.evidence().prs[0].reviewed, commit('b'));
            step.blocks('a', &["nothing accounts for the change"]);
            step.state(StepState::Agreed);
            assert_eq!(step.land(), "merged s1");

            // So is a conflict.
            let step = Reviewed::new(kind);
            step.publish();
            let mut held = step.fake.0.lock().expect("held");
            held.conflicts.insert(sha('a'), sha('9'));
            drop(held);
            step.commit('b', "src/b.rs");
            step.moved('b');
            step.blocks(
                'b',
                &[&format!("the conflict with {}", sha('9')), "round 2"],
            );
        }
    }

    /// Acceptance 1, 2, 3 and 8: after the last round a repair lands by its
    /// record alone, and only of what failed there.
    #[test]
    fn a_last_repair_lands_by_its_record() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.third();
            step.publish();
            step.passes('c');
            step.commit('d', "src/d.rs");
            step.ci('c', Conclusion::Failure);
            step.moved('d');
            step.blocks('d', &["src/d.rs", "take it back"]);

            // The author calls it a repair of a job that larch never saw fail.
            step.repair(1, 'd', Cause::Job("lint".to_owned()));
            step.publish();
            step.blocks('d', &["no record of job lint", "src/d.rs"]);
            let kept = folder(&step.dir(), 3).join("repairs-1.json");
            fs::remove_file(&kept).expect("removed");
            step.moved('c');
            step.publish();
            step.moved('d');

            step.red(3, 'c');
            step.blocks('d', &["the red CI (test)", "no round is left"]);
            step.repair(1, 'd', Cause::Job(JOB.to_owned()));
            step.blocks('d', &["what the review left isn't on record"]);
            step.publish();
            step.passes('d');
            let since = &step.evidence().prs[0].since;
            assert_eq!(since[0].by, Accounted::LastRepair);

            // Another push behind it, and a record that isn't what was pushed.
            step.commit('e', "src/e.rs");
            step.blocks('e', &["src/e.rs", "take it back"]);
            let mut held = step.fake.0.lock().expect("held");
            held.trees.insert(sha('d'), "src/other.rs".to_owned());
            drop(held);
            step.blocks('d', &["isn't what it changed"]);
            step.commit('d', "src/d.rs");
            fs::remove_file(step.dir().join("red-3.json")).expect("removed");
            step.blocks('d', &["no record of job test"]);
            step.red(3, 'c');

            // Acceptance 4: the same change on a newer target.
            step.commit('f', "src/d.rs");
            step.moved('f');
            step.passes('f');
            let since = step.evidence().prs[0].since.clone();
            assert_eq!(since[1].by, Accounted::Equivalent { onto: commit('9') });
            assert_eq!(since[1].change.to, commit('f'));
            step.state(StepState::Agreed);
            step.ci('f', Conclusion::Failure);
            assert!(step.land().starts_with("red "));
            step.ci('f', Conclusion::Success);
            assert_eq!(step.land(), "merged s1");
        }
    }

    /// Behavior 6: a block goes to the step's owner with its reason.
    #[test]
    fn a_block_is_owed_to_the_steps_owner() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            step.commit('b', "src/b.rs");
            step.moved('b');
            step.state(StepState::Agreed);
            let line = step.land();
            assert!(line.starts_with("blocked no review of "), "{line}");
            assert_eq!(step.owed(), Vec::<String>::new());
            let run = &step.world.run;
            let recorded = record_landing(step.world.dyn_forge(), run, "s1", &line);
            let lines = block_on(recorded).expect("recorded");
            assert!(
                lines.contains(&"owner s1 why=other".to_owned()),
                "{lines:?}"
            );
            let table = run.table().expect("table");
            assert_eq!(table.get("s1").expect("s1").state, StepState::Review);
            let owed = step.owed();
            assert!(owed[0].contains("src/b.rs"), "{owed:?}");

            // And one before the agreement.
            let step = Reviewed::new(kind);
            let text = format!(
                "step: s1\nverdict: agreed\nmr: {}\nhead: {}\nmerged: -\nlanding: -\napprovals: none\ndone_by: -\nred_after: 0\nrisk: easy a small change\nreviewers: review 1 codex cursor\ncontested: 0\nsettled: -\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: none\n",
                step.pr,
                sha('a')
            );
            fs::write(step.dir().join("handback.md"), text).expect("hand-back");
            let record = || {
                steps::record(&StepOnlyArgs {
                    run: step.world.run.dir.clone(),
                    step: "s1".to_owned(),
                })
            };
            let blocked = record().map(drop).expect_err("blocked");
            assert!(blocked.starts_with("blocked"), "{blocked}");
            assert!(step.owed()[0].contains("isn't on record"));
            step.publish();
            let agreed = record().expect("recorded");
            assert_eq!(agreed.code, 0, "{agreed:?}");
        }
    }

    /// Acceptance 6: neither protocol's evidence opens the other's gate.
    #[test]
    fn no_gate_takes_the_other_protocols_evidence() {
        for kind in KINDS {
            let step = Reviewed::new(kind);
            step.publish();
            step.passes('a');
            fs::write(step.world.run.path("protocol"), "2\n").expect("protocol");
            step.blocks('a', &["no review round ran"]);
            super::super::reviewed_at(&step.dir(), &sha('a'));
            step.passes('a');
            fs::write(step.world.run.path("protocol"), "3\n").expect("protocol");
            step.passes('a');
            fs::remove_dir_all(folder(&step.dir(), 1)).expect("removed");
            step.blocks('a', &["nobody has reviewed it"]);
        }
    }
}
