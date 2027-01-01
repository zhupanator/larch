//! Plays the events of the landing model (`landing_model.rs`) under protocol 3
//! (#9576): the `session` command drives the step, its jobs run in this process,
//! and the test does what the owner, the host, the operator and the forge do.
use super::{
    super::{
        check,
        child_review::child_review_tests::repaired,
        lifts_landing::lifts_landing_tests::{owe_pr, owe_project},
        names,
        session_command::session_command_tests::verb,
        whole_child::whole_child_tests::Whole,
    },
    landing_model::{Event, Seen, Stage},
    landing_play::{Look, STEP, number_of, stage},
};
use crate::implement_epic_commands::{ReviewFirstArgs, Run, binding::Pace, looping::record_answer};
use larch_core::implement_epic::{
    ci::Conclusion,
    evidence::Evidence,
    forge::{Branch, ChangeState, Closer, DefaultCi, ForgeKind, Mergeability},
    operator_answers::Lift,
};
use larch_test_support::git;
use std::fs;

pub struct Command {
    whole: Whole,
    kind: ForgeKind,
    /// The number of the session that is under way.
    session: u32,
    issue: String,
    pr: String,
    /// The PR's heads, the present one last.
    heads: Vec<String>,
    /// The run of the session that asked the owner last.
    asked: Run,
    /// What the owner's next hand-back says is due.
    due: &'static str,
    conflict: bool,
    /// The host can't wake the owner that the next conflict is for.
    lost: bool,
    /// The review's request that the owner has.
    repair: String,
    /// The reference of the open question about the approval.
    question: Option<String>,
    told: usize,
    word_for: Option<u8>,
}

impl Command {
    /// A run whose one step has its owner at work and its PR open. The review
    /// will find nothing.
    pub fn start(kind: ForgeKind) -> Self {
        let play = Self::unheld(kind);
        // The epic holds that the step is under way.
        let run = play.whole.host.dir();
        verb(&["checkpoint", "--run", &run]).expect("a checkpoint");
        play
    }

    /// [`Self::start`], where no checkpoint has told the epic of the owner's start.
    pub fn unheld(kind: ForgeKind) -> Self {
        let whole = Whole::new(kind);
        owe_project(&whole.host.looped.world, kind, names(kind).app);
        let head = whole.child.head();
        for program in ["codex", "sonnet"] {
            whole.child.finds_nothing(program, &head);
        }
        whole.confirms();
        let pr = whole.begun();
        let asked = whole.host.run.clone();
        Self {
            whole,
            kind,
            session: 1,
            issue: format!("{}#2", names(kind).app),
            pr,
            heads: vec![head],
            asked,
            due: "first review",
            conflict: false,
            lost: false,
            repair: String::new(),
            question: None,
            told: 0,
            word_for: None,
        }
    }

    /// The owner is gone when the next conflict is to be resolved.
    pub const fn loses_its_owner(&mut self) {
        self.lost = true;
    }

    /// How often the merge past the approval was made.
    pub fn lifted(&self) -> usize {
        let lifted = format!("lift {}", self.pr);
        let state = self.whole.host.looped.world.forge.state();
        state.calls.iter().filter(|call| **call == lifted).count()
    }

    /// Let `event` happen.
    pub fn play(&mut self, event: Event) {
        match event {
            Event::HandBack => {
                let (whole, asked) = (&self.whole, &self.asked);
                whole.hands_back_in(asked, &self.pr, self.due);
            }
            // What the session reads begins the job that is due.
            Event::Record => {
                let next = self.whole.host.next();
                assert_eq!(next, "wait -");
            }
            Event::Agree => {
                assert_eq!(self.until(Stage::Agreed), "wait -");
            }
            Event::Conflict => self.target_moves(),
            Event::Resolve => self.resolve(),
            Event::OweApproval => {
                owe_pr(&self.whole.host.looped.world.forge, &self.pr);
                self.show_status();
            }
            Event::AnswerLift => {
                let reference = self.question.take().expect("a question");
                let dir = self.whole.host.looped.dir();
                record_answer(&dir, &reference, "lift", Some("lift"), &Pace::fake(0))
                    .expect("an answer");
                let words = ["--reference", &reference, "--lift", &self.pr];
                self.verb("waiting-settle", &words);
                self.saved();
            }
            Event::AnswerLost => {
                let mut state = self.whole.host.looped.world.forge.state();
                state.lost_merges.insert(self.pr.clone());
            }
            Event::SessionLands => self.lands(),
            Event::LandUnread => {
                self.land_job();
                self.restart();
            }
            Event::Close => {
                assert_eq!(self.whole.host.next(), format!("judge {STEP}"));
                self.verb("step", &["close", STEP]);
                self.saved();
            }
            Event::Restart => self.restart(),
            _ => panic!("{event:?} isn't played under protocol 3"),
        }
    }

