//! Plays the events of the landing model (`landing_model.rs`) on larch under
//! protocol 2, as the owner, the session, the operator and the forge, and reads
//! what can be seen after each one.
use super::{
    super::{
        lifts_landing::lifts_landing_tests::{owe_pr, owe_project},
        names,
    },
    harness::Harness,
    landing_model::{Case, Event, Lander, Next, Seen, Stage},
    play::{Counts, Owner, Session},
    served::{advance, default_green, open_pr, serve},
};
use crate::implement_epic_commands::Run;
use larch_core::implement_epic::{
    evidence::Evidence,
    forge::{ChangeState, ChildStatus, Closer, ForgeKind, MergeResult, Mergeability},
    operator_answers::Lift,
    protocol::drives_session,
    table::{StateTable, Step, StepKind, StepState, WaitingKind},
};
use larch_test_support::FakeState;
use std::{fs, io::ErrorKind, mem, path::Path};

/// The step, and the step for the rest of its issue.
pub const STEP: &str = "s1";
const REST: &str = "s1-rest";
/// The file that a conflict is about: both sides add a row to its table.
const FILE: &str = "docs/t.md";
const TABLE: &str = "| name | n |\n| --- | --- |\n| a | 1 |\n";
/// The files of a run that hold its state, which only the session writes.
const STATE: [&str; 5] = [
    "state.tsv",
    "waiting.tsv",
    "found.tsv",
    "moved.tsv",
    "running",
];

/// What the owner says of its last landing.
struct Landed {
    verdict: &'static str,
    landing: String,
    commit: String,
}

pub struct Play<'a> {
    harness: &'a Harness,
    kind: ForgeKind,
    case: Case,
    session: Session<'a>,
    /// The number of the session that is under way.
    number: u32,
    issue: String,
    pr: String,
    /// The PR's heads, the present one last.
    heads: Vec<String>,
    reviewers: String,
    landed: Option<Landed>,
    /// The conflict round that the session reserved for the owner.
    round: Option<String>,
    conflict: bool,
    /// The reference of the open question about the approval.
    question: Option<String>,
    /// How often the session was told of the landing.
    told: usize,
    /// The head that the operator's word for the last override was about.
    word_for: Option<u8>,
    /// The hand-back that is there was recorded.
    recorded: bool,
}

impl<'a> Play<'a> {
    /// A run whose one step has its owner at work and its PR open.
    pub fn start(harness: &'a Harness, kind: ForgeKind, case: Case) -> Self {
        let n = names(kind);
        serve(harness, n.lib);
        advance(harness, n.lib, FILE, TABLE);
        owe_project(&harness.world, kind, n.lib);
        let issue = harness.child(n.lib, 5);
        let mut step = Step::new(STEP, StepKind::Issue, Some(&issue));
        let mut steps = Vec::new();
        if case.lander == Lander::Session {
            // A step that merges after another one is the session's to land.
            let first = harness.child(n.lib, 4);
            let mut done = Step::new("s0", StepKind::Issue, Some(&first));
            done.state = StepState::Done;
            let mut state = harness.world.forge.state();
            let child = state.issues.get_mut(&first).expect("s0's issue");
            child.open = false;
            child.status = Some(ChildStatus::Done);
            drop(state);
            step.merge_after = vec![done.name.clone()];
            steps.push(done);
        }
        steps.push(step);
        harness.plan(steps);
        harness.loop_start(None).expect("loop-start");
        let (run, _) = harness.start_session(1);
        harness.reviewers(Path::new(&run));
        let session = Session { harness, run };
        session.verb("waiting-check", &[]);
        session.verb("continuation-read", &[]);
        session.start_owner(STEP);
        let pr = format!("{}{}25", n.lib, n.change);
        let words = if case.rest { "Part of" } else { "Closes" };
        let (_, head) = open_pr(
            harness,
            &session.run,
            STEP,
            &pr,
            FILE,
            &format!("{TABLE}| c | 3 |\n"),
            &format!("{words} #5.\n\n## What is left\n\nnone\n"),
        );
        Self {
            harness,
            kind,
            case,
            session,
            number: 1,
            issue,
            pr,
            heads: vec![head],
            reviewers: "-".to_owned(),
            landed: None,
            round: None,
            conflict: false,
            question: None,
            told: 0,
            word_for: None,
            recorded: false,
        }
    }

