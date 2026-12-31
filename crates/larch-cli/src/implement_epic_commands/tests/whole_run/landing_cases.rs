//! Event sequences played on the landing model and on larch side by side
//! (#9521): the fixed ones of defects found before, and generated ones, whose
//! seeds are numbers. `docs/implement-epic.md` says how to run more of them.
use super::{
    coverage::spawn_in_test,
    harness::Harness,
    landing_model::{
        Case, EVENTS,
        Event::{
            self, Agree, AnswerLift, Checkpoint, Close, Conflict, GrantLifts, HandBack, HoldLifts,
            LandRest, OweApproval, OwnerLands, Record, Resolve, Restart, SessionLands,
        },
        Lander, Model, wrong, wrong_at_the_end,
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
use std::{env, fmt::Write, thread, thread::ScopedJoinHandle};

/// The seeds that each run plays: a few that play every event between them, and
/// each one that ever failed. Add the seed of a failure here.
const SEEDS: [u64; 4] = [1294, 1482, 2039, 2287];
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

/// Play `events`, then what is outstanding, on the model and on one forge.
fn play_on(kind: ForgeKind, case: Case, events: &[Event]) {
    let harness = Harness::new(kind);
    let mut play = Play::start(&harness, kind, case);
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

/// [`play_on`] both forges, side by side. Whether both passed.
fn passes(case: Case, events: &[Event]) -> bool {
    thread::scope(|scope| {
        [ForgeKind::GitHub, ForgeKind::GitLab]
            .map(|kind| spawn_in_test(scope, move || play_on(kind, case, events)))
            .map(ScopedJoinHandle::join)
            .iter()
            .all(Result::is_ok)
    })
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
        "#[test]\nfn seed_{seed}() {{\n    let case = Case {{\n        lander: Lander::{lander:?},\n        rest: {rest},\n    }};\n    assert!(passes(case, &["
    );
    for (at, event) in events.iter().enumerate() {
        let comma = if at == 0 { "" } else { ", " };
        write!(text, "{comma}{event:?}").expect("a string takes it");
    }
    text + "]));\n}\n"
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

#[test]
fn generated_sequences_land_as_the_model_says() {
    for seed in seeds() {
        let mut runner = runner(seed);
        let sequence = sequences().new_tree(&mut runner).expect("a sequence");
        let played = runner.run_one(sequence, |(case, events)| {
            if passes(case, &events) {
                Ok(())
            } else {
                Err(TestCaseError::fail("larch and the model differ"))
            }
        });
        match played {
            Ok(_) => {}
            Err(TestError::Fail(_, shrunk)) => panic!(
                "seed {seed} fails: add it to `SEEDS`. The shortest sequence that fails:\n\n{}",
                as_test(seed, &shrunk)
            ),
            Err(error) => panic!("seed {seed}: {error}"),
        }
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
    let mut missing = EVENTS.to_vec();
    for seed in SEEDS {
        let (_, events) = sequences()
            .new_tree(&mut runner(seed))
            .expect("a sequence")
            .current();
        missing.retain(|event| !events.contains(event));
    }
    assert_eq!(missing, []);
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
    assert!(passes(OWNER, &[Agree, OwnerLands, Checkpoint, HandBack]));
}

/// #9398: an owner's landing that ended on a missing approval could never be
/// lifted.
#[test]
fn an_approval_that_the_owner_found_missing_can_be_lifted() {
    let events = [Agree, OweApproval, OwnerLands, HandBack, Record, AnswerLift];
    assert!(passes(OWNER, &events));
}

/// #9399: an owner whose own landing found a conflict could not merge the
/// target in.
#[test]
fn an_owner_resolves_the_conflict_of_its_own_landing() {
    let events = [Agree, Conflict, OwnerLands, Resolve];
    assert!(passes(OWNER, &events));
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
    assert!(passes(OWNER, &events));
}

/// The first part lands, the session restarts, and the step for the rest
/// closes the issue: two landed steps, one closed issue.
#[test]
fn a_part_a_restart_and_the_rest_close_the_issue_once() {
    let case = Case {
        rest: true,
        ..OWNER
    };
    let events = [
        Agree, OwnerLands, HandBack, Record, Restart, Close, LandRest,
    ];
    assert!(passes(case, &events));
}