    /// What can be seen of the step now.
    pub fn seen(&self) -> Seen {
        let next = self.verb("next", &[]);
        let state = self.whole.host.looped.world.forge.state();
        Look {
            run: &self.whole.host.run,
            issue: &self.issue,
            pr: &self.pr,
            heads: &self.heads,
            told: self.told,
            word_for: self.word_for,
        }
        .seen(&next, &state)
    }

    /// Nothing more is asked for the step: what landed is checked, and the epic's
    /// final review begins.
    pub fn end(self) {
        let turns = self.whole.turns();
        let landed = git(&self.whole.child.own, &["rev-parse", "merged"]);
        let green = DefaultCi {
            status: "success".to_owned(),
            checks: vec![check("test", Conclusion::Success)],
            ..DefaultCi::default()
        };
        let app = names(self.kind).app;
        let commit = format!("{app}@{landed}");
        let mut state = self.whole.host.looped.world.forge.state();
        state.default_ci.insert(commit, [Some(green)].into());
        drop(state);
        assert_eq!(self.whole.host.next(), "wait -");
        self.whole.jobs();
        let asked = format!("default-ci {app} {landed} -");
        let state = self.whole.host.looped.world.forge.state();
        assert!(state.calls.contains(&asked), "{:?}", state.calls);
        drop(state);
        let lines = self.whole.host.call(&[]);
        assert_eq!(self.whole.turns(), turns);
        let begun = |line: &String| line.starts_with("outstanding @cycle-1:");
        assert!(lines.iter().any(begun), "{lines:?}");
        assert!(!lines.iter().any(|line| line.contains("s1")), "{lines:?}");
        let next = self.verb("next", &[]);
        assert!(
            !next
                .iter()
                .any(|line| line.split(' ').any(|word| word == STEP)),
            "{next:?}"
        );
    }

    fn verb(&self, verb_name: &str, rest: &[&str]) -> Vec<String> {
        let run = self.whole.host.dir();
        let words = [&[verb_name, "--run", &run][..], rest].concat();
        let done = verb(&words).unwrap_or_else(|why| panic!("{words:?}: {why}"));
        println!("{words:?}\n{}", done.lines.join("\n"));
        done.lines
    }

    /// The epic holds what the session changed, as after its next action.
    fn saved(&self) {
        self.verb("checkpoint", &[]);
    }

    fn stage(&self) -> Option<Stage> {
        stage(&self.whole.host.run.table().expect("table"), STEP)
    }

    /// Go on with the jobs until the step is at `end`: the last action.
    fn until(&self, end: Stage) -> String {
        for _ in 0..8 {
            let next = self.whole.host.next();
            if self.stage() == Some(end) {
                return next;
            }
            assert_eq!(next, "wait -");
            self.whole.jobs();
        }
        panic!("{:?}", self.whole.host.all_given());
    }

    /// The landing's job, by its own words, up to its end.
    fn land_job(&mut self) {
        let next = self.whole.host.next();
        if self.stage() == Some(Stage::Merged) {
            // The merge that no session read is settled with no landing (#10719).
            assert_eq!(next, format!("judge {STEP}"));
            return;
        }
        assert_eq!(next, "wait -");
        self.whole.jobs();
        let forge = &self.whole.host.looped.world.forge;
        self.closing_words();
        let lifted = format!("lift {}", self.pr);
        if self.word_for.is_none() && forge.state().calls.contains(&lifted) {
            let lifts = Evidence::<Lift>::read(&self.whole.host.run.dir).expect("lifts");
            let lift = lifts.of(&self.pr).expect("the operator's word");
            self.word_for = number_of(&self.heads, &lift.head);
        }
    }

    /// A forge closes the issue that the PR closes, once it is merged.
    fn closing_words(&self) {
        let mut state = self.whole.host.looped.world.forge.state();
        if state.changes[&self.pr].state == ChangeState::Merged {
            let issue = state.issues.get_mut(&self.issue).expect("the issue");
            if issue.open && issue.closer.is_none() {
                issue.open = false;
                issue.closer = Some(Closer::Change(self.pr.clone()));
            }
        }
        drop(state);
    }

    fn lands(&mut self) {
        self.land_job();
        let lines = self.whole.host.call(&[]);
        println!("{}", lines.join("\n"));
        if self.stage() == Some(Stage::Merged) {
            self.told += 1;
        } else if let Some(name) = lines[0].strip_prefix("action judge ") {
            assert!(lines.contains(&format!("line approval {}", self.pr)));
            self.ask();
            let next = self.whole.host.after(&["--done", name]);
            assert_eq!(next, "end operator");
            let left = self.whole.host.run.read("continue.md");
            let dir = self.whole.host.step_dir(STEP).display().to_string();
            assert!(left.contains(&dir), "{left}");
        } else {
            let name = lines[0].strip_prefix("action wake ").expect("a wake");
            if self.lost {
                let host = &self.whole.host;
                let failed = ["--failed", name, "--why", "no such agent"];
                assert_eq!(host.after(&failed), "confirm host");
                assert_eq!(host.after(&["--host", "wakes"]), "start s1.3");
                let next = ("id-2", "s1 own 2");
                assert_eq!(host.started("s1.3", next.0, next.1), "wait -");
                self.whole.owner.set(next);
                self.lost = false;
            } else {
                let (id, described) = self.whole.owner.get();
                self.whole.host.woken(name, id, described);
            }
            let turn = self.whole.turn();
            let id = turn
                .iter()
                .find_map(|line| line.strip_prefix("review request "));
            id.expect("a request").clone_into(&mut self.repair);
            self.asked = self.whole.host.run.clone();
        }
    }

