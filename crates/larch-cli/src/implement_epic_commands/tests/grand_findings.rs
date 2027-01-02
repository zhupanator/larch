//! The findings of an epic's final review, posted in each project (#9565), on
//! both fake forges.
#[cfg(test)]
pub mod grand_findings_tests {
    use super::super::{World, block_on, names, phases::phases_tests};
    use crate::{
        implement_epic_commands::grand_findings::{before, publish, read},
        review_engine_commands::keeping::Keeper,
    };
    use larch_core::{
        implement_epic::{
            forge::{Comment, FailureKind, ForgeKind},
            grand_review::{Finding, Findings, FindingsId, Reference, Told, named},
            table::{StateTable, Step, StepKind, epic_mark},
        },
        review_engine::{
            left::Cause,
            record::{Record as _, RecordRef},
            repairs::Due,
            subject::{Commit, ItemId, Place, Revision, Severity, Unit},
        },
    };
    use std::fs;
    use tempfile::TempDir;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    /// An epic of protocol 3 with a step in each of two projects.
    pub struct Epic {
        pub world: World,
        /// Where a new session on another machine keeps its files.
        folder: TempDir,
        unit: Unit,
    }

    pub fn finding(number: u32, defect: &str, text: &str) -> Finding {
        let defect = ItemId::new(defect).expect("item");
        Finding {
            number,
            first: None,
            severity: Severity::Blocking,
            private: false,
            told: Some(Box::new(Told {
                title: "A page is lost".to_owned(),
                due: Due {
                    cause: Cause::Item(defect.clone()),
                    severity: Severity::Blocking,
                    failure: text.to_owned(),
                    required: "every page comes".to_owned(),
                    cases: Vec::new(),
                    proof: "count them".to_owned(),
                    evidence: Vec::new(),
                },
                repair: "read on".to_owned(),
                fell_short: Vec::new(),
            })),
            defect,
        }
    }

    impl Epic {
        pub fn new(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            phases_tests::larch_runs(3);
            fs::write(world.run.path("protocol"), "3\n").expect("protocol");
            phases_tests::in_review(&world.run, 1);
            if n.epic.contains('#') {
                world.forge.add_issue(n.epic, "the epic", "");
            }
            let mut steps = Vec::new();
            for project in [n.app, n.lib] {
                world.forge.add_project(project);
                let issue = format!("{project}#2");
                world.forge.add_issue(&issue, "a step", "");
                steps.push(Step::new(
                    &format!("s{}", steps.len() + 1),
                    StepKind::Issue,
                    Some(&issue),
                ));
            }
            (world.run.save_table(&StateTable::new(steps))).expect("table");
            Self {
                world,
                folder: tempfile::tempdir().expect("folder"),
                unit: Unit::Epic { cycle: 1 },
            }
        }

        pub fn names(&self) -> super::super::Names {
            names(self.world.dyn_forge().kind())
        }

        pub fn findings(&self, round: u8, project: &str, findings: Vec<Finding>) -> Findings {
            let commit = |digit: &str| Commit::new(&digit.repeat(40)).expect("commit");
            Findings {
                review: None,
                place: Place {
                    subject: self.world.run.epic(),
                    unit: self.unit.clone(),
                    round,
                },
                project: project.to_owned(),
                revisions: vec![Revision {
                    of: format!("{}@main", project.replace('/', "~")),
                    base: commit("a"),
                    head: commit("b"),
                }],
                findings,
            }
        }

