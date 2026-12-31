//! The landing model of #9521 for the evidence of protocol 3 (#9557): what may
//! land after each event since the first review, in the model's own words. It
//! calls nothing of larch. The test plays the same events on the gate and the
//! landing, on both fake forges, and compares the two after each one.
//!
//! A step has one PR, reviewed without a finding in round 1. After that:
//!
//! | Who | May | What it opens |
//! |---|---|---|
//! | CI | fail at the PR's head, or pass | a repair of that failure |
//! | owner | push, take a push back, bring the target in | nothing by itself |
//! | owner | say that the last push repairs a failed job | the check of a round, or after round 3 a last repair |
//! | reviewer | check the repair | the head that it read |
//! | command | put on record what the review left | the landing, with the rest |
use Event::{Answer, BringUp, Check, Green, Publish, Push, Red, TakeBack};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    /// CI fails at the PR's head, and larch reads it.
    Red,
    /// CI passes there when it runs again.
    Green,
    /// The owner pushes a change.
    Push,
    /// The owner pushes the change that the evidence accounts for, again.
    TakeBack,
    /// The same change goes on a newer commit of the target.
    BringUp,
    /// The owner calls the last push the repair of a failed job.
    Answer,
    /// The reviewer finds the repair done.
    Check,
    /// What the review left goes on record.
    Publish,
}

pub const EVENTS: [Event; 8] = [Red, Green, Push, TakeBack, BringUp, Answer, Check, Publish];

/// What stands in the way of a landing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Block {
    /// The check of this round is due.
    Unchecked(u8),
    /// What the review left isn't on record as it is now.
    Unpublished,
    /// The owner called something the repair of a job that never failed there.
    Invented,
    /// A change that nothing accounts for, and what may become of it: the check
    /// of a round, a last repair, or only to be taken back.
    Stray(Permitted),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Permitted {
    Check(u8),
    LastRepair,
    TakeBack,
}

#[derive(Debug)]
pub struct Model {
    /// The number of rounds that ended.
    round: u8,
    /// The change that the evidence accounts for, the PR's, and the newest.
    accounted: u32,
    change: u32,
    newest: u32,
    /// The changes at which CI failed.
    failed: Vec<u32>,
    /// The change was answered for, and its check is due.
    due: bool,
    /// How many last repairs there are, and whether one had no failure.
    last: u32,
    invented: bool,
    published: Option<(u8, u32)>,
    green: bool,
}

impl Model {
    pub const fn new() -> Self {
        Self {
            round: 1,
            accounted: 0,
            change: 0,
            newest: 0,
            failed: Vec::new(),
            due: false,
            last: 0,
            invented: false,
            published: None,
            green: true,
        }
    }

    pub const fn allows(&self, event: Event) -> bool {
        match event {
            Push | BringUp | Red => true,
            Green => !self.green,
            TakeBack => self.change != self.accounted,
            Answer => !self.due && self.change != self.accounted,
            Check => self.due,
            // Its command posts only where the review left the PR.
            Publish => !self.due && self.change == self.accounted,
        }
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Red => {
                self.green = false;
                self.failed.push(self.change);
            }
            // CI passes on each new head until it is seen to fail.
            Green | BringUp => self.green = true,
            Push => {
                self.newest += 1;
                self.change = self.newest;
                self.green = true;
            }
            TakeBack => {
                self.change = self.accounted;
                self.green = true;
            }
            Answer => {
                let seen = self.failed.contains(&self.accounted);
                self.accounted = self.change;
                if self.round < 3 {
                    self.due = true;
                } else {
                    self.last += 1;
                    self.invented |= !seen;
                }
            }
            Check => {
                self.due = false;
                self.round += 1;
            }
            Publish => self.published = Some((self.round, self.last)),
        }
    }

    /// Why the PR can't land whatever CI says; `None` when it can.
    pub fn block(&self) -> Option<Block> {
        if self.due {
            Some(Block::Unchecked(self.round + 1))
        } else if self.published != Some((self.round, self.last)) {
            Some(Block::Unpublished)
        } else if self.invented {
            Some(Block::Invented)
        } else if self.change != self.accounted {
            Some(Block::Stray(if !self.failed.contains(&self.accounted) {
                Permitted::TakeBack
            } else if self.round < 3 {
                Permitted::Check(self.round + 1)
            } else {
                Permitted::LastRepair
            }))
        } else {
            None
        }
    }

    pub const fn green(&self) -> bool {
        self.green
    }
}

#[cfg(test)]
mod evidence_model_tests {
    use super::{
        super::evidence_gate::evidence_gate_tests::Reviewed, Block, EVENTS, Event, Model, Permitted,
    };
    use larch_core::{
        implement_epic::{ci::Conclusion, forge::ForgeKind, table::StepState},
        review_engine::left::Cause,
    };
    use proptest::{
        collection::vec,
        sample::select,
        strategy::{Strategy as _, ValueTree as _},
        test_runner::TestRunner,
    };
    use std::{fmt::Write as _, iter};