    /// Let `event` happen.
    pub fn play(&mut self, event: Event) {
        let state = (!by_session(event)).then(|| self.state_files());
        match event {
            Event::Agree => self.agree(),
            Event::Conflict => {
                let text = format!("{TABLE}| d | 4 |\n");
                advance(self.harness, names(self.kind).lib, FILE, &text);
                self.conflict = true;
                self.show_status();
            }
            Event::Resolve => self.resolve(),
            Event::OweApproval => {
                owe_pr(&self.harness.world.forge, &self.pr);
                self.show_status();
            }
            Event::Approve => {
                self.harness.world.forge.state().owed.remove(&self.pr);
                self.show_status();
            }
            Event::AnswerLift => {
                self.answer("lift");
                let reference = self.question.take().expect("a question");
                let pr = self.pr.clone();
                self.settle(&reference, &["--lift", &pr]);
            }
            Event::RefuseLift => {
                self.answer("hold");
                let reference = self.question.take().expect("a question");
                self.settle(&reference, &[]);
                self.ask();
            }
            Event::GrantLifts => self.grant(),
            Event::HoldLifts => {
                self.operator("loop-hold", "hold every lift", &[]);
                self.reads_the_hold();
            }
            Event::ForgeRefuses => {
                let refused = MergeResult::Refused("Base branch was modified.".to_owned());
                let mut state = self.harness.world.forge.state();
                state.merges.insert(self.pr.clone(), [refused].into());
            }
            Event::AnswerLost => {
                let mut state = self.harness.world.forge.state();
                state.lost_merges.insert(self.pr.clone());
            }
            Event::MergedByHand => {
                let mut state = self.harness.world.forge.state();
                let change = state.changes.get_mut(&self.pr).expect("the PR");
                change.state = ChangeState::Merged;
                change.merge_commit = Some("c".repeat(40));
                drop(state);
                self.closing_words(&self.pr);
            }
            Event::OwnerLands => self.owner_lands(),
            Event::HandBack => self.hand_back(),
            Event::OwnerEnds => self.owner_ends(),
            Event::Record => self.record(),
            Event::Checkpoint => {
                self.session.checkpoint();
            }
            Event::CheckWaiting => {
                self.session.verb("waiting-check", &[]);
            }
            Event::SessionLands => self.session_lands(),
            Event::LandUnread => panic!("an event of protocol 3"),
            Event::LandAgain => self.land_again(),
            Event::Close => {
                self.session.verb("step", &["close", STEP]);
                self.session.checkpoint();
            }
            Event::LandRest => self.land_rest(),
            Event::Restart => self.restart(),
        }
        if let Some(state) = state {
            self.has_state(&state, &format!("{event:?}"));
        }
    }

    /// The epic at its end: the session ends `done`, and the records hold.
    pub fn end(self) {
        self.session.checkpoint();
        assert_eq!(self.session.next(), ["done"]);
        self.session.end_done(self.number, "The issue landed.\n");
        drop(self.session);
        let ended = self.harness.loop_end().expect("loop-end");
        assert_eq!(ended[0], "done", "{ended:?}");
        self.harness.finish();
    }

    /// What can be seen of the step now.
    pub fn seen(&self) -> Seen {
        let next = self.session.next();
        let state = self.harness.world.forge.state();
        Look {
            run: &Run::open(Path::new(&self.session.run)).expect("run"),
            issue: &self.issue,
            pr: &self.pr,
            heads: &self.heads,
            told: self.told,
            word_for: self.word_for,
        }
        .seen(&next, &state)
    }

    fn state_files(&self) -> [Option<Vec<u8>>; 5] {
        STATE.map(
            |name| match fs::read(Path::new(&self.session.run).join(name)) {
                Ok(bytes) => Some(bytes),
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                Err(error) => panic!("{name}: {error}"),
            },
        )
    }

    /// Fails when `who` changed the session's state since it was `before`.
    fn has_state(&self, before: &[Option<Vec<u8>>; 5], who: &str) {
        assert_eq!(
            &self.state_files(),
            before,
            "{who} is none of the session's, and wrote its state"
        );
    }

