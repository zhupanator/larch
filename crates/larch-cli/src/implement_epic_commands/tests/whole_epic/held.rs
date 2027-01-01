//! Whole epics of protocol 3 with a hold that comes while a step lands (#10708).
#[cfg(test)]
mod held_tests {
    use super::super::super::{
        lifts_landing::lifts_landing_tests::{By, at_call, owe_pr, owe_project},
        names,
    };
    use super::super::whole_epic_tests::{Plot, Whole};
    use crate::implement_epic_commands::{
        Run, WaitingAddArgs, WaitingSettleArgs,
        binding::Pace,
        granting::give,
        looping::record_answer,
        origins::add_word,
        steps::{waiting_add, waiting_settle},
        waitlist::ask_once,
    };
    use larch_core::implement_epic::{forge::ForgeKind, origins::HOLD};
    use std::path::Path;

    /// An epic of one step, where `hold` comes while the landing `job` waits for CI. It
    /// stops at the inbox, and at what a landing asks of the session.
    fn held_at(kind: ForgeKind, job: &'static str, hold: fn(&Run, &Path)) -> Whole {
        let steps = [("s1", names(kind).app, "")];
        let whole = Whole::new(kind, &steps, Plot::default());
        let looped = whole.host.looped.clone();
        let dir = whole.host.run.dir.clone();
        *whole.halts.borrow_mut() = Box::new(move |it| {
            if it == job {
                let (run, of) = (Run { dir: dir.clone() }, looped.dir());
                let hold = move || hold(&run, &of);
                // The first read of the PR comes before the project's lock.
                at_call(&looped.world.forge, "read_change", 1, Box::new(hold));
            }
            it == "action judge inbox" || it.starts_with("action judge s1:land-")
        });
        whole
    }

    fn landings(whole: &Whole) -> usize {
        let jobs = whole.jobs.borrow();
        jobs.iter().filter(|(_, it)| it.contains(":land-")).count()
    }

    fn is_landed(whole: &Whole) -> bool {
        let plot = whole.plot.lock().expect("the plot");
        plot.calls.contains(&"land s1".to_owned())
    }

    /// Nothing merges before the session has decided the question, then the step lands by
    /// itself. The ended landing asks nothing of the session.
    fn a_question_during_a_landing(kind: ForgeKind) {
        let whole = held_at(kind, "s1:land-1", |run, _| {
            ask_once(run, &["s1".to_owned()], "Which?").expect("asked");
        });
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        assert_eq!(landings(&whole), 2);
        let acts = whole.acts.borrow().clone();
        let judged = acts.iter().filter(|it| it.starts_with("judge s1:"));
        assert_eq!(judged.count(), 0, "{acts:?}");
        assert!(acts.iter().any(|it| it.starts_with("judge question:")));
        whole.finishes();
    }

    /// Nothing merges, and no landing starts, until the session has read the hold.
    fn the_operators_hold_during_a_landing(kind: ForgeKind) {
        let whole = held_at(kind, "s1:land-1", holds_all);
        stops_until_read(&whole, 1, "w1");
        whole.finishes();
    }

    /// The word that `loop-hold` keeps of a hold for the running session.
    fn holds_all(_: &Run, dir: &Path) {
        add_word(dir, HOLD, "u1", "Wait.").expect("a word");
    }

    fn is_read(whole: &Whole, word: &str) {
        let form = "inbox --handle <handle> --done <ids>";
        whole.by_the_text(form, &[("<ids>", word)]);
    }

    /// The hold `word` stops the landing number `nth`, and the next one merges.
    fn stops_until_read(whole: &Whole, nth: usize, word: &str) {
        for _ in 0..2 {
            let lines = whole.goes();
            assert_eq!(lines[0], "action judge inbox", "{lines:?}");
            let told = lines.iter().any(|it| it.contains(word));
            assert!(told && !is_landed(whole), "{lines:?}");
            assert_eq!(landings(whole), nth);
        }
        is_read(whole, word);
        let lines = whole.goes();
        assert_eq!(lines[0], "action end phase-done", "{lines:?}");
        assert!(is_landed(whole));
        assert_eq!(landings(whole), nth + 1);
    }

    /// The same of a landing that lifts the approval its PR owes, `by` the operator's
    /// answer or standing grant.
    fn the_hold_during_a_lift(kind: ForgeKind, by: By) {
        let whole = held_at(kind, "s1:land-2", holds_all);
        let (app, looped) = (names(kind).app, whole.host.looped.clone());
        let world = &looped.world;
        let pr = format!("{app}{}50", names(kind).change);
        owe_project(world, kind, app);
        let (forge, of) = (world.forge.clone(), pr.clone());
        let mut then = whole.halts.replace(Box::new(|_| false));
        *whole.halts.borrow_mut() = Box::new(move |it| {
            if it == "s1:land-1" {
                owe_pr(&forge, &of);
            }
            then(it)
        });
        let lines = whole.goes();
        assert_eq!(lines[0], "action judge s1:land-1", "{lines:?}");

        let run = whole.host.run.dir.clone();
        waiting_add(&WaitingAddArgs {
            wall: None,
            run: run.clone(),
            kind: "question".to_owned(),
            reference: "q1".to_owned(),
            holds: "s1".to_owned(),
            why: "Lift it?".to_owned(),
            lift: Some(pr.clone()),
        })
        .expect("asked");
        if by == By::Answer {
            let lift = Some("lift");
            record_answer(&looped.dir(), "q1", "lift", lift, &Pace::fake(0)).expect("answered");
        } else {
            let words = format!("lift approvals for {app}");
            give(&looped.dir(), app, &words, &Pace::fake(0)).expect("granted");
            is_read(&whole, "w1");
        }
        waiting_settle(&WaitingSettleArgs {
            run,
            reference: "q1".to_owned(),
            answer: None,
            lift: Some(pr.clone()),
            withdrawn: None,
        })
        .expect("settled");
        let words = ["--done", "s1:land-1"];
        let lines = whole.goes_on(whole.host.call(&words));
        assert_eq!(lines[0], "action judge inbox", "{lines:?}");
        let hold = if by == By::Grant { "w2" } else { "w1" };
        stops_until_read(&whole, 2, hold);
        let calls = world.forge.state().calls.clone();
        assert!(calls.contains(&format!("lift {pr}")), "{calls:?}");
        whole.closes();
    }

    #[test]
    fn the_operators_hold_stops_a_lift_on_github() {
        the_hold_during_a_lift(ForgeKind::GitHub, By::Answer);
        the_hold_during_a_lift(ForgeKind::GitHub, By::Grant);
    }

    #[test]
    fn the_operators_hold_stops_a_lift_on_gitlab() {
        the_hold_during_a_lift(ForgeKind::GitLab, By::Answer);
        the_hold_during_a_lift(ForgeKind::GitLab, By::Grant);
    }

    #[test]
    fn a_question_during_a_landing_stops_it_on_github() {
        a_question_during_a_landing(ForgeKind::GitHub);
    }

    #[test]
    fn a_question_during_a_landing_stops_it_on_gitlab() {
        a_question_during_a_landing(ForgeKind::GitLab);
    }

    #[test]
    fn the_operators_hold_stops_a_landing_on_github() {
        the_operators_hold_during_a_landing(ForgeKind::GitHub);
    }

    #[test]
    fn the_operators_hold_stops_a_landing_on_gitlab() {
        the_operators_hold_during_a_landing(ForgeKind::GitLab);
    }
}