    /// The events played on larch: the PR's heads are letters, each with the
    /// change of the model's number.
    struct Play {
        step: Reviewed,
        head: char,
        next: u32,
        reds: u32,
        /// The pushes answered in this round.
        answers: usize,
    }

    impl Play {
        fn new(kind: ForgeKind) -> Self {
            let step = Reviewed::new(kind);
            step.commit('a', "src/0.rs");
            Self {
                step,
                head: 'a',
                next: u32::from('g'),
                reds: 0,
                answers: 0,
            }
        }

        fn goes_to(&mut self, change: u32) {
            self.head = char::from_u32(self.next).expect("a letter");
            self.next += 1;
            self.step.commit(self.head, &format!("src/{change}.rs"));
            self.step.moved(self.head);
        }

        fn play(&mut self, event: Event, after: &Model) {
            match event {
                Event::Red => {
                    self.reds += 1;
                    self.step.ci(self.head, Conclusion::Failure);
                    self.step.red(self.reds, self.head);
                }
                Event::Green => self.step.ci(self.head, Conclusion::Success),
                Event::Push | Event::TakeBack | Event::BringUp => self.goes_to(after.change),
                Event::Answer => {
                    self.answers += 1;
                    let job = Cause::Job("test".to_owned());
                    self.step.repair(self.answers, self.head, job);
                }
                Event::Check => {
                    self.answers = 0;
                    self.step.checked();
                }
                Event::Publish => self.step.publish(),
            }
        }

        /// The gate says of the PR what the model does.
        fn agrees(&self, model: &Model, played: &[Event]) {
            let outcome = self.step.gate(self.head).expect("judged");
            let line = &outcome.lines[0];
            let part = match model.block() {
                None => {
                    assert_eq!(outcome.code, 0, "{line} {played:?}");
                    return;
                }
                Some(Block::Unchecked(round)) => format!("the check of round {round} is due"),
                Some(Block::Unpublished) => "what the review left isn't on record".to_owned(),
                Some(Block::Invented) => "larch has no record of job test".to_owned(),
                Some(Block::Stray(permitted)) => {
                    let mut part = format!("src/{}.rs; ", model.change);
                    match permitted {
                        Permitted::Check(_) => part += "if it repairs the red CI (test)",
                        Permitted::LastRepair => part += "no round is left",
                        Permitted::TakeBack => part += "larch has no failed job",
                    }
                    if let Permitted::Check(round) = permitted {
                        let own = format!("round {round} checks it");
                        assert!(line.contains(&own), "{own}: {line} {played:?}");
                    }
                    part
                }
            };
            assert_eq!(outcome.code, 4, "{line} {played:?}");
            assert!(line.contains(&part), "{part}: {line} {played:?}");
        }

        /// The landing ends as the model says.
        fn lands(&self, model: &Model, played: &[Event]) {
            self.step.state(StepState::Agreed);
            let line = self.step.land();
            let start = match (model.block(), model.green()) {
                (Some(_), _) => "blocked no review of ",
                (None, false) => "red ",
                (None, true) => "merged s1",
            };
            assert!(line.starts_with(start), "{start}: {line} {played:?}");
        }
    }

    /// Drawn sequences, a third of them from each round on.
    #[test]
    fn the_gate_opens_as_the_model_says() {
        let round = [Event::Red, Event::Push, Event::Answer, Event::Check];
        let mut runner = TestRunner::deterministic();
        let drawn = vec(select(EVENTS.to_vec()), 1..=9);
        let mut states = String::new();
        for at in 0..120 {
            let events = drawn.new_tree(&mut runner).expect("a sequence").current();
            let kind = [ForgeKind::GitHub, ForgeKind::GitLab][at % 2];
            let mut model = Model::new();
            let mut play = Play::new(kind);
            let mut played = Vec::new();
            let start = round.repeat(at % 3).into_iter();
            // Half of them go on from an agreement that is on record.
            let agreed = iter::repeat_n(Event::Publish, at / 6 % 2);
            for event in start.chain(agreed).chain(events) {
                if model.allows(event) {
                    model.apply(event);
                    played.push(event);
                    play.play(event, &model);
                    play.agrees(&model, &played);
                    let _ = write!(states, "{:?} {} ", model.block(), model.green());
                }
            }
            play.lands(&model, &played);
        }
        // The sequences come to every state there is.
        for state in [
            "Unchecked(2)",
            "Unchecked(3)",
            "Unpublished",
            "Invented",
            "Check(2)",
            "Check(3)",
            "LastRepair",
            "TakeBack",
            "None true",
            "None false",
        ] {
            assert!(states.contains(state), "{state} never comes");
        }
    }
}