    /// The present head of the PR.
    fn head(&self) -> &str {
        self.heads.last().expect("a head")
    }

    /// The model's number of `head`; 0 for one that nobody agreed to.
    fn number_of(&self, head: &str) -> Option<u8> {
        number_of(&self.heads, head)
    }

    const fn owner(&self) -> Owner<'_> {
        Owner {
            session: &self.session,
            step: STEP,
            pr: self.pr.as_str(),
        }
    }

    /// The forge says what stands in the way of the PR's merge.
    fn show_status(&self) {
        let owed = self.harness.world.forge.state().owed.contains_key(&self.pr);
        if self.conflict || !owed {
            let mut state = self.harness.world.forge.state();
            state.changes.get_mut(&self.pr).expect("the PR").mergeable = if self.conflict {
                Mergeability::Conflict
            } else {
                Mergeability::Clean
            };
        } else {
            owe_pr(&self.harness.world.forge, &self.pr);
        }
    }

    /// A forge closes the issue that `pr`, merged, names with a closing word.
    fn closing_words(&self, pr: &str) {
        let mut state = self.harness.world.forge.state();
        let change = &state.changes[pr];
        if change.state != ChangeState::Merged || !change.description.starts_with("Closes ") {
            return;
        }
        let issue = state.issues.get_mut(&self.issue).expect("the issue");
        if issue.open && issue.closer.is_none() {
            issue.open = false;
            issue.closer = Some(Closer::Change(pr.to_owned()));
        }
        drop(state);
    }

    fn agree(&mut self) {
        let owner = self.owner();
        owner.green(self.head());
        self.reviewers = owner.first_review_clean(self.head());
    }

    /// The conflict round of the owner: what `play.rs` does for a step, and the
    /// agreement at the new head.
    fn resolve(&mut self) {
        let round = self.round.take();
        let round = round.unwrap_or_else(|| self.owner().reserve());
        let head = self.owner().conflict_round(&round, self.head());
        self.owner().log(
            "agreed",
            &format!("{head} rounds 1 blocking 0 other 0 capped 0 decided_alone 0"),
        );
        self.heads.push(head);
        self.conflict = false;
        self.landed = None;
        self.show_status();
    }

    fn owner_lands(&mut self) {
        let words = ["--prs", &self.pr, "--heads", self.head()];
        let landed = self.owner().verb("land", &words);
        self.see_word(&landed);
        self.closing_words(&self.pr);
        let landing = landed.last().expect("a last line").clone();
        let verdict = match landing.split(' ').next() {
            Some("merged" | "already-merged") => "merged",
            Some("review-required") => "review-required",
            Some("conflict") => return,
            _ => panic!("{landed:?}"),
        };
        let state = self.harness.world.forge.state();
        let commit = state.changes[&self.pr].merge_commit.clone();
        drop(state);
        if verdict == "merged" {
            self.owner().verb("clean", &["--prs", &self.pr]);
        }
        self.landed = Some(Landed {
            verdict,
            landing,
            commit: commit
                .filter(|_| verdict == "merged")
                .unwrap_or_else(|| "-".to_owned()),
        });
    }

    fn hand_back(&mut self) {
        let landed = self.landed.take().unwrap_or_else(|| Landed {
            verdict: "agreed",
            landing: "-".to_owned(),
            commit: "-".to_owned(),
        });
        let Counts { settled, .. } = Counts::clean(self.reviewers.clone());
        let text = format!(
            "step: {STEP}\nverdict: {}\nmr: {}\nhead: {}\nmerged: {}\nlanding: {}\napprovals: none\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: {}\ncontested: 0\nsettled: {settled}\nrounds: 1\nblocking: 0\nother: 0\ncapped: 0\ndecided_alone: 0\nescalate: none\nfound: none\nnext: -\nleft: {}\n",
            landed.verdict,
            self.pr,
            self.head(),
            landed.commit,
            landed.landing,
            self.reviewers,
            if self.case.rest { "the docs" } else { "none" },
        );
        self.owner().write("handback.md", &text);
        self.recorded = false;
    }

    fn owner_ends(&mut self) {
        let recorded = self.session.record_reply(STEP, "I stopped.\n");
        let successor = format!("successor {STEP} why=stale");
        assert_eq!(recorded.last(), Some(&successor), "{recorded:?}");
        if self.stage() == Some(Stage::Review) {
            self.session.start_review_owner(STEP, "stale");
        } else {
            self.session.start_successor(STEP, "stale");
        }
        self.landed = None;
    }

    fn stage(&self) -> Option<Stage> {
        let run = Run::open(Path::new(&self.session.run)).expect("run");
        stage(&run.table().expect("table"), STEP)
    }

    fn record(&mut self) {
        let recorded = self.session.verb("record", &["--step", STEP]);
        let again = format!("replay {STEP}: ");
        assert_eq!(
            recorded.iter().any(|line| line.starts_with(&again)),
            self.recorded,
            "a hand-back counts once: {recorded:?}"
        );
        self.recorded = true;
        self.follow(&recorded);
        self.session.checkpoint();
    }

    /// The session acts on the lines of `record` and `land-record`.
    fn follow(&mut self, lines: &[String]) {
        for line in lines {
            match line.split(' ').collect::<Vec<_>>().as_slice() {
                ["landed", project, commit] => {
                    self.told += 1;
                    default_green(self.harness, project, commit);
                    let words = ["--project", project, "--commit", commit];
                    let post = self.session.verb("post-merge", &words);
                    assert!(post[0].starts_with("pipeline green success "), "{post:?}");
                    self.session.verb("clean", &["--step", STEP]);
                }
                ["approval", _] => self.ask(),
                ["remainder", "add", new, issue, after, note @ ..] => {
                    self.session.verb(
                        "add",
                        &[
                            "--step",
                            new,
                            "--kind",
                            "issue",
                            "--issue",
                            issue,
                            "--blocked-by",
                            after,
                            "--note",
                            &note.join(" "),
                        ],
                    );
                }
                _ => {}
            }
        }
    }

    /// *Lifts* of the session's brief: a question bound to the PR, while an
    /// approval is all that it owes. A grant settles it at once.
    fn ask(&mut self) {
        let checked = self.session.verb(
            "land",
            &[
                "--step",
                STEP,
                "--prs",
                &self.pr,
                "--heads",
                self.head(),
                "--check",
            ],
        );
        if !checked.iter().any(|line| line.starts_with("approval ")) {
            return;
        }
        let why = format!("{} owes only an approval. Lift it?", self.pr);
        let words = ["--kind", "question", "--holds", STEP, "--why", &why];
        let added = self
            .session
            .verb("waiting-add", &[&words[..], &["--lift", &self.pr]].concat());
        let reference = added[0]
            .strip_prefix("waiting ")
            .and_then(|rest| rest.strip_suffix(" added"))
            .unwrap_or_else(|| panic!("{added:?}"))
            .to_owned();
        if !self.settles(&reference) {
            self.question = Some(reference);
        }
    }

    /// Whether the operator's standing grant settles the question.
    fn settles(&self, reference: &str) -> bool {
        let words = [
            "waiting-settle",
            "--run",
            &self.session.run,
            "--reference",
            reference,
            "--lift",
            &self.pr,
        ];
        self.harness.run(&words).is_ok_and(|done| done.code == 0)
    }

    fn settle(&self, reference: &str, extra: &[&str]) {
        let words = [&["--reference", reference][..], extra].concat();
        self.session.verb("waiting-settle", &words);
    }

    /// The operator answers the question, whose word the loop's driver records.
    fn answer(&self, word: &str) {
        let reference = self.question.as_ref().expect("a question");
        let shown = self.session.verb("waiting-show", &[]).join("\n");
        self.harness
            .operator_answers(&format!("{reference}: {shown}"), word);
        let dir = self.harness.loop_dir().display().to_string();
        self.harness.ok(&[
            "loop-answer",
            "--loop",
            &dir,
            "--reference",
            reference,
            "--answer",
            word,
            "--grant",
            word,
        ]);
    }

    /// The session reads the operator's hold. Until then it stops each merge.
    fn reads_the_hold(&self) {
        let told = self.session.verb("inbox", &[]);
        let word = told.iter().find_map(|line| {
            let (word, rest) = line.strip_prefix("word\t")?.split_once('\t')?;
            rest.starts_with("hold\t").then_some(word)
        });
        let word = word.unwrap_or_else(|| panic!("no hold: {told:?}"));
        self.session.verb("inbox", &["--done", word]);
    }

    /// The operator types `words`, which the loop's driver records by `verb`.
    fn operator(&self, verb: &str, words: &str, extra: &[&str]) {
        self.harness.operator_types(words);
        let dir = self.harness.loop_dir().display().to_string();
        let line = [&[verb, "--loop", &dir, "--words", words][..], extra].concat();
        self.harness.ok(&line);
    }

    fn grant(&mut self) {
        let project = names(self.kind).lib;
        self.operator(
            "loop-grant",
            &format!("lift approvals for {project}"),
            &["--projects", project],
        );
        let reference = self.question.take().expect("a question");
        assert!(self.settles(&reference), "the grant settles {reference}");
    }

    /// The head that the operator's word was about, when the landing used it.
    fn see_word(&mut self, landed: &[String]) {
        if landed.iter().any(|line| line.starts_with("approvals\t")) {
            let lifts = Evidence::<Lift>::read(Path::new(&self.session.run)).expect("lifts");
            let lift = lifts.of(&self.pr).expect("the operator's word");
            self.word_for = self.number_of(&lift.head);
        }
    }

    /// A step whose merge is recorded isn't landed again.
    fn land_again(&self) {
        let words = [
            "land",
            "--run",
            &self.session.run,
            "--step",
            STEP,
            "--prs",
            &self.pr,
            "--heads",
            self.head(),
        ];
        let state = self.state_files();
        let refused = self.harness.run(&words).expect_err("a refusal");
        assert!(refused.contains("the step is merged"), "{refused}");
        self.has_state(&state, "land");
    }

    /// *Landing what no owner landed* of the session's brief.
    fn session_lands(&mut self) {
        let words = ["--step", STEP, "--prs", &self.pr, "--heads", self.head()];
        let state = self.state_files();
        let landed = self.session.verb("land", &words);
        self.has_state(&state, "land");
        self.closing_words(&self.pr);
        self.see_word(&landed);
        let file = self.session.step_dir(STEP).join("land.out");
        fs::write(&file, landed.join("\n") + "\n").expect("the landing's output");
        let file = file.display().to_string();
        let words = ["--step", STEP, "--file", &file];
        let recorded = self.session.verb("land-record", &words);
        self.follow(&recorded);
        self.session.checkpoint();
        if recorded.contains(&format!("owner {STEP} why=conflict")) {
            let round = recorded.iter().find_map(|line| {
                line.strip_prefix(&format!("findings {STEP} findings-"))?
                    .strip_suffix(".md")
            });
            self.round = Some(round.expect("the conflict round").to_owned());
            self.session.start_review_owner(STEP, "conflict");
        }
    }

    /// The step for the rest: its owner's PR closes the issue.
    fn land_rest(&self) {
        let n = names(self.kind);
        self.session.start_owner(REST);
        let state = self.state_files();
        let pr = format!("{}{}26", n.lib, n.change);
        let owner = Owner {
            session: &self.session,
            step: REST,
            pr: &pr,
        };
        let head = owner.implement(&self.issue);
        let reviewers = owner.first_review_clean(&head);
        owner.land(&head, &Counts::clean(reviewers));
        self.has_state(&state, "the owner of the rest");
        self.closing_words(&pr);
        self.session.record_handback(REST);
        self.session.verb("step", &["close", REST]);
        self.session.checkpoint();
    }

    fn restart(&mut self) {
        self.session.end_with(self.number, "next", "a restart");
        let ended = self.harness.loop_end().expect("loop-end");
        assert!(ended[0].starts_with("start\t"), "{ended:?}");
        self.harness.loop_start(None).expect("loop-start");
        self.number += 1;
        let (run, _) = self.harness.start_session(self.number);
        let old = mem::replace(&mut self.session.run, run);
        self.session.verb("recover", &[]);
        self.session.verb("waiting-check", &[]);
        let file = Path::new(&old).join("continue.md").display().to_string();
        self.session.verb("continuation-read", &["--file", &file]);
    }
}

