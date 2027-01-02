//! What a child's review left, on its PR and in the epic's state (#9556), on
//! both fake forges.
#[cfg(test)]
mod remainders_tests {
    use super::super::{World, block_on, names, phases::phases_tests};
    use crate::implement_epic_commands::{
        DecideArgs, RoundFetchArgs, Run,
        deciding::decide,
        posting::Unposted,
        remainders::{name_again, publish, read},
        round_files::round_review,
    };
    use larch_core::{
        implement_epic::{
            forge::{ForgeKind, RunForge},
            remainder_record::{self, Named},
            table::{StateTable, Step, StepKind, StepState, epic_mark},
        },
        review_engine::{
            left::{Gap, Left},
            remainder::remainder,
            subject::{Assignment, Commit, Digest, Party, Place, Revision, Unit},
        },
    };
    use std::fs;

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];
    const HEAD: &str = "abcdef1abcdef1abcdef1abcdef1abcdef1abcde";

    /// An epic of protocol 3 with one step, whose review ended at `HEAD`.
    struct Child {
        world: World,
        pr: String,
        left: Left,
    }

    impl Child {
        fn new(kind: ForgeKind) -> Self {
            let n = names(kind);
            let world = World::new(kind, n.epic);
            phases_tests::larch_runs(3);
            fs::write(world.run.path("protocol"), "3\n").expect("protocol");
            world.forge.add_project(n.lib);
            let pr = format!("{}{}7", n.lib, n.change);
            world.forge.add_change(&pr, "2-lower", HEAD);
            let mut step = Step::new("s1", StepKind::Issue, Some(&format!("{}#2", n.lib)));
            step.state = StepState::Review;
            step.mr = vec![pr.clone()];
            step.head = vec![HEAD.to_owned()];
            step.note = "an earlier note".to_owned();
            world
                .run
                .save_table(&StateTable::new(vec![step]))
                .expect("table");
            let left = Left {
                place: Place {
                    subject: n.epic.to_owned(),
                    unit: Unit::Child {
                        step: "s1".to_owned(),
                    },
                    round: 2,
                },
                revisions: vec![Revision {
                    of: pr.clone(),
                    base: Commit::new(&"0".repeat(40)).expect("commit"),
                    head: Commit::new(HEAD).expect("commit"),
                }],
                repairs: Vec::new(),
                disagreements: Vec::new(),
                open: Vec::new(),
                gaps: Vec::new(),
            };
            Self { world, pr, left }
        }

        /// `count` gaps, each with a reason of `words` words.
        fn gaps(&self, count: usize, words: usize) -> Left {
            let gaps = (0..count).map(|number| Gap {
                reviewer: Party::new("child-proposer").expect("party"),
                assignment: Assignment::new(&format!("part-{number}")).expect("assignment"),
                what: None,
                why: "failed ".repeat(words).trim().to_owned(),
            });
            Left {
                gaps: gaps.collect(),
                ..self.left.clone()
            }
        }

        fn publish(&self, left: &Left) -> Result<Named, Unposted> {
            let forge: &dyn RunForge = &*self.world.forge;
            let of = ("s1", self.pr.as_str());
            block_on(publish(forge, &self.world.run, of, left))
        }

        /// What another session reads, which has the epic's state and none of
        /// this one's files.
        fn read(&self) -> Result<Option<Left>, String> {
            let dir = self.world.scratch().join("another");
            fs::create_dir_all(dir.join("steps")).expect("folder");
            for file in ["epic", "session", "protocol", "state.tsv"] {
                fs::copy(self.world.run.path(file), dir.join(file)).expect("state");
            }
            block_on(read(&*self.world.forge, &Run { dir }, "s1"))
        }

        fn named(&self) -> Option<Named> {
            let table = self.world.run.table().expect("table");
            remainder_record::of(table.get("s1").expect("step"))
        }

        fn comments(&self) -> Vec<String> {
            let state = self.world.forge.state();
            let comments = state.changes[&self.pr].comments.iter();
            let bodies = comments.map(|comment| comment.body.clone()).collect();
            drop(state);
            bodies
        }
    }

    /// Acceptance 1 and 5: each file is read back whole, in as many comments as
    /// it needs, and `none` is said and never concluded.
    #[test]
    fn a_new_session_reads_back_what_the_review_left() {
        for kind in KINDS {
            let child = Child::new(kind);
            assert_eq!(child.read(), Ok(None), "no file is on record");
            let named = child.publish(&child.left).expect("published");
            assert_eq!(child.comments().len(), 1);
            assert!(child.comments()[0].contains("\nnone: "));
            assert!(!child.comments()[0].contains(names(kind).epic));
            assert_eq!(child.named(), Some(named.clone()));
            assert_eq!(child.read(), Ok(Some(child.left.clone())));
            assert_eq!(child.publish(&child.left).expect("again"), named);
            assert_eq!(child.comments().len(), 1);

            // A red job later was repaired in the same round: the new file
            // counts from then on.
            let more = child.gaps(5, 2500);
            let named = child.publish(&more).expect("published");
            assert!(named.digests.len() > 1);
            assert_eq!(child.comments().len(), 1 + named.digests.len());
            assert_eq!(child.read(), Ok(Some(more)));
            let table = child.world.run.table().expect("table");
            let note = &table.get("s1").expect("step").note;
            assert!(note.starts_with("an earlier note"), "{note}");
            assert_eq!(note.matches("review left").count(), 1, "{note}");
        }
    }

    /// One that an earlier larch put there is read too.
    #[test]
    fn a_remainder_with_the_epics_name_is_read() {
        for kind in KINDS {
            let child = Child::new(kind);
            child.publish(&child.left).expect("published");
            let text = remainder(&child.left).expect("text").concat();
            let mut state = child.world.forge.state();
            let comment = &mut state.changes.get_mut(&child.pr).expect("pr").comments[0];
            let n = names(kind);
            comment.body = comment.body.replace(&epic_mark(n.epic, n.lib), n.epic);
            assert!(comment.body.contains(n.epic));
            drop(state);
            let mut table = child.world.run.table().expect("table");
            let named = Named {
                round: 2,
                digests: vec![Digest::of(&text).to_string()],
            };
            let step = table.get_mut("s1").expect("step");
            step.note = remainder_record::noted("", &named);
            child.world.run.save_table(&table).expect("table");
            assert_eq!(child.read(), Ok(Some(child.left.clone())));
            // Its name was lost with a session that broke off.
            table.get_mut("s1").expect("step").note = String::new();
            child.world.run.save_table(&table).expect("table");
            let of = ("s1", child.pr.as_str());
            let forge: &dyn RunForge = &*child.world.forge;
            block_on(name_again(forge, &child.world.run, of, &child.left)).expect("read");
            assert_eq!(child.named(), Some(named.clone()));
            // It isn't posted again either.
            assert_eq!(child.publish(&child.left).expect("there"), named);
            assert_eq!(child.comments().len(), 1);
        }
    }

    #[test]
    fn a_missing_or_altered_remainder_is_unreadable() {
        for kind in KINDS {
            let child = Child::new(kind);
            let more = child.gaps(5, 2500);
            child.publish(&more).expect("published");
            let change = |alter: &dyn Fn(&mut Vec<larch_core::implement_epic::forge::Comment>)| {
                let mut state = child.world.forge.state();
                alter(&mut state.changes.get_mut(&child.pr).expect("pr").comments);
            };
            let whole = child.world.forge.state().changes[&child.pr]
                .comments
                .clone();
            change(&|all| all[0].body = all[0].body.replacen("failed", "worked", 1));
            child.read().expect_err("altered");
            change(&|all| all[0].author = "mallory".to_owned());
            child.read().expect_err("a stranger's");
            change(&|all| {
                all.clone_from(&whole);
                all.pop();
            });
            child.read().expect_err("a part is missing");
            change(&|all| all.clear());
            child.read().expect_err("missing");
            change(&|all| all.clone_from(&whole));
            assert_eq!(child.read(), Ok(Some(more)));
        }
    }

    /// The epic's repository moved since: the file on the PR still names the old one.
    #[test]
    fn what_was_left_before_a_move_is_read() {
        let child = Child::new(ForgeKind::GitHub);
        child.publish(&child.left).expect("published");
        let run = &child.world.run;
        let epic = run.epic();
        let (old, number) = epic.split_once('#').expect("an issue");
        fs::write(run.path("epic"), format!("new/home#{number}\n")).expect("epic");
        child.read().expect_err("no move is on record");
        let shared = child.world.scratch().join("loop");
        fs::create_dir_all(&shared).expect("folder");
        let line = format!("/loops/old\t{old}\tnew/home\t7\tdone\n");
        fs::write(shared.join("relocations.tsv"), line).expect("a move");
        let another = child.world.scratch().join("another");
        let of_loop = format!("loop\t{}\n", shared.display());
        fs::write(another.join("run.tsv"), of_loop).expect("run");
        assert_eq!(child.read(), Ok(Some(child.left.clone())));
    }

    /// The step names a file only once its PR shows it.
    #[test]
    fn a_remainder_of_something_else_is_not_published() {
        for kind in KINDS {
            let child = Child::new(kind);
            let mut other = child.left.clone();
            other.place.subject = "acme/other#1".to_owned();
            child.publish(&other).expect_err("another epic's");
            let mut other = child.left.clone();
            other.revisions[0].head = Commit::new(&"1".repeat(40)).expect("commit");
            child.publish(&other).expect_err("the PR has another head");
            fs::write(child.world.run.path("protocol"), "2\n").expect("protocol");
            child.publish(&child.left).expect_err("protocol 2");
            assert_eq!((child.named(), child.comments().len()), (None, 0));
        }
    }

    /// Acceptance 4: nobody reserves a round or decides alone.
    #[test]
    fn protocol_twos_end_of_a_review_is_refused() {
        let child = Child::new(ForgeKind::GitHub);
        let run = &child.world.run;
        let reserved = round_review(&RoundFetchArgs {
            run: run.dir.clone(),
            step: "s1".to_owned(),
            prs: vec![child.pr.clone()],
        });
        let alone = decide(&DecideArgs {
            dir: run.step_dir("s1").expect("folder"),
            round: 1,
            finding: 1,
            why: "it is so".to_owned(),
            pr: None,
        });
        for refused in [reserved, alone] {
            let why = refused.map(|_| ()).expect_err("protocol 3");
            assert!(why.contains("ends by itself"), "{why}");
        }
        assert_eq!(child.comments(), Vec::<String>::new());
    }
}
