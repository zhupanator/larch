//! Event sequences played on the landing model and on larch side by side
//! (#9521): the fixed ones of defects found before, and generated ones, whose
//! seeds are numbers. `docs/implement-epic.md` says how to run more of them.
use super::{
    coverage::spawn_in_test,
    harness::Harness,
    landing_command::Command,
    landing_model::{
        Case, EVENTS, Event, Lander, Model, PHASES, Phase, Seen, wrong, wrong_at_the_end,
    },
    landing_play::Play,
};
use larch_core::implement_epic::forge::ForgeKind;
use proptest::{
    collection::vec,
    option::weighted,
    prelude::{Just, Strategy},
    prop_oneof,
    sample::select,
    strategy::ValueTree,
    test_runner::{
        Config, RngAlgorithm, TestCaseError, TestError, TestRng, TestRunner, basic_result_cache,
    },
};
use std::{any::Any, env, fmt::Write, thread, thread::ScopedJoinHandle};

/// The seeds that each run plays: a few that play every event between them, and
/// each one that ever failed. Add the seed of a failure here.
const SEEDS: [u64; 5] = [784, 2195, 3192, 3360, 5042];
/// Names the seeds of a longer run, as `<first>-<last>`.
const SEEDS_ENV: &str = "LARCH_LANDING_SEEDS";
/// The most events of a sequence, before what is outstanding.
const LONGEST: usize = 8;
/// More steps than any sequence needs to its end.
const STEPS: usize = 40;

const OWNER: Case = Case {
    lander: Lander::Owner,
    rest: false,
};

/// One landing on larch.
trait Played {
    fn play(&mut self, event: Event);
    fn seen(&self) -> Seen;
    fn end(self);
}

impl Played for Play<'_> {
    fn play(&mut self, event: Event) {
        Play::play(self, event);
    }

    fn seen(&self) -> Seen {
        Play::seen(self)
    }

    fn end(self) {
        Play::end(self);
    }
}

impl Played for Command {
    fn play(&mut self, event: Event) {
        Self::play(self, event);
    }

    fn seen(&self) -> Seen {
        Self::seen(self)
    }

    fn end(self) {
        Self::end(self);
    }
}

/// Play `events`, then what is outstanding, on the model and on one forge.
fn play_on(kind: ForgeKind, case: Case, events: &[Event]) {
    if case.lander == Lander::Command {
        return go_through(Command::start(kind), case, events);
    }
    let harness = Harness::new(kind);
    go_through(Play::start(&harness, kind, case), case, events);
}

fn go_through(mut play: impl Played, case: Case, events: &[Event]) {
    let mut model = Model::new(case);
    let mut played = Vec::new();
    let mut events = events.iter().copied();
    while let Some(event) = events.next().or_else(|| model.outstanding()) {
        assert!(model.allows(event), "{event:?} can't follow {played:?}");
        played.push(event);
        assert!(played.len() < STEPS, "no end: {played:?}");
        play.play(event);
        model.apply(event);
        let seen = play.seen();
        assert_eq!(&seen, model.seen(), "larch, then the model: {played:?}");
        assert_eq!(wrong(case, &seen), None, "{played:?}");
    }
    assert_eq!(wrong_at_the_end(case, &play.seen()), None, "{played:?}");
    play.end();
}

/// Why a sequence did not pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failed {
    /// Larch and the model differ, or a command of larch failed.
    Differs,
    /// Git's answers for it are not stored, so nothing can be said of it.
    NotStored,
}

/// [`play_on`] both forges, side by side.
fn play(case: Case, events: &[Event]) -> Result<(), Failed> {
    let ended = thread::scope(|scope| {
        [ForgeKind::GitHub, ForgeKind::GitLab]
            .map(|kind| spawn_in_test(scope, move || play_on(kind, case, events)))
            .map(ScopedJoinHandle::join)
    });
    let failures: Vec<Failed> = ended
        .into_iter()
        .filter_map(Result::err)
        .map(|panic| failure(panic.as_ref()))
        .collect();
    if failures.contains(&Failed::Differs) {
        Err(Failed::Differs)
    } else {
        failures.first().map_or(Ok(()), |failed| Err(*failed))
    }
}

fn failure(panic: &(dyn Any + Send)) -> Failed {
    let words = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied());
    if words.is_some_and(|words| words.contains("no stored answer for `git")) {
        Failed::NotStored
    } else {
        Failed::Differs
    }
}