/// Where to look for what can be seen of the step.
pub struct Look<'a> {
    pub run: &'a Run,
    pub issue: &'a str,
    pub pr: &'a str,
    /// The PR's heads, the present one last.
    pub heads: &'a [String],
    pub told: usize,
    pub word_for: Option<u8>,
}

impl Look<'_> {
    /// What the run, its `next` and the forge's `state` show.
    pub fn seen(&self, next: &[String], state: &FakeState) -> Seen {
        let table = self.run.table().expect("table");
        let waiting = self.run.waiting().expect("waiting");
        let issue = &state.issues[self.issue];
        let calls = |call: &str| state.calls.iter().filter(|made| *made == call).count();
        let merge = format!("merge {} ", self.pr);
        let number_of = |head: &str| number_of(self.heads, head);
        let merges: Vec<u8> = state
            .calls
            .iter()
            .filter_map(|made| number_of(made.strip_prefix(&merge)?.split(' ').next()?))
            .collect();
        let overrides = calls(&format!("lift {}", self.pr));
        let (sent, lifted) = if overrides > 0 {
            (Vec::new(), merges)
        } else {
            (merges, Vec::new())
        };
        let step = table.get(STEP).expect("the step");
        let row = |kind| {
            waiting
                .iter()
                .any(|row| row.kind == kind && row.holds.iter().any(|step| step == STEP))
        };
        Seen {
            stage: stage(&table, STEP).expect("the step"),
            issue_open: issue.open,
            reopened: issue
                .comments
                .iter()
                .filter(|comment| comment.body.starts_with("Reopened: "))
                .count(),
            merged: state.changes[self.pr].state == ChangeState::Merged,
            sent,
            lifted,
            overrides,
            word_for: self.word_for,
            head: step.head.first().and_then(|head| number_of(head)),
            told: self.told,
            waits: row(WaitingKind::Approval),
            asked: row(WaitingKind::Question),
            next: actions(next, self.run),
            rest: stage(&table, REST),
            names_rest: table.get(REST).is_some_and(|rest| {
                rest.issue == step.issue && step.note.contains(&format!("in step {REST}"))
            }),
        }
    }
}

