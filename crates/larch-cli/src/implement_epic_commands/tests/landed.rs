//! What a run of protocol 3 records of what its epic landed (#9561), on both
//! fake forges and real repositories: each way a PR gets in, what becomes of it
//! later, and what is said when its commits don't show it.
#[cfg(test)]
pub(super) mod landed_tests {
    use super::super::{
        block_on, loop_ledger::loop_ledger_tests::Loop, names, phases::phases_tests,
    };
    use crate::implement_epic_commands::{
        ImplementEpicCommand, Run, dispatch, landed,
        lift_carry::{Bare, BareGit},
        programs::set_test_programs,
    };
    use clap::Parser as _;
    use larch_core::implement_epic::{
        attempt::{Attempt, AttemptVerb},
        blocks,
        forge::{Branch, ChangeState, ForgeKind},
        identity::{ObjectSource, Target},
        landed::{How, Landed, Relation, Standing, Sure, patch_of},
        table::{StateTable, Step, StepKind, StepState},
    };
    use larch_test_support::{RecordedGit, git};
    use std::{fs, path::PathBuf, rc::Rc, sync::Arc};

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    #[derive(clap::Parser)]
    struct Line {
        #[command(subcommand)]
        verb: ImplementEpicCommand,
    }

    /// An epic of protocol 3 with a run, over two projects with repositories.
    pub(in super::super) struct Epic {
        pub(in super::super) looped: Rc<Loop>,
        pub(in super::super) run: Run,
        pub(in super::super) kind: ForgeKind,
    }

    impl Epic {
        pub(in super::super) fn new(kind: ForgeKind) -> Self {
            set_test_programs(Arc::new(RecordedGit::new("landed")));
            let looped = Rc::new(phases_tests::looped(kind));
            phases_tests::larch_runs(3);
            let (run, _) = phases_tests::session(&looped, 1, 3);
            let epic = Self { looped, run, kind };
            for project in [names(kind).app, names(kind).lib] {
                epic.looped.world.forge.add_project(project);
                let repo = epic.repo(project);
                fs::create_dir_all(&repo).expect("repository");
                git(&repo, &["init", "-q", "-b", "main"]);
                let url = repo.display().to_string();
                let mut state = epic.looped.world.forge.state();
                state.settings.get_mut(project).expect("project").clone_url = url;
                drop(state);
                epic.commit(project, "base", &[("a.txt", "a\nb\nc\n")]);
                epic.shown(project);
            }
            epic
        }

        pub(in super::super) fn repo(&self, project: &str) -> PathBuf {
            self.looped.world.scratch().join(project.replace('/', "-"))
        }

        pub(in super::super) fn app(&self) -> &'static str {
            names(self.kind).app
        }

        pub(in super::super) fn git(&self, project: &str, words: &[&str]) -> String {
            git(&self.repo(project), words)
        }

        /// Commit `files` where the repository of `project` is.
        pub(in super::super) fn commit(
            &self,
            project: &str,
            message: &str,
            files: &[(&str, &str)],
        ) -> String {
            for (name, text) in files {
                let path = self.repo(project).join(name);
                fs::create_dir_all(path.parent().expect("folder")).expect("folder");
                fs::write(path, text).expect("file");
            }
            self.git(project, &["add", "-A"]);
            self.git(project, &["commit", "-q", "-m", message]);
            self.git(project, &["rev-parse", "HEAD"])
        }

        /// A commit of `files` on `main`, by somebody.
        pub(in super::super) fn on_main(
            &self,
            project: &str,
            message: &str,
            files: &[(&str, &str)],
        ) -> String {
            self.git(project, &["checkout", "-q", "main"]);
            let commit = self.commit(project, message, files);
            self.shown(project);
            commit
        }

        /// The forge shows `main` as the repository has it.
        pub(in super::super) fn shown(&self, project: &str) -> String {
            let head = self.git(project, &["rev-parse", "main"]);
            let branch = Branch {
                head: head.clone(),
                protected: false,
                default: true,
            };
            let mut state = self.looped.world.forge.state();
            state.branches.insert(format!("{project}:main"), branch);
            drop(state);
            head
        }

        pub(in super::super) fn pr(&self, project: &str, number: u32) -> String {
            format!("{project}{}{number}", names(self.kind).change)
        }

        /// PR `number` from `base`'s tip, a commit for each of `commits`.
        pub(in super::super) fn open(
            &self,
            project: &str,
            number: u32,
            base: &str,
            commits: &[&[(&str, &str)]],
        ) -> String {
            let branch = format!("b{number}");
            self.git(project, &["checkout", "-q", "-b", &branch, base]);
            let mut head = String::new();
            for (at, files) in commits.iter().enumerate() {
                head = self.commit(project, &format!("{number}: part {at}"), files);
            }
            self.at_head(project, number, &head);
            let pr = self.pr(project, number);
            self.looped.world.forge.add_change(&pr, &branch, &head);
            let from = self.git(project, &["rev-parse", base]);
            let mut state = self.looped.world.forge.state();
            let change = state.changes.get_mut(&pr).expect("change");
            change.base = base.to_owned();
            change.base_commit = Some(from);
            drop(state);
            self.git(project, &["checkout", "-q", "main"]);
            head
        }