    /// *A missing approval* of the session's brief: a question bound to the PR.
    fn ask(&mut self) {
        let head = self.heads.last().expect("a head").clone();
        let words = [
            "--step", STEP, "--prs", &self.pr, "--heads", &head, "--check",
        ];
        let checked = self.verb("land", &words);
        assert!(checked[0].starts_with("approval "), "{checked:?}");
        let why = format!("{} owes only an approval. Lift it?", self.pr);
        let words = [
            "--kind", "question", "--holds", STEP, "--why", &why, "--lift", &self.pr,
        ];
        let added = self.verb("waiting-add", &words);
        let reference = added[0]
            .strip_prefix("waiting ")
            .and_then(|rest| rest.strip_suffix(" added"));
        self.question = Some(reference.expect("the question").to_owned());
    }

    /// Somebody's change lands, and the forge says that the PR conflicts with it.
    fn target_moves(&mut self) {
        let own = &self.whole.child.own;
        let before = git(own, &["rev-parse", "origin/main"]);
        git(own, &["checkout", "-q", "-B", "theirs", "origin/main"]);
        fs::write(own.join("theirs.md"), "Theirs.\n").expect("file");
        git(own, &["add", "-A"]);
        git(own, &["commit", "-q", "-m", "Theirs"]);
        git(own, &["push", "-q", "origin", "theirs:main"]);
        let head = git(own, &["rev-parse", "HEAD"]);
        git(own, &["checkout", "-q", "keep"]);
        let app = names(self.kind).app;
        let main = format!("{app}:main");
        let mut state = self.whole.host.looped.world.forge.state();
        // The target still holds what the PR was read on.
        let pair = format!("{app}:{before}:{head}");
        state.merge_bases.insert(pair, before);
        let branch = Branch {
            head,
            protected: false,
            default: true,
        };
        state.branches.insert(main, branch);
        drop(state);
        self.conflict = true;
        self.show_status();
    }

    /// The owner merges the target in and pushes.
    fn resolve(&mut self) {
        let own = &self.whole.child.own;
        git(own, &["fetch", "-q", "origin"]);
        git(
            own,
            &["merge", "-q", "--no-ff", "-m", "Merge main", "origin/main"],
        );
        self.whole.child.served();
        self.whole.child.stands(own, &self.pr);
        self.whole.ci(&self.pr, Conclusion::Success);
        let target = git(own, &["rev-parse", "origin/main"]);
        let head = self.whole.child.head();
        let cause = format!("conflict {target}");
        let answer = own.with_file_name("answer.md");
        fs::write(&answer, repaired(&cause, &head)).expect("the answer");
        let words = ReviewFirstArgs {
            run: self.asked.dir.clone(),
            request: Some(self.repair.clone()),
            answer: Some(answer),
            ..self.whole.child.args()
        };
        self.whole.child.first_by(&words, &[]).expect("the repair");
        let checked = format!("heads: {head}\n## {cause}. done: it is\nnew: 0");
        self.whole.child.says("codex", &checked);
        self.whole.confirms();
        self.heads.push(head);
        // The forge's own comparison: the PR changes what it changed before.
        let mut state = self.whole.host.looped.world.forge.state();
        for head in &self.heads {
            state.trees.insert(head.clone(), "the change".to_owned());
        }
        // A forge keeps on a merged PR what its target was.
        let change = state.changes.get_mut(&self.pr).expect("the PR");
        change.base_commit = Some(target);
        drop(state);
        self.due = "round 1 check";
        self.conflict = false;
        self.show_status();
    }

    /// The forge says what stands in the way of the PR's merge.
    fn show_status(&self) {
        let world = &self.whole.host.looped.world;
        let owed = world.forge.state().owed.contains_key(&self.pr);
        if owed && !self.conflict {
            return owe_pr(&world.forge, &self.pr);
        }
        let mut state = world.forge.state();
        state.changes.get_mut(&self.pr).expect("the PR").mergeable = if self.conflict {
            Mergeability::Conflict
        } else {
            Mergeability::Clean
        };
    }

    /// The session breaks off without a word, and the next one reads what it left.
    fn restart(&mut self) {
        self.session += 1;
        // With a question open, the session has ended in order, and the loop asks it.
        let how = match self.question {
            Some(_) => "ask\tblocked\t",
            None => "\tbroken\t",
        };
        self.whole.followed(self.session, how);
    }
}