        fn keep<T>(&self, then: impl FnOnce(&Keeper<'_>) -> T) -> T {
            let epic = self.world.run.epic();
            then(&Keeper {
                root: self.folder.path(),
                subject: &epic,
                unit: &self.unit,
            })
        }

        fn publish(&self, findings: &Findings) -> Result<(String, RecordRef), String> {
            let (forge, run) = (&*self.world.forge, &self.world.run);
            self.keep(|keeper| block_on(publish(forge, run, keeper, findings)))
        }

        fn read(&self, id: &FindingsId) -> Result<Option<Findings>, String> {
            let (forge, run) = (&*self.world.forge, &self.world.run);
            self.keep(|keeper| block_on(read(forge, run, keeper, id)))
        }

        /// The comments on each issue that has any.
        fn posted(&self) -> Vec<(String, Vec<Comment>)> {
            let state = self.world.forge.state();
            let all = state
                .issues
                .iter()
                .filter(|(_, it)| !it.comments.is_empty());
            let all = all.map(|(name, it)| (name.clone(), it.comments.clone()));
            let all = all.collect();
            drop(state);
            all
        }
    }

    /// Acceptance 3, 4 and 7 of #9565: each project's post holds its own words
    /// alone, and a reader finds each by its reference.
    #[test]
    fn each_project_has_its_own_post() {
        for kind in KINDS {
            let (epic, n) = (Epic::new(kind), names(kind));
            let app = epic.findings(1, n.app, vec![finding(1, "C1-R1-B001", "the app forgets")]);
            let lib = epic.findings(1, n.lib, vec![finding(1, "C1-R1-B001", "the lib is late")]);
            let more = epic.findings(2, n.lib, vec![finding(1, "C1-R2-B001", "a second round")]);
            assert_eq!(epic.posted().len(), 0, "settling alone writes nothing");
            for one in [&app, &lib, &more] {
                let (home, _) = epic.publish(one).expect("published");
                assert!(home.starts_with(&one.project), "{home}");
            }
            for (home, comments) in epic.posted() {
                for comment in comments {
                    let (own, other) = if home.starts_with(n.app) {
                        ("the app forgets", "the lib is late")
                    } else {
                        ("the lib is late", "the app forgets")
                    };
                    let body = comment.body;
                    let is_own = home.split('#').next() == n.epic.split('#').next();
                    assert_eq!(body.contains(n.epic), is_own, "{body}");
                    assert!(body.contains(own) || body.contains("a second round"));
                    assert!(!body.contains(other));
                }
            }
            let ids = [&app, &lib, &more].map(larch_core::review_engine::record::Record::id);
            let all: Vec<Findings> = (ids.iter())
                .map(|id| epic.read(id).expect("read").expect("there"))
                .collect();
            let name: Reference = format!("{} C1-R2-F1", n.lib).parse().expect("name");
            let told = named(&all, &name).and_then(|it| it.told.as_ref());
            assert_eq!(told.expect("told").due.failure, "a second round");
            let none = epic.findings(3, n.app, Vec::new()).id();
            assert_eq!(epic.read(&none), Ok(None), "not posted isn't clean");
        }
    }

    /// Acceptance 6 of #9565: an unknown outcome leaves one post in the end.
    #[test]
    fn a_lost_reply_leaves_one_post_that_never_changes() {
        for kind in KINDS {
            let (epic, n) = (Epic::new(kind), names(kind));
            let one = epic.findings(1, n.lib, vec![finding(1, "C1-R1-B001", "it is late")]);
            let forge = &epic.world.forge;
            forge.script_refusal("post_comment", FailureKind::Timeout, "nobody knows");
            epic.publish(&one).expect_err("unconfirmed");
            assert_eq!(epic.posted().len(), 0);
            forge.state().landed_refusals = 1;
            let first = epic.publish(&one).expect("landed");
            assert_eq!(epic.publish(&one), Ok(first));
            let posted = epic.posted();
            assert_eq!((posted.len(), posted[0].1.len()), (1, 1));
            let mut other = one.clone();
            other.findings[0].severity = Severity::Critical;
            if let Some(told) = &mut other.findings[0].told {
                told.due.severity = Severity::Critical;
            }
            let refused = epic.publish(&other).expect_err("it never changes");
            assert!(refused.contains("posted already"), "{refused}");
            assert_eq!(epic.posted(), posted);
            // A copy by anyone else counts for nothing.
            for issue in forge.state().issues.values_mut() {
                for comment in &mut issue.comments {
                    "mallory".clone_into(&mut comment.author);
                }
            }
            assert_eq!(epic.read(&one.id()), Ok(None));
        }
    }