        /// The forge keeps `head` as that of PR `number`.
        fn at_head(&self, project: &str, number: u32, head: &str) {
            let name = match self.kind {
                ForgeKind::GitHub => format!("refs/pull/{number}/head"),
                ForgeKind::GitLab => format!("refs/merge-requests/{number}/head"),
            };
            self.git(project, &["update-ref", &name, head]);
        }

        /// The forge shows PR `number` merged as `commit`.
        pub(in super::super) fn merged(&self, project: &str, number: u32, commit: &str) {
            let mut state = self.looped.world.forge.state();
            let change = state.changes.get_mut(&self.pr(project, number));
            let change = change.expect("change");
            change.state = ChangeState::Merged;
            change.merge_commit = Some(commit.to_owned());
            drop(state);
            self.shown(project);
        }

        /// PR `number`, opened on `main` and merged there as one commit.
        pub(in super::super) fn squashed(
            &self,
            project: &str,
            number: u32,
            files: &[(&str, &str)],
        ) -> String {
            self.open(project, number, "main", &[files]);
            let commit = self.on_main(project, &format!("squash {number}"), files);
            self.merged(project, number, &commit);
            commit
        }

        pub(in super::super) fn step(&self, name: &str, kind: StepKind, prs: &[u32]) -> Step {
            self.step_in(self.app(), name, kind, prs)
        }

        /// A step of `project` whose `prs` merged at the heads the forge shows.
        pub(in super::super) fn step_in(
            &self,
            project: &str,
            name: &str,
            kind: StepKind,
            prs: &[u32],
        ) -> Step {
            let mut step = Step::new(name, kind, Some(&format!("{project}#2")));
            step.mr = prs.iter().map(|pr| self.pr(project, *pr)).collect();
            let state = self.looped.world.forge.state();
            let head = |pr: &String| match kind {
                StepKind::Skill => "merged".to_owned(),
                _ => state.changes[pr].head.clone(),
            };
            step.head = step.mr.iter().map(head).collect();
            drop(state);
            step.state = StepState::Merged;
            step
        }

        pub(in super::super) fn save(&self, steps: Vec<Step>) {
            let table = StateTable {
                protocol: 3,
                ..StateTable::new(steps)
            };
            let folder = |step: &Step| self.run.step_dir(&step.name);
            table.steps.iter().for_each(|step| {
                folder(step).expect("step folder");
            });
            self.run.save_table(&table).expect("table");
        }

        pub(in super::super) fn verb(&self, words: &str) -> Result<Vec<String>, String> {
            let dir = self.run.dir.display();
            let line = format!("implement-epic {words} --run {dir}");
            let line = Line::try_parse_from(line.split(' ')).expect("a verb");
            dispatch(line.verb).map(|outcome| outcome.lines)
        }

        /// Record what is owed: nothing stays so.
        pub(in super::super) fn record(&self) -> Landed {
            let forge = self.looped.world.dyn_forge();
            let lines = block_on(landed::record_owed(forge, &self.run)).expect("record");
            assert_eq!(lines, Vec::<String>::new());
            self.landed()
        }

        pub(in super::super) fn landed(&self) -> Landed {
            Landed::parse(&self.run.read("landed")).expect("record")
        }

        /// The record that the epic's description holds.
        fn described(&self) -> Landed {
            let body = self.looped.world.forge.state().issues[self.looped.epic]
                .body
                .clone();
            let block = blocks::read_block(&body, "state");
            let state = blocks::parse_state_for(&block.expect("state"), 3);
            state.expect("state").landed.expect("landed")
        }