/// A case and a sequence that can happen. Each draw is an event, left out when
/// the model doesn't allow it there, or else what is outstanding.
fn sequences() -> impl Strategy<Value = (Case, Vec<Event>)> {
    let lander = prop_oneof![2 => Just(Lander::Owner), 1 => Just(Lander::Session)];
    let rest = select(vec![false, true]);
    let drawn = vec(weighted(0.6, select(EVENTS.to_vec())), 1..=4 * LONGEST);
    (lander, rest, drawn).prop_map(|(lander, rest, drawn)| {
        let case = Case { lander, rest };
        let mut model = Model::new(case);
        let mut events = Vec::new();
        for drawn in drawn {
            let next = drawn.or_else(|| model.outstanding());
            if let Some(event) = next.filter(|next| model.allows(*next))
                && events.len() < LONGEST
            {
                model.apply(event);
                events.push(event);
            }
        }
        (case, events)
    })
}

/// The runner of one seed: the same seed draws the same sequence.
fn runner(seed: u64) -> TestRunner {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    let config = Config {
        failure_persistence: None,
        // Events that can't happen are left out, so many a shrunk sequence
        // was played before.
        result_cache: basic_result_cache,
        // Each try plays two runs, a few seconds.
        max_shrink_iters: 60,
        ..Config::default()
    };
    TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, &bytes))
}

/// The sequence as a test to paste into this file.
fn as_test(seed: u64, (case, events): &(Case, Vec<Event>)) -> String {
    let Case { lander, rest } = case;
    let mut text = format!(
        "#[test]\nfn seed_{seed}() {{\n    let case = Case {{\n        lander: Lander::{lander:?},\n        rest: {rest},\n    }};\n    assert_eq!(play(case, &["
    );
    for (at, event) in events.iter().enumerate() {
        let comma = if at == 0 { "" } else { ", " };
        write!(text, "{comma}Event::{event:?}").expect("a string takes it");
    }
    text + "]), Ok(()));\n}\n"
}

/// The seeds to play.
fn seeds() -> Vec<u64> {
    let Ok(given) = env::var(SEEDS_ENV) else {
        return SEEDS.to_vec();
    };
    let range = given.split_once('-').and_then(|(first, last)| {
        let first: u64 = first.parse().ok()?;
        Some(first..=last.parse().ok()?)
    });
    range
        .unwrap_or_else(|| panic!("{SEEDS_ENV} is `<first>-<last>`"))
        .collect()
}

#[cfg(test)]
mod landing_tests {
    use super::{
        Event::{
            Agree, AnswerLift, AnswerLost, Approve, Checkpoint, Close, Conflict, GrantLifts,
            HandBack, HoldLifts, LandAgain, LandRest, LandUnread, OweApproval, OwnerEnds,
            OwnerLands, Record, RefuseLift, Resolve, Restart, SessionLands,
        },
        *,
    };

    #[test]
    fn generated_sequences_land_as_the_model_says() {
        for seed in seeds() {
            let mut runner = runner(seed);
            let sequence = sequences().new_tree(&mut runner).expect("a sequence");
            let played = runner.run_one(sequence, |(case, events)| {
                play(case, &events).map_err(|failed| match failed {
                    Failed::Differs => TestCaseError::fail("larch and the model differ"),
                    Failed::NotStored => TestCaseError::reject("git's answers are not stored"),
                })
            });
            match played {
                Ok(true) => {}
                Ok(false) => panic!(
                    "seed {seed}: git's answers are not stored, see *The landing model* in docs/implement-epic.md"
                ),
                Err(TestError::Fail(_, shrunk)) => panic!(
                    "seed {seed} fails: add it to `SEEDS`. The shortest sequence that fails:\n\n{}",
                    as_test(seed, &shrunk)
                ),
                Err(error) => panic!("seed {seed}: {error}"),
            }
        }
    }