    /// The next review posts its own record of the same round, and is shown the lost one's.
    #[test]
    fn a_later_review_posts_beside_a_lost_one() {
        for kind in KINDS {
            let (epic, n) = (Epic::new(kind), names(kind));
            let (run, forge) = (&epic.world.run, &*epic.world.forge);
            let one = epic.findings(1, n.lib, vec![finding(1, "C1-R1-B001", "it is late")]);
            epic.publish(&one).expect("published");
            let shown = || block_on(before(forge, run));
            assert_eq!(shown(), Ok(Vec::new()));
            crate::implement_epic_commands::progress::again(run).expect("anew");
            let other = epic.findings(1, n.lib, vec![finding(1, "C1-R1-B001", "it is lost")]);
            let first = epic.publish(&other).expect("published");
            assert_eq!(epic.publish(&other), Ok(first));
            assert_eq!(shown(), Ok(vec![one.public().expect("public")]));
        }
    }

    /// A record is read and not posted again when an earlier larch wrote it, and after the
    /// epic's repository moved.
    #[test]
    fn a_record_counts_as_it_was_written() {
        let (epic, n) = (Epic::new(ForgeKind::GitHub), names(ForgeKind::GitHub));
        let (run, forge) = (&epic.world.run, &epic.world.forge);
        let one = epic.findings(1, n.lib, vec![finding(1, "C1-R1-B001", "it is late")]);
        let (home, _) = epic.publish(&one).expect("published");
        let public = one.public().expect("public");
        let new = forge.state().issues[&home].comments[0].body.clone();
        let old = new.replace(&epic_mark(n.epic, n.lib), n.epic);
        assert_ne!(old, new);
        let dir = epic.folder.path().join("loop");
        fs::create_dir_all(&dir).expect("folder");
        fs::write(run.path("run.tsv"), format!("loop\t{}\n", dir.display())).expect("run");
        for (moved, body) in [(false, &old), (true, &old), (true, &new)] {
            (forge.state().issues.get_mut(&home).expect("home").comments[0].body).clone_from(body);
            if moved {
                fs::write(run.path("epic"), "new/home#1\n").expect("epic");
                let line = format!("/loops/old\t{}\tnew/home\t7\tdone\n", n.app);
                fs::write(dir.join("relocations.tsv"), line).expect("a move");
            }
            let now = epic.findings(1, n.lib, one.findings.clone());
            let mut shown = public.clone();
            shown.place.subject = run.epic();
            assert_eq!(epic.read(&now.id()), Ok(Some(shown)), "{moved} {body}");
            epic.publish(&now).expect("there");
            assert_eq!(forge.state().issues[&home].comments.len(), 1);
        }
    }

    #[test]
    fn what_may_not_be_posted_is_not() {
        for kind in KINDS {
            let (epic, n) = (Epic::new(kind), names(kind));
            let mut secret = finding(1, "C1-R1-B001", "anyone may read it");
            secret.private = true;
            let one = epic.findings(1, n.lib, vec![secret]);
            epic.publish(&one).expect("published");
            let body = epic.posted()[0].1[0].body.clone();
            assert!(body.contains("C1-R1-B001") && !body.contains("anyone may read it"));
            let mut other = epic.findings(2, n.lib, Vec::new());
            other.place.subject = "acme/other#1".to_owned();
            epic.publish(&other).expect_err("another epic's");
            let nowhere = epic.findings(2, "a/none", Vec::new());
            let refused = epic.publish(&nowhere).expect_err("no step there");
            assert!(refused.contains("nothing was posted"), "{refused}");
            fs::write(epic.world.run.path("protocol"), "2\n").expect("protocol");
            (epic.publish(&epic.findings(2, n.lib, Vec::new()))).expect_err("protocol 2");
            assert_eq!(epic.posted().len(), 1);
        }
    }
}