        /// The lines that the counted landings of `project` add, read only from
        /// the records and the forge's `main`.
        fn added(&self, landed: &Landed, project: &str) -> Vec<String> {
            let source = ObjectSource {
                url: self.repo(project).display().to_string(),
                head_ref: "refs/heads/main".to_owned(),
                target: Target::Commit(String::new()),
            };
            let bare = Bare::fetch(&source).expect("fetch");
            let tip = bare.read("refs/larch/head").expect("tip");
            let git = BareGit::open(&bare).expect("clone");
            let mut added = Vec::new();
            for landing in landed.counted().filter(|it| it.project() == project) {
                let files = patch_of(&git, landing, &tip).expect("patch");
                let lines = files.into_iter().flat_map(|file| file.lines);
                added.extend(lines.filter(|line| line.starts_with('+')));
            }
            added.sort();
            added
        }
    }

    /// A project where the epic's lines came in by a squash and a rebase
    /// on GitHub, and by a merge commit and a fast-forward on GitLab,
    /// with other people's commits between them, and the steps that they belong
    /// to. The core's test has every way.
    fn ways_in(epic: &Epic) -> Vec<Step> {
        let app = epic.app();
        let step = |name: &str, kind, prs: &[u32]| epic.step(name, kind, prs);
        let mut steps = Vec::new();
        epic.on_main(app, "other 1", &[("src/o.txt", "other\n")]);
        if epic.kind == ForgeKind::GitHub {
            // A squash of two commits, with another's commit after its base.
            epic.open(
                app,
                11,
                "main",
                &[&[("src/s.txt", "e1\n")], &[("src/s.txt", "e1\ne2\n")]],
            );
            epic.on_main(app, "other 2", &[("src/o.txt", "other\nmore\n")]);
            let commit = epic.on_main(app, "squash", &[("src/s.txt", "e1\ne2\n")]);
            epic.merged(app, 11, &commit);
            steps.push(step("squash", StepKind::Issue, &[11]));

            // A rebase of two commits.
            let parts: [&[(&str, &str)]; 2] = [&[("src/r.txt", "e4\n")], &[("src/q.txt", "e5\n")]];
            epic.open(app, 13, "main", &parts);
            epic.on_main(app, "other 4", &[("src/o.txt", "yet\n")]);
            epic.on_main(app, "part 0", parts[0]);
            let commit = epic.on_main(app, "part 1", parts[1]);
            epic.merged(app, 13, &commit);
            steps.push(step("rebase", StepKind::Issue, &[13]));
        } else {
            // A merge commit.
            epic.open(app, 12, "main", &[&[("src/m.txt", "e3\n")]]);
            epic.on_main(app, "other 3", &[("src/o.txt", "other\nmore\nyet\n")]);
            epic.git(app, &["merge", "-q", "--no-ff", "--no-edit", "b12"]);
            let commit = epic.shown(app);
            epic.merged(app, 12, &commit);
            steps.push(step("merge", StepKind::Issue, &[12]));

            // The target moved to the PR's own head.
            let head = epic.open(app, 20, "main", &[&[("src/f.txt", "e11\n")]]);
            epic.git(app, &["merge", "-q", "b20"]);
            epic.merged(app, 20, &head);
            steps.push(step("forward", StepKind::Issue, &[20]));
        }
        epic.on_main(app, "other 5", &[("src/o.txt", "end\n")]);
        steps
    }

    /// Acceptance 1, 2, 5 and 6: exactly the epic's lines, and again from the
    /// epic's description alone.
    fn the_epics_lines_and_no_others(kind: ForgeKind) {
        let epic = Epic::new(kind);
        let (app, lib) = (epic.app(), names(kind).lib);
        let issue = format!("{lib}#2");
        epic.looped
            .world
            .forge
            .add_issue(&issue, "Child", "Text.\n");
        let mut steps = ways_in(&epic);
        epic.squashed(lib, 11, &[("lib.txt", "l1\n")]);
        epic.on_main(lib, "other", &[("o.txt", "other\n")]);
        steps.push(epic.step_in(lib, "lib", StepKind::Issue, &[11]));
        epic.save(steps);
        let landed = epic.record();
        let github = kind == ForgeKind::GitHub;
        let expected: &[(u32, How)] = if github {
            &[(11, How::Squash), (13, How::Rebase)]
        } else {
            &[(12, How::Merge), (20, How::FastForward)]
        };
        for (number, how) in expected {
            let landing = landed.get(&epic.pr(app, *number)).expect("a landing");
            assert_eq!((landing.how, &landing.sure), (*how, &Sure::Attributed));
            // Another project's paths are counted, not named.
            assert_eq!(landing.paths.names.is_some(), github);
        }
        let paths = &landed.get(&epic.pr(lib, 11)).expect("lib").paths;
        assert_eq!((paths.count, paths.names.is_some()), (1, false));

        phases_tests::checkpoint(&epic.looped, &epic.run).expect("checkpoint");
        let kept = epic.described();
        assert_eq!(kept, landed);
        let lines: &[&str] = if github {
            &["+e1", "+e2", "+e4", "+e5"]
        } else {
            &["+e11", "+e3"]
        };
        assert_eq!(epic.added(&kept, app), lines);
        assert_eq!(epic.added(&kept, lib), ["+l1"]);

        if github {
            return;
        }
        let said = epic.verb("landed").expect("read again");
        assert!(
            !said.iter().any(|line| line.starts_with("changed ")),
            "{said:?}"
        );
        assert_eq!(epic.landed().landings, landed.landings);
    }

    /// Steps of other kinds, from the epic's description: a skill's own PR, a
    /// scripted reformat, a part of a split, and a step that was done before by
    /// another's PR.
    #[test]
    fn each_kind_of_step_comes_back_from_the_description() {
        let epic = Epic::new(ForgeKind::GitLab);
        let app = epic.app();
        epic.squashed(app, 16, &[("d.txt", "done before\n")]);
        let mut done = epic.step("done", StepKind::Issue, &[]);
        done.state = StepState::Done;
        done.note = format!("already done by {}", epic.pr(app, 16));
        let mut steps = vec![done];
        for (number, name, kind, files) in [
            (17, "skill", StepKind::Skill, [("k.txt", "e8\n")]),
            (
                18,
                "reformat",
                StepKind::Reformat,
                [("a.txt", "e9\nb\nc\n")],
            ),
            (19, "done-2", StepKind::Issue, [("p.txt", "e10\n")]),
        ] {
            epic.squashed(app, number, &files);
            steps.push(epic.step(name, kind, &[number]));
            epic.on_main(app, "other", &[("o.txt", name)]);
        }
        epic.save(steps);
        epic.record();
        phases_tests::checkpoint(&epic.looped, &epic.run).expect("checkpoint");
        let kept = epic.described();
        assert_eq!(kept.landings.len(), 3);
        assert_eq!(epic.added(&kept, app), ["+e10", "+e8", "+e9"]);
    }

    /// A PR that goes into another's branch counts within it. One that brings
    /// the default branch to another takes nothing from the landings there.
    #[test]
    fn a_stack_counts_once_and_a_promotion_takes_no_landing() {
        let epic = Epic::new(ForgeKind::GitHub);
        let app = epic.app();
        epic.git(app, &["branch", "release", "main"]);
        // A stack: 15 goes into the branch of 14, which goes onto main.
        epic.open(app, 14, "main", &[&[("src/t.txt", "e6\n")]]);
        epic.open(app, 15, "b14", &[&[("src/u.txt", "e7\n")]]);
        epic.git(app, &["checkout", "-q", "b14"]);
        let inner = epic.commit(app, "squash 15", &[("src/u.txt", "e7\n")]);
        epic.at_head(app, 14, &inner);
        epic.git(app, &["checkout", "-q", "main"]);
        epic.merged(app, 15, &inner);
        let commit = epic.on_main(
            app,
            "stack",
            &[("src/t.txt", "e6\n"), ("src/u.txt", "e7\n")],
        );
        epic.merged(app, 14, &commit);
        let mut state = epic.looped.world.forge.state();
        state.changes.get_mut(&epic.pr(app, 14)).expect("14").head = inner;
        drop(state);
        let stack = epic.step("stack", StepKind::Issue, &[14, 15]);

        let from = epic.git(app, &["rev-parse", "release"]);
        epic.at_head(app, 16, &commit);
        epic.git(app, &["branch", "-f", "release", "main"]);
        let pr = epic.pr(app, 16);
        epic.looped.world.forge.add_change(&pr, "main", &commit);
        let release = Branch {
            head: commit.clone(),
            protected: false,
            default: false,
        };
        let mut state = epic.looped.world.forge.state();
        state.branches.insert(format!("{app}:release"), release);
        let change = state.changes.get_mut(&pr).expect("16");
        change.base = "release".to_owned();
        change.base_commit = Some(from);
        drop(state);
        epic.merged(app, 16, &commit);
        epic.save(vec![stack, epic.step("promote", StepKind::Issue, &[16])]);
        let landed = epic.record();
        let within = |number| {
            landed
                .get(&epic.pr(app, number))
                .expect("a landing")
                .within
                .clone()
        };
        assert_eq!(
            [14, 15, 16].map(within),
            [None, Some(epic.pr(app, 14)), None]
        );
        assert!(landed.target(app, "main").is_some());
    }

    /// A PR from the branch that another one goes into has that one only when it merged
    /// with its commit. Else the other landed on its own target, and is read there.
    #[test]
    fn a_branch_name_hides_no_landing() {
        for (kind, closed) in [
            (ForgeKind::GitHub, false),
            (ForgeKind::GitHub, true),
            (ForgeKind::GitLab, false),
        ] {
            let epic = Epic::new(kind);
            let app = epic.app();
            epic.open(app, 14, "main", &[&[("src/t.txt", "e6\n")]]);
            let commit = epic.on_main(app, "first", &[("src/t.txt", "e6\n")]);
            epic.merged(app, 14, &commit);
            // The branch goes on, and another PR goes into it.
            epic.open(app, 15, "b14", &[&[("src/u.txt", "e7\n")]]);
            epic.git(app, &["checkout", "-q", "b14"]);
            let inner = epic.commit(app, "squash 15", &[("src/u.txt", "e7\n")]);
            epic.git(app, &["checkout", "-q", "main"]);
            epic.merged(app, 15, &inner);
            let mut state = epic.looped.world.forge.state();
            let branch = Branch {
                head: inner.clone(),
                protected: false,
                default: false,
            };
            state.branches.insert(format!("{app}:b14"), branch);
            if closed {
                // It has the commit, and never merged.
                let change = state.changes.get_mut(&epic.pr(app, 14)).expect("14");
                change.state = ChangeState::Closed;
                change.merge_commit = None;
                change.head.clone_from(&inner);
                epic.at_head(app, 14, &inner);
            }
            drop(state);
            let stack = |prs: &[u32]| vec![epic.step("stack", StepKind::Issue, prs)];
            epic.save(stack(&[14, 15]));
            let landed = epic.record();
            let of = |landed: &Landed| landed.get(&epic.pr(app, 15)).expect("15").clone();
            let landing = of(&landed);
            assert_eq!(landing.within, None);
            assert_eq!(landing.range().map(|(_, last)| last), Some(inner.as_str()));
            assert!(landed.target(app, "b14").is_some());

            // The next PR from the branch brings it on.
            epic.at_head(app, 16, &inner);
            let pr = epic.pr(app, 16);
            epic.looped.world.forge.add_change(&pr, "b14", &inner);
            let commit = epic.on_main(app, "second", &[("src/u.txt", "e7\n")]);
            epic.merged(app, 16, &commit);
            epic.save(stack(&[14, 15, 16]));
            let landed = epic.record();
            assert_eq!(of(&landed).within, Some(pr.clone()));

            // So it is for a dropped step too, whose target is gone since.
            let mut state = epic.looped.world.forge.state();
            state.branches.remove(&format!("{app}:b14"));
            drop(state);
            let mut old = epic.step("old", StepKind::Issue, &[15]);
            old.state = StepState::Dropped;
            let mut steps = stack(&[14, 16]);
            steps.push(old);
            epic.save(steps);
            let (forge, table) = (
                epic.looped.world.dyn_forge(),
                epic.run.table().expect("table"),
            );
            let none = Landed::default();
            let look = landed::look(forge, &epic.run, &table, &none);
            let look = block_on(look).expect("a look").landed;
            assert_eq!(of(&look).within.as_ref(), Some(&pr));
            assert_eq!(of(&look).step, "old");
            // The step that landed it goes before one that only names it.
            let mut steps = table.steps;
            steps.reverse();
            steps.push(epic.step("new", StepKind::Issue, &[15]));
            epic.save(steps);
            let table = epic.run.table().expect("table");
            let look = landed::look(forge, &epic.run, &table, &none);
            let look = block_on(look).expect("a look").landed;
            assert_eq!(of(&look).step, "new");
            assert_eq!(of(&look).within, Some(pr));
        }
    }

    #[test]
    fn the_epics_lines_come_back_on_github() {
        the_epics_lines_and_no_others(ForgeKind::GitHub);
    }

    #[test]
    fn the_epics_lines_come_back_on_gitlab() {
        the_epics_lines_and_no_others(ForgeKind::GitLab);
    }

    /// Acceptance 6 and 7: where each project stood is recorded before a step
    /// starts, once, and a landing before what depends on it starts.
    #[test]
    fn records_come_before_the_starts_that_build_on_them() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let (app, lib) = (epic.app(), names(kind).lib);
            let mut one = Step::new("one", StepKind::Issue, Some(&format!("{app}#2")));
            one.state = StepState::Todo;
            let mut two = one.clone();
            two.name = "two".to_owned();
            two.issue = Some(format!("{app}#3"));
            let mut last = one.clone();
            last.name = "last".to_owned();
            last.issue = Some(format!("{lib}#4"));
            last.blocked_by = vec!["one".to_owned()];
            let mut after = one.clone();
            after.name = "after".to_owned();
            after.issue = Some(format!("{app}#5"));
            after.merge_after = vec!["one".to_owned()];
            for issue in [&one, &two, &last, &after] {
                let issue = issue.issue.as_deref().expect("issue");
                epic.looped.world.forge.add_issue(issue, "Child", "Text.\n");
            }
            epic.save(vec![one, two, last, after]);
            phases_tests::checkpoint(&epic.looped, &epic.run).expect("checkpoint");

            let start = epic.shown(app);
            epic.verb("step start one").expect("one starts");
            epic.on_main(app, "other", &[("o.txt", "other\n")]);
            epic.verb("step start two").expect("two starts");
            let landed = epic.landed();
            let target = landed.target(app, "main").expect("a start");
            assert_eq!((&target.start, target.by.as_str()), (&start, "step one"));
            assert_eq!(landed.targets.len(), 1);

            // The merge went through, and the run ended before its record.
            epic.squashed(app, 11, &[("s.txt", "e1\n")]);
            let mut table = epic.run.table().expect("table");
            let merged = epic.step("one", StepKind::Issue, &[11]);
            *table.get_mut("one").expect("one") = merged;
            epic.run.save_table(&table).expect("table");
            let break_off = |broken: bool| {
                let url = if broken {
                    "/nonexistent/app".to_owned()
                } else {
                    epic.repo(app).display().to_string()
                };
                let mut state = epic.looped.world.forge.state();
                state.settings.get_mut(app).expect("app").clone_url = url;
            };
            break_off(true);
            let why = epic.verb("step start last").expect_err("refused");
            assert!(why.contains("of step one landed is not on record"), "{why}");
            assert_eq!(epic.landed().counted().count(), 0);
            // An order holds the merge, never the start (#10466).
            epic.verb("step start after").expect("after starts");
            // What a chore does for its step begins after that check.
            let why = epic.verb("chore --step last").expect_err("refused");
            assert!(why.contains("of step one landed is not on record"), "{why}");
            break_off(false);
            epic.verb("step start last").expect("last starts");
            let landed = epic.landed();
            assert_eq!(landed.landings[0].sure, Sure::Attributed);
            // A project first touched late has its start then.
            let late = landed.target(lib, "main").expect("a start");
            assert_eq!(late.by, "step last");
            assert_eq!(late.start, epic.shown(lib));

            // The next session has it all, though no checkpoint kept it.
            let (next, _) = phases_tests::session(&epic.looped, 2, 3);
            let taken = landed::of_run(&next).expect("record").expect("record");
            assert_eq!(taken, landed);
        }
    }

    /// #9558: a skill finds a project that no step names. Its start is on record
    /// before the first change there, and what the skill lands is told from what
    /// was there.
    #[test]
    fn a_project_that_a_skill_finds_has_its_start_before_its_first_change() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let (app, lib) = (epic.app(), names(kind).lib);
            let mut skill = Step::new("k", StepKind::Skill, None);
            skill.state = StepState::Todo;
            skill.note = "/refresh".to_owned();
            let mut one = Step::new("one", StepKind::Issue, Some(&format!("{app}#2")));
            one.state = StepState::Todo;
            let issue = one.issue.clone().expect("issue");
            epic.looped
                .world
                .forge
                .add_issue(&issue, "Child", "Text.\n");
            epic.save(vec![skill, one]);
            phases_tests::checkpoint(&epic.looped, &epic.run).expect("checkpoint");
            epic.verb("step start k").expect("k starts");
            assert!(epic.landed().target(lib, "main").is_none());

            let reports = |step: &str, project: &str| {
                let dir = epic.run.step_dir(step).expect("directory");
                let dir = dir.display().to_string();
                let words = [
                    "implement-epic",
                    "reports",
                    "--step-dir",
                    &dir,
                    "--project",
                    project,
                ];
                dispatch(Line::try_parse_from(words).expect("parses").verb)
                    .map(|outcome| outcome.lines)
            };
            let before = epic.shown(lib);
            assert_eq!(reports("k", lib), Ok(vec![format!("started {lib}")]));
            epic.on_main(lib, "the skill's", &[("s.txt", "skill\n")]);
            assert_eq!(reports("k", lib), Ok(vec![format!("known {lib}")]));
            let landed = epic.landed();
            let target = landed.target(lib, "main").expect("a start");
            assert_eq!((&target.start, target.by.as_str()), (&before, "step k"));

            for (step, project, why) in [
                ("one", lib, "one is no skill step"),
                ("k", "the project's name", "names no project"),
                ("k", "acme/none", "can't be read"),
            ] {
                let said = reports(step, project).expect_err("refused");
                assert!(said.contains(why), "{said}");
            }
            assert_eq!(epic.landed(), landed);
        }
    }

    /// Acceptance 3: what a person merged under another message, at another head
    /// than was agreed, and with a change of their own.
    #[test]
    fn a_persons_merge_is_judged_by_its_lines() {
        let epic = Epic::new(ForgeKind::GitHub);
        let app = epic.app();
        epic.squashed(app, 11, &[("s.txt", "e1\n")]);
        let agreed = epic.open(app, 12, "main", &[&[("t.txt", "e2\n")]]);
        epic.git(app, &["checkout", "-q", "b12"]);
        let head = epic.commit(app, "after it was agreed", &[("t.txt", "e2\ne3\n")]);
        epic.at_head(app, 12, &head);
        let text = [("t.txt", "e2\ne3\n")];
        let commit = epic.on_main(app, "Revert \"nothing\" (#99)", &text);
        epic.merged(app, 12, &commit);
        epic.open(app, 13, "main", &[&[("u.txt", "e4\n")]]);
        let commit = epic.on_main(app, "with more", &[("u.txt", "e4\nmine\n")]);
        epic.merged(app, 13, &commit);
        let mut changed = epic.step("two", StepKind::Issue, &[12]);
        changed.head = vec![head.clone()];
        let mut state = epic.looped.world.forge.state();
        state.changes.get_mut(&epic.pr(app, 12)).expect("12").head = head.clone();
        drop(state);
        epic.save(vec![
            epic.step("one", StepKind::Issue, &[11]),
            changed,
            epic.step("three", StepKind::Issue, &[13]),
        ]);
        let log = format!(
            "2026-01-01T00:00:00Z agreed: {agreed} rounds 1 blocking 0 other 0 capped 0 decided_alone 0\n"
        );
        let folder = epic.run.step_dir("two").expect("step folder");
        fs::write(folder.join("log.md"), log).expect("log");
        // The session landed the third one, and logged no agreement.
        let given = epic.git(app, &["rev-parse", "b13"]);
        let attempt = Attempt {
            id: "1.0123abcd".to_owned(),
            run: epic
                .run
                .dir
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned(),
            step: "three".to_owned(),
            verb: AttemptVerb::Land,
            job: "-".to_owned(),
            project: app.to_owned(),
            issue: None,
            branch: None,
            prs: vec![epic.pr(app, 13)],
            heads: vec![given.clone()],
            base: None,
            end: None,
            accepted: true,
        };
        let folder = epic.run.step_dir("three").expect("step folder");
        fs::create_dir_all(folder.join("attempts")).expect("attempts");
        let text = serde_json::to_string(&attempt).expect("attempt");
        fs::write(folder.join("attempts/1.json"), text).expect("attempt");
        let landed = epic.record();
        assert_eq!(landed.landings[0].reviewed, None);
        let two = landed.get(&epic.pr(app, 12)).expect("12");
        assert_eq!(two.sure, Sure::Attributed);
        assert_eq!((&two.reviewed, &two.head), (&Some(agreed), &Some(head)));
        let three = landed.get(&epic.pr(app, 13)).expect("13");
        let why = "its commit is not what git makes of the PR";
        assert_eq!(three.sure, Sure::Partly(why.to_owned()));
        assert_eq!(three.reviewed, Some(given));
        assert_eq!(landed.later, []);

        // Its text changed on the forge afterwards.
        let mut state = epic.looped.world.forge.state();
        let change = state.changes.get_mut(&epic.pr(app, 11)).expect("11");
        change.description = "Other words.".to_owned();
        drop(state);
        let said = epic.verb("landed").expect("read again");
        let line = format!("changed {}: its text", epic.pr(app, 11));
        assert!(said.contains(&line), "{said:?}");
        // The landing's own text stays on record, so it is told again.
        assert_eq!(epic.landed(), landed);
    }

    /// Acceptance 2 and 4: a target that was pushed over, and a PR that is gone.
    #[test]
    fn a_commit_that_is_gone_is_unknown() {
        for kind in KINDS {
            let epic = Epic::new(kind);
            let app = epic.app();
            epic.squashed(app, 11, &[("s.txt", "e1\n")]);
            epic.save(vec![epic.step("one", StepKind::Issue, &[11])]);
            let before = epic.record();
            assert_eq!(before.landings[0].sure, Sure::Attributed);

            // The same lines come back as another commit, by nobody's PR.
            epic.git(app, &["reset", "-q", "--hard", "HEAD~1"]);
            epic.on_main(app, "squash 11", &[("o.txt", "x\n"), ("s.txt", "e1\n")]);
            let said = epic.verb("landed").expect("read again").join("\n");
            let gone = "its target branch doesn't hold the commit";
            assert!(said.contains(&format!("unknown: {gone}")), "{said}");
            let landed = epic.landed();
            assert_eq!(landed.landings[0].sure, Sure::Unknown(gone.to_owned()));
            assert_eq!(landed.landings[0].range(), None);
            assert_eq!(landed.landings[0].last, before.landings[0].last);
            assert_eq!(landed.counted().count(), 0);

            let mut state = epic.looped.world.forge.state();
            state.changes.clear();
            drop(state);
            let said = epic.verb("landed").expect("read again").join("\n");
            assert!(
                said.contains("unknown: the forge doesn't have the PR"),
                "{said}"
            );
        }
    }

    /// What landed on a branch that is gone by the time that it is recorded stands where the
    /// last of it landed, and reading it again changes nothing.
    #[test]
    fn a_branch_that_is_gone_is_read_at_its_last_landing() {
        for (kind, is_known) in KINDS.map(|it| [(it, true), (it, false)]).concat() {
            let epic = Epic::new(kind);
            let app = epic.app();
            epic.git(app, &["branch", "next"]);
            let land = |number: u32, file: &str| {
                epic.open(app, number, "next", &[&[(file, "e\n")]]);
                epic.git(app, &["checkout", "-q", "next"]);
                let commit = epic.commit(app, "squash", &[(file, "e\n")]);
                epic.git(app, &["checkout", "-q", "main"]);
                epic.merged(app, number, &commit);
                commit
            };
            let shows = |head: Option<&String>| {
                let mut state = epic.looped.world.forge.state();
                let name = format!("{app}:next");
                let Some(head) = head else {
                    state.branches.remove(&name);
                    return;
                };
                let branch = Branch {
                    head: head.clone(),
                    protected: false,
                    default: false,
                };
                state.branches.insert(name, branch);
            };
            let first = land(11, "a11.txt");
            shows(Some(&first));
            epic.save(vec![epic.step("one", StepKind::Issue, &[11])]);
            if is_known {
                epic.record();
            }
            let second = land(12, "a12.txt");
            shows(None);
            epic.git(app, &["branch", "-q", "-D", "next"]);
            epic.save(vec![
                epic.step("one", StepKind::Issue, &[11]),
                epic.step("two", StepKind::Issue, &[12]),
            ]);
            let landed = epic.record();
            let of = |landed: &Landed| {
                let all = landed.landings.iter();
                let all = all.map(|it| (it.sure.clone(), it.last.clone()));
                all.collect::<Vec<_>>()
            };
            let expected = [first, second.clone()].map(|it| (Sure::Attributed, Some(it)));
            assert_eq!(of(&landed), expected);
            let target = landed.target(app, "next").expect("the branch");
            assert_eq!(target.seen, second);
            epic.verb("landed").expect("read again");
            assert_eq!(epic.landed(), landed);
            // What was known of them stands when the PR's own commits are gone too.
            let pr = epic.pr(app, 12);
            let mut state = epic.looped.world.forge.state();
            state.changes.get_mut(&pr).expect("the PR").head = "d".repeat(40);
            drop(state);
            epic.verb("landed").expect("read again");
            let now = epic.landed();
            assert_eq!(of(&now), of(&landed));
        }
    }

    /// Two branches that ended at one commit are two targets when both are gone.
    #[test]
    fn two_branches_that_are_gone_at_one_commit_are_both_recorded() {
        let epic = Epic::new(ForgeKind::GitHub);
        let app = epic.app();
        for (number, branch) in [(11, "one"), (12, "two")] {
            epic.git(app, &["branch", branch]);
            epic.open(app, number, branch, &[&[("a.txt", "a\n")]]);
        }
        let commit = epic.commit(app, "both", &[("a.txt", "a\n")]);
        for number in [11, 12] {
            epic.merged(app, number, &commit);
        }
        epic.save(vec![epic.step("one", StepKind::Issue, &[11, 12])]);
        let landed = epic.record();
        for branch in ["one", "two"] {
            let target = landed.target(app, branch);
            assert_eq!(target.map(|it| &it.seen), Some(&commit), "{branch}");
        }
    }

    /// Behavior 5: a revert, the same lines again, and an edit, each apart from
    /// the landing as it was.
    #[test]
    fn later_commits_are_kept_apart_from_the_landing() {
        let epic = Epic::new(ForgeKind::GitLab);
        let app = epic.app();
        epic.on_main(app, "before", &[("src/a.txt", "a\n")]);
        epic.squashed(app, 11, &[("src/a.txt", "a\ne1\n")]);
        epic.save(vec![epic.step("one", StepKind::Issue, &[11])]);
        let first = epic.record();
        let pr = epic.pr(app, 11);
        assert_eq!(first.standing(&pr), Standing::Stands);
        epic.on_main(app, "other", &[("src/o.txt", "other\n")]);
        let back = epic.on_main(app, "no title says so", &[("src/a.txt", "a\n")]);
        epic.verb("landed").expect("read again");
        assert_eq!(epic.landed().standing(&pr), Standing::Reverted(&back));

        // An epic's own PR makes it again.
        let again = epic.squashed(app, 12, &[("src/a.txt", "a\ne1\n")]);
        let edit = epic.on_main(app, "edit", &[("src/a.txt", "a\ne2\n")]);
        epic.save(vec![
            epic.step("one", StepKind::Issue, &[11]),
            epic.step("two", StepKind::Issue, &[12]),
        ]);
        let landed = epic.record();
        assert_eq!(landed.standing(&pr), Standing::Reapplied(&again));
        assert_eq!(landed.landings[0], first.landings[0]);
        let told = |later: &larch_core::implement_epic::landed::Later| {
            (later.commit.clone(), later.relation)
        };
        let later: Vec<_> = landed.later.iter().map(told).collect();
        let expected = [
            (back, Relation::Reverts),
            (again, Relation::Reapplies),
            (edit, Relation::Edits),
        ];
        assert_eq!(later, expected);
    }
}