    /// The first session broke off before a checkpoint told the epic of the owner's
    /// start, and the owner has handed over since. The next session starts the review,
    /// and wakes nobody first.
    #[test]
    fn a_start_that_no_checkpoint_holds_is_gone_on_with() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let mut play = Command::unheld(kind);
            for event in [
                Event::HandBack,
                Event::Restart,
                Event::Record,
                Event::Agree,
                Event::SessionLands,
                Event::Close,
            ] {
                play.play(event);
            }
            play.end();
        }
    }

    /// The operator has answered for the approval that a landing owes. Then the PR
    /// conflicts, and its owner is gone. The successor's repair changes nothing of the
    /// step, so its landing goes past the approval by that answer, and nobody asks again.
    #[test]
    fn an_answered_approval_outlives_its_owner() {
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let mut play = Command::start(kind);
            play.loses_its_owner();
            for event in [
                Event::HandBack,
                Event::Record,
                Event::Agree,
                Event::OweApproval,
                Event::SessionLands,
                Event::Restart,
                Event::AnswerLift,
                Event::Conflict,
                Event::SessionLands,
                Event::Resolve,
                Event::HandBack,
                Event::Record,
                Event::Agree,
                Event::SessionLands,
                Event::Close,
            ] {
                play.play(event);
            }
            assert_eq!(play.lifted(), 1);
            play.end();
        }
    }

    #[test]
    fn a_seed_always_gives_the_same_sequence() {
        let draw = |seed| {
            sequences()
                .new_tree(&mut runner(seed))
                .expect("a sequence")
                .current()
        };
        for seed in 0..50 {
            assert_eq!(draw(seed), draw(seed));
        }
        assert_ne!(draw(0), draw(1));
    }

    /// A change of the generator or the model gives each seed another sequence:
    /// choose seeds anew when this fails.
    #[test]
    fn the_seeds_have_every_event_between_them() {
        // Each run ends with a close, drawn or not.
        let mut missing = EVENTS.to_vec();
        missing.retain(|event| *event != Close);
        for seed in SEEDS {
            let (_, events) = sequences()
                .new_tree(&mut runner(seed))
                .expect("a sequence")
                .current();
            missing.retain(|event| !events.contains(event));
        }
        assert_eq!(missing, []);
    }

    #[test]
    fn a_failure_is_printed_as_a_test_to_paste() {
        assert_eq!(
            as_test(7, &(OWNER, vec![Agree, OwnerEnds])),
            "#[test]\nfn seed_7() {\n    let case = Case {\n        lander: Lander::Owner,\n        rest: false,\n    };\n    assert_eq!(play(case, &[Event::Agree, Event::OwnerEnds]), Ok(()));\n}\n"
        );
    }

    /// The rules hold in the model by itself, for many more sequences than larch
    /// can play, and each one comes to its end.
    #[test]
    fn the_model_keeps_its_own_rules() {
        for seed in 0..2_000 {
            let (case, events) = sequences()
                .new_tree(&mut runner(seed))
                .expect("a sequence")
                .current();
            let mut model = Model::new(case);
            let mut played = Vec::new();
            let mut events = events.into_iter();
            while let Some(event) = events.next().or_else(|| model.outstanding()) {
                assert!(model.allows(event), "{case:?} {event:?} after {played:?}");
                model.apply(event);
                played.push(event);
                assert!(played.len() < STEPS, "{case:?} has no end: {played:?}");
                assert_eq!(wrong(case, model.seen()), None, "{case:?} {played:?}");
            }
            let end = wrong_at_the_end(case, model.seen());
            assert_eq!(end, None, "{case:?} {played:?}");
        }
    }

    /// #9270: a checkpoint between the owner's merge and its hand-back opened the
    /// issue again, which the step's own PR had closed.
    #[test]
    fn a_checkpoint_before_the_hand_back_leaves_the_issue_closed() {
        assert_eq!(
            play(OWNER, &[Agree, OwnerLands, Checkpoint, HandBack]),
            Ok(())
        );
    }

    /// #9398: an owner's landing that ended on a missing approval could never be
    /// lifted.
    #[test]
    fn an_approval_that_the_owner_found_missing_can_be_lifted() {
        let events = [Agree, OweApproval, OwnerLands, HandBack, Record, AnswerLift];
        assert_eq!(play(OWNER, &events), Ok(()));
    }

    /// #9399: an owner whose own landing found a conflict could not merge the
    /// target in.
    #[test]
    fn an_owner_resolves_the_conflict_of_its_own_landing() {
        let events = [Agree, Conflict, OwnerLands, Resolve];
        assert_eq!(play(OWNER, &events), Ok(()));
    }

    /// A lift by a grant that the operator holds before the landing is asked for
    /// again, and so is one that was answered in a session that ended.
    #[test]
    fn a_lift_that_is_gone_before_the_landing_is_asked_for_again() {
        let events = [
            Agree,
            OweApproval,
            OwnerLands,
            HandBack,
            Record,
            GrantLifts,
            HoldLifts,
            SessionLands,
            AnswerLift,
            Restart,
            SessionLands,
        ];
        assert_eq!(play(OWNER, &events), Ok(()));
    }

    /// The approval comes while its question is open: a refusal then asks nothing
    /// again, and a new session retires the question.
    #[test]
    fn a_question_ends_with_the_approval() {
        let asked = [Agree, OweApproval, OwnerLands, HandBack, Record, Approve];
        for last in [RefuseLift, Restart] {
            assert_eq!(play(OWNER, &[&asked[..], &[last]].concat()), Ok(()));
        }
    }

    /// The lift was for the head before the conflict, and the landing is at the
    /// one after it.
    #[test]
    fn a_lift_holds_across_a_conflict_that_changes_nothing_of_the_step() {
        let events = [
            Agree,
            OweApproval,
            OwnerLands,
            HandBack,
            Record,
            AnswerLift,
            Conflict,
            SessionLands,
            Resolve,
        ];
        assert_eq!(play(OWNER, &events), Ok(()));
    }

    /// The first part lands, the session restarts, and the step for the rest
    /// closes the issue: two landed steps, one closed issue. Recording and landing
    /// the first part again changes nothing.
    #[test]
    fn a_part_a_restart_and_the_rest_close_the_issue_once() {
        let case = Case {
            rest: true,
            ..OWNER
        };
        let events = [
            Agree, OwnerLands, HandBack, Record, Record, LandAgain, Restart, LandAgain, Close,
            LandRest,
        ];
        assert_eq!(play(case, &events), Ok(()));
    }

    const COMMAND: Case = Case {
        lander: Lander::Command,
        rest: false,
    };

    /// `events`, with a session that ends before each of them and another that goes on.
    fn restarted(events: &[Event]) -> Vec<Event> {
        let each = events.iter().flat_map(|event| [Restart, *event]);
        each.collect()
    }

    /// An ordinary landing.
    const ORDINARY: [Event; 5] = [HandBack, Record, Agree, SessionLands, Close];
    /// The forge's answer to the merge is lost, and the session ends before it has
    /// read what came of it.
    const UNREAD: [Event; 7] = [
        HandBack,
        Record,
        Agree,
        AnswerLost,
        LandUnread,
        SessionLands,
        Close,
    ];
    /// An approval is missing, and the lift that one session was given ends with it.
    const HELD: [Event; 7] = [
        HandBack,
        Record,
        Agree,
        OweApproval,
        SessionLands,
        AnswerLift,
        SessionLands,
    ];
    /// The PR conflicts at its landing, and its owner brings the target in.
    const CONFLICTING: [Event; 11] = [
        HandBack,
        Record,
        Agree,
        Conflict,
        SessionLands,
        Resolve,
        HandBack,
        Record,
        Agree,
        SessionLands,
        Close,
    ];

    /// The landings of protocol 3 (#9576), a restart before each event.
    fn landings() -> [Vec<Event>; 4] {
        let lifted = [
            Restart,
            AnswerLift,
            LandUnread,
            Restart,
            SessionLands,
            Restart,
            Close,
        ];
        [
            restarted(&ORDINARY),
            restarted(&UNREAD),
            [restarted(&HELD), lifted.to_vec()].concat(),
            restarted(&CONFLICTING),
        ]
    }

    /// A session ends in every phase that a landing has.
    #[test]
    fn the_landings_have_a_restart_in_every_phase() {
        let mut missing = PHASES.to_vec();
        for events in landings() {
            let mut model = Model::new(COMMAND);
            for event in &events {
                assert!(model.allows(*event), "{event:?} in {events:?}");
                if *event == Restart {
                    missing.retain(|phase| *phase != model.phase());
                }
                model.apply(*event);
            }
            assert_eq!(model.phase(), Phase::Done, "{events:?}");
        }
        assert_eq!(missing, []);
    }

    /// A landing of [`landings`] on one forge: both in one test take too long.
    fn go_on(kind: ForgeKind, which: usize) {
        play_on(kind, COMMAND, &landings()[which]);
    }

    #[test]
    fn an_ordinary_landing_goes_on_in_each_next_session_on_github() {
        go_on(ForgeKind::GitHub, 0);
    }

    #[test]
    fn an_ordinary_landing_goes_on_in_each_next_session_on_gitlab() {
        go_on(ForgeKind::GitLab, 0);
    }

    #[test]
    fn a_merge_that_no_session_read_goes_on_in_the_next_on_github() {
        go_on(ForgeKind::GitHub, 1);
    }

    #[test]
    fn a_merge_that_no_session_read_goes_on_in_the_next_on_gitlab() {
        go_on(ForgeKind::GitLab, 1);
    }

    #[test]
    fn a_landing_that_owes_an_approval_goes_on_in_each_next_session_on_github() {
        go_on(ForgeKind::GitHub, 2);
    }

    #[test]
    fn a_landing_that_owes_an_approval_goes_on_in_each_next_session_on_gitlab() {
        go_on(ForgeKind::GitLab, 2);
    }

    #[test]
    fn a_landing_with_a_conflict_goes_on_in_each_next_session_on_github() {
        go_on(ForgeKind::GitHub, 3);
    }

    #[test]
    fn a_landing_with_a_conflict_goes_on_in_each_next_session_on_gitlab() {
        go_on(ForgeKind::GitLab, 3);
    }
}