/// The model's number of `head` among `heads`; 0 for one that nobody agreed to.
pub fn number_of(heads: &[String], head: &str) -> Option<u8> {
    let at = heads.iter().position(|known| known == head);
    u8::try_from(at.map_or(0, |at| at + 1)).ok()
}

/// Whether `event` is one of the session's, the only ones that may write its
/// state: an owner's end is recorded by the session, and so is the operator's
/// answer.
const fn by_session(event: Event) -> bool {
    !matches!(
        event,
        Event::Agree
            | Event::Conflict
            | Event::Resolve
            | Event::OweApproval
            | Event::Approve
            | Event::HoldLifts
            | Event::ForgeRefuses
            | Event::AnswerLost
            | Event::MergedByHand
            | Event::OwnerLands
            | Event::HandBack
    )
}

/// Every action that `next` has for the two steps.
fn actions(next: &[String], run: &Run) -> Vec<Next> {
    // Under protocol 3 the command itself recovers what an ended session left, and
    // checks a merge.
    let by_itself = drives_session(run.protocol().expect("a protocol"));
    let mut actions: Vec<Next> = next
        .iter()
        .filter_map(|line| match line.as_str() {
            "advance s1" => Some(Next::Review),
            "land s1" => Some(Next::Land),
            "close s1" => Some(Next::Close),
            "start s1-rest issue" => Some(Next::StartRest),
            other => {
                let words: Vec<&str> = other.split_whitespace().collect();
                let told = match words.first() {
                    Some(&"waiting") => true,
                    Some(&("recovering" | "post-merge")) => by_itself,
                    _ => false,
                };
                let acts = !told && matches!(words.get(1), Some(&(STEP | REST)));
                assert!(!acts, "no such action in the model: {next:?}");
                None
            }
        })
        .collect();
    actions.sort_unstable();
    actions
}

pub fn stage(table: &StateTable, name: &str) -> Option<Stage> {
    let step = table.get(name)?;
    Some(match step.state {
        StepState::Todo | StepState::Doing => Stage::Doing,
        StepState::Review => Stage::Review,
        StepState::Agreed => Stage::Agreed,
        StepState::Merged => Stage::Merged,
        StepState::Done => Stage::Done,
        StepState::Dropped => panic!("{name} was dropped"),
    })
}
