#[cfg(test)]
mod review_engine_conversation_tests {
    use super::super::{
        call::{CallId, Duty},
        conversation::{
            Began, Call, Charge, Conversation, ConversationId, End, Launch, Launched, Next, Ran,
            Reply, RunsOn, Silence, Spent, State, Terms,
        },
        panel::Setup,
        record::{read, write},
        subject::{Assignment, Party, Place, Unit},
    };
    use crate::{
        VendorProgram,
        implement_epic::cost::prices::{Billing, Rate},
        reviewer_panel::PanelUsage,
    };

    /// Who launches in these tests, when and at which price.
    const TERMS: Terms<'static> = Terms {
        session: "s-1",
        run: "run-1",
        at: "2026-01-01T00:00:00Z",
        rate: Rate {
            input: 1,
            output: 1,
            cache_read: 1,
            write_5m: 1,
            write_1h: 1,
            long: None,
        },
    };

    /// What came back of `id` in `session`.
    fn reply(id: &CallId, session: Option<&str>, spent: &Spent) -> Reply {
        Reply {
            of: Launched {
                call: id.clone(),
                launch: 1,
            },
            ran: Ran::Answered,
            answer: String::new(),
            session: session.map(str::to_owned),
            spent: spent.clone(),
            ended: "2026-01-01T00:01:00Z".to_owned(),
        }
    }

    fn call(round: u8, duty: Duty, attempt: u32) -> CallId {
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: Unit::Child {
                    step: "7b".to_owned(),
                },
                round,
            },
            reviewer: party("child-generic"),
            stands_for: None,
            assignment: Assignment::new("whole").expect("assignment"),
            duty,
            part: 1,
            attempt,
        }
    }

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn stand_in(call: &CallId) -> CallId {
        CallId {
            reviewer: party("child-proposer"),
            stands_for: Some(call.reviewer.clone()),
            ..call.clone()
        }
    }

    fn on(account: &str, model: &str) -> RunsOn {
        RunsOn {
            setup: Setup {
                cli: VendorProgram::Codex,
                model: model.to_owned(),
                effort: Some("high".to_owned()),
            },
            account: account.to_owned(),
            billing: Billing::Metered,
        }
    }

    fn usage(input: u64) -> PanelUsage {
        PanelUsage {
            input,
            ..PanelUsage::default()
        }
    }

    /// A whole report of a thread's first call, or of a resumed one's total.
    fn spent(thread: &str, tokens: u64, resumed: bool) -> Spent {
        Spent {
            usage: usage(tokens),
            whole: true,
            thread: Some(thread.to_owned()),
            total: resumed.then(|| usage(tokens)),
        }
    }

    /// The conversation of [`searched`] that `text` holds.
    fn reads(text: &str) -> Conversation {
        let id = ConversationId::of(&call(1, Duty::Search, 1));
        let kept = read("conversation.json", Some(text), &id);
        kept.expect("read").expect("one")
    }

    fn launch(conversation: &mut Conversation, id: &CallId, on: &RunsOn) -> Launch {
        let next = conversation.plan(id, on).expect("a plan");
        let Next::Launch(launch) = next else {
            panic!("{next:?}");
        };
        launch
    }

    /// Plan, launch and end one call.
    fn made(conversation: &mut Conversation, id: &CallId, end: End, session: &str, spent: &Spent) {
        launch(conversation, id, &on("a", "m"));
        conversation.start(id, TERMS).expect("started");
        conversation
            .end(id, end, Some(&reply(id, Some(session), spent)))
            .expect("ended");
    }

    /// A conversation whose search answered in session `s1` for 100 tokens.
    fn searched() -> Conversation {
        let search = call(1, Duty::Search, 1);
        let mut conversation = Conversation::new(&search);
        let first = spent("s1", 100, false);
        made(&mut conversation, &search, End::Answered, "s1", &first);
        conversation
    }

    fn failed() -> End {
        End::Failed {
            why: "it timed out".to_owned(),
        }
    }

    fn charge(conversation: &Conversation, id: &CallId) -> Charge {
        let call = conversation.calls.iter().find(|call| call.id == *id);
        let last = call.and_then(|call| call.executions.last());
        last.expect("a launch").charge
    }

    /// What all its launches used, and how many of them have used more, or an
    /// unknown amount.
    fn used(conversation: &Conversation) -> (PanelUsage, usize) {
        let mut used = PanelUsage::default();
        let mut open = 0;
        for one in conversation.calls.iter().flat_map(|call| &call.executions) {
            match one.charge {
                Charge::Known(usage) => used.add(usage),
                Charge::AtLeast(usage) => {
                    used.add(usage);
                    open += 1;
                }
                Charge::Unknown => open += 1,
            }
        }
        (used, open)
    }

    #[test]
    fn a_check_goes_on_in_the_conversation_of_the_search() {
        let mut conversation = searched();
        let check = call(2, Duty::Check, 1);
        let chosen = launch(&mut conversation, &check, &on("a", "m"));
        assert_eq!(chosen.resume.as_deref(), Some("s1"));
        assert_eq!(chosen.began, Began::First);
        assert_eq!(conversation.generations.len(), 1);
    }

    /// Each reason for a new session, on record.
    #[test]
    fn a_new_session_has_its_reason() {
        let check = call(2, Duty::Check, 1);
        for (id, on, began) in [
            (check.clone(), on("b", "m"), Began::OtherAccount),
            (check.clone(), on("a", "n"), Began::OtherSetup),
            (stand_in(&check), on("a", "m"), Began::StandIn),
        ] {
            let mut conversation = searched();
            let chosen = launch(&mut conversation, &id, &on);
            assert_eq!((chosen.resume, chosen.began), (None, began));
            let text = write(&conversation).expect("written");
            let read = read("conversation", Some(&text), &ConversationId::of(&check));
            assert_eq!(read, Ok(Some(conversation)));
        }
        let mut conversation = searched();
        let lost = End::SessionLost {
            why: "no such session".to_owned(),
        };
        let nothing = Spent {
            whole: true,
            ..Spent::default()
        };
        made(&mut conversation, &check, lost, "s1", &nothing);
        let again = launch(&mut conversation, &call(2, Duty::Check, 2), &on("a", "m"));
        assert_eq!((again.resume, again.began), (None, Began::Lost));
        assert_eq!(
            conversation.generations[0].lost.as_deref(),
            Some("no such session")
        );
    }

    /// The reviewer goes on where it was once its stand-in is no more needed.
    #[test]
    fn a_reviewer_that_returns_continues_its_own_session() {
        let mut conversation = searched();
        let check = call(2, Duty::Check, 1);
        let other = spent("s2", 10, false);
        made(
            &mut conversation,
            &stand_in(&check),
            End::Answered,
            "s2",
            &other,
        );
        let next = launch(&mut conversation, &call(3, Duty::Check, 1), &on("a", "m"));
        assert_eq!(next.resume.as_deref(), Some("s1"));
    }

    /// A stop at each point: the choice stays, and nothing that was answered
    /// or may have run is launched again.
    #[test]
    fn a_successor_uses_the_choice_on_record() {
        let mut conversation = searched();
        let check = call(2, Duty::Check, 1);
        let chosen = launch(&mut conversation, &check, &on("a", "m"));
        assert_eq!(
            launch(&mut conversation, &check, &on("b", "n")),
            chosen,
            "planned before the stop"
        );
        assert_eq!(conversation.calls.len(), 2);
        let launched = conversation.start(&check, TERMS).expect("started");
        // Its own call and a stand-in's are both told of the one that may run.
        for id in [&check, &stand_in(&check)] {
            let next = conversation.plan(id, &on("a", "m"));
            assert_eq!(next, Ok(Next::Uncertain(launched.clone())));
        }
        assert!(conversation.start(&check, TERMS).is_err());
        let total = spent("s1", 130, true);
        for _ in 0..2 {
            conversation
                .end(
                    &check,
                    End::Answered,
                    Some(&reply(&check, Some("s1"), &total)),
                )
                .expect("counted once");
        }
        assert_eq!(charge(&conversation, &check), Charge::Known(usage(30)));
        assert_eq!(used(&conversation), (usage(130), 0));
        for id in [&check, &call(2, Duty::Check, 2), &stand_in(&check)] {
            let next = conversation.plan(id, &on("a", "m"));
            assert_eq!(next, Ok(Next::Answered(launched.clone())));
        }
    }

    /// #10722: a second call only corrects where it goes on in the session that gave
    /// the refused answer.
    #[test]
    fn a_refused_answer_is_corrected_in_its_own_session() {
        let refused = || End::Refused {
            why: "no heads".to_owned(),
            of: None,
        };
        let second = call(2, Duty::Check, 2);
        for (end, on, why) in [
            (refused(), on("a", "m"), Some("no heads")),
            (refused(), on("b", "m"), None),
            (failed(), on("a", "m"), None),
        ] {
            let mut conversation = searched();
            let used = spent("s1", 130, true);
            let first = call(2, Duty::Check, 1);
            made(&mut conversation, &first, end, "s1", &used);
            launch(&mut conversation, &second, &on);
            assert_eq!(conversation.corrects(&second), why);
            assert_eq!(conversation.corrects(&first), None);
        }
    }

    /// #10657: one more set of attempts begins in a new session, and is told every reason
    /// for which an answer to that work was refused. A record of an earlier larch says of
    /// a refusal what it says of an outage: its wait goes on.
    #[test]
    fn new_attempts_are_told_of_every_refusal() {
        let mut conversation = searched();
        let check = |attempt| call(2, Duty::Check, attempt);
        let refused = |why: &str| End::Refused {
            why: why.to_owned(),
            of: None,
        };
        let used = spent("s1", 100, true);
        made(
            &mut conversation,
            &check(1),
            refused("no heads"),
            "s1",
            &used,
        );
        assert_eq!(
            conversation.refused_before(&check(2)).as_deref(),
            Some("no heads")
        );
        made(&mut conversation, &check(2), refused("no end"), "s1", &used);
        conversation
            .miss(&check(1), (Silence::Out, "no end"))
            .expect("missed");
        let old = write(&conversation).expect("written");
        assert!(!old.contains("\"once\""), "{old}");
        let mut old: Conversation = reads(&old);
        assert_eq!(old.outages().len(), 1);
        assert!(!old.ask_again(|_| true) && old.given_up().is_empty());

        conversation
            .miss(&check(1), (Silence::Refused, "no end"))
            .expect("missed");
        assert_eq!(conversation.outages(), Vec::<&_>::new());
        assert!(!conversation.ask_again(|_| false), "it holds nothing");
        assert!(conversation.ask_again(|_| true));
        assert!(!conversation.ask_again(|_| true), "once");
        assert_eq!(conversation.limit(&check(1), 2), 4);
        let told = conversation.refused_before(&check(3));
        assert_eq!(told.as_deref(), Some("no heads; and another one: no end"));
        let began = launch(&mut conversation, &check(3), &on("a", "m")).began;
        assert_eq!(began, Began::Lost);

        conversation
            .miss(&check(1), (Silence::Refused, "no end"))
            .expect("missed");
        assert_eq!(conversation.given_up().len(), 1);
        let twice = conversation.clone();
        conversation.told();
        let mut kept: Conversation = reads(&write(&conversation).expect("written"));
        assert_eq!(kept, conversation);
        assert!(!kept.ask_again(|_| true));
        kept.take_up("run-1", |_| true);
        assert_eq!(kept.given_up().len(), 0);
        // Nobody was asked about it, but another run goes on with it.
        let mut kept = twice;
        kept.take_up("run-1", |_| true);
        assert_eq!(kept.given_up().len(), 1);
        kept.take_up("run-2", |_| true);
        assert!(kept.given_up().is_empty() && kept.is_renewed(&check(1)));
    }

    /// A new session renews no attempt.
    #[test]
    fn attempts_are_the_reviewers_and_not_the_sessions() {
        let mut conversation = searched();
        let first = call(2, Duty::Check, 1);
        assert!(
            conversation
                .plan(&call(2, Duty::Check, 2), &on("a", "m"))
                .is_err()
        );
        made(
            &mut conversation,
            &first,
            failed(),
            "s1",
            &spent("s1", 110, true),
        );
        launch(&mut conversation, &call(2, Duty::Check, 2), &on("b", "m"));
        let id = call(2, Duty::Check, 2);
        conversation.start(&id, TERMS).expect("started");
        conversation.end(&id, failed(), None).expect("ended");
        let third = conversation.plan(&call(2, Duty::Check, 3), &on("c", "m"));
        assert!(third.expect_err("spent").contains("past the 2 attempts"));
        launch(&mut conversation, &stand_in(&first), &on("a", "m"));
    }

    /// A late call's answer isn't taken, and what it used can still come.
    #[test]
    fn a_superseded_call_can_still_tell_its_charge() {
        let mut conversation = searched();
        let (late, next) = (call(2, Duty::Check, 1), call(2, Duty::Check, 2));
        launch(&mut conversation, &late, &on("a", "m"));
        conversation.start(&late, TERMS).expect("started");
        conversation
            .end(&late, End::Superseded, None)
            .expect("counted as lost");
        launch(&mut conversation, &next, &on("a", "m"));
        assert_eq!(charge(&conversation, &late), Charge::Unknown);
        assert_eq!(used(&conversation), (usage(100), 1));
        let total = spent("s1", 120, true);
        conversation
            .end(
                &late,
                End::Answered,
                Some(&reply(&late, Some("s1"), &total)),
            )
            .expect("its charge");
        assert_eq!(charge(&conversation, &late), Charge::Known(usage(20)));
        assert_eq!(
            conversation.plan(&late, &on("a", "m")),
            Ok(Next::Ended(End::Superseded))
        );
        assert!(conversation.answered_by(&late).is_none());
    }

    /// #9794: what a cut report hides is counted once, by the next whole one.
    #[test]
    fn a_cut_or_fallen_total_is_no_baseline() {
        let mut conversation = searched();
        let cut = Spent {
            whole: false,
            ..spent("s1", 0, false)
        };
        let first = call(2, Duty::Check, 1);
        made(&mut conversation, &first, failed(), "s1", &cut);
        assert_eq!(used(&conversation), (usage(100), 1));
        let second = call(2, Duty::Check, 2);
        made(
            &mut conversation,
            &second,
            End::Answered,
            "s1",
            &spent("s1", 160, true),
        );
        assert_eq!(charge(&conversation, &second), Charge::Known(usage(60)));
        let third = call(3, Duty::Check, 1);
        made(
            &mut conversation,
            &third,
            failed(),
            "s1",
            &spent("s1", 90, true),
        );
        assert_eq!(charge(&conversation, &third), Charge::Unknown);
        let fourth = call(3, Duty::Check, 2);
        made(
            &mut conversation,
            &fourth,
            End::Answered,
            "s1",
            &spent("s1", 200, true),
        );
        assert_eq!(used(&conversation), (usage(200), 2));
    }

    #[test]
    fn a_cycles_repairs_are_checked_where_the_cycle_was_searched() {
        let at = |unit, round| CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit,
                round,
            },
            ..call(1, Duty::Search, 1)
        };
        let search = at(Unit::Epic { cycle: 2 }, 3);
        let check = "remedy".to_owned();
        let repairs = Unit::Repairs { cycle: 2, check };
        let own = Unit::Closing {
            check: "late".to_owned(),
        };
        let of = |unit| ConversationId::of(&at(unit, 1));
        assert_eq!(of(repairs), ConversationId::of(&search));
        assert_ne!(of(own), ConversationId::of(&search));
        assert_ne!(of(Unit::Epic { cycle: 1 }), ConversationId::of(&search));
        let mut conversation = Conversation::new(&search);
        assert!(
            conversation
                .plan(&call(1, Duty::Search, 1), &on("a", "m"))
                .is_err()
        );
    }

    #[test]
    fn a_call_in_anothers_session_is_refused() {
        let mut conversation = searched();
        conversation.generations[0].by = party("child-proposer");
        assert!(write(&conversation).is_err());
        let mut conversation = searched();
        conversation.calls[0].generation = 1;
        assert!(write(&conversation).is_err());
    }

    /// A launch that was stopped or refused is no attempt, and what it used
    /// counts once.
    #[test]
    fn a_launch_that_was_no_attempt_is_made_again() {
        let mut conversation = searched();
        let check = call(2, Duty::Check, 1);
        assert!(
            conversation
                .again(&reply(&check, None, &Spent::default()))
                .is_err()
        );
        let chosen = launch(&mut conversation, &check, &on("a", "m"));
        for total in [110, 125] {
            conversation.start(&check, TERMS).expect("started");
            conversation
                .again(&reply(&check, None, &spent("s1", total, true)))
                .expect("no attempt");
            assert_eq!(launch(&mut conversation, &check, &on("b", "m")), chosen);
        }
        assert_eq!(used(&conversation), (usage(125), 0));
        assert_eq!(conversation.calls.len(), 2);
        conversation.start(&check, TERMS).expect("started");
        conversation
            .again(&reply(&check, None, &Spent::default()))
            .expect("cut");
        assert_eq!(used(&conversation), (usage(125), 1));
        write(&conversation).expect("a record");
    }

    /// B587 of #10465: a planned call without a session is made on the account that
    /// is there now, and the launch before it stays what it was.
    #[test]
    fn a_planned_call_without_a_session_takes_the_account_of_its_launch() {
        let search = call(1, Duty::Search, 1);
        let plan = RunsOn {
            billing: Billing::Subscription,
            ..on("a", "m")
        };
        for launched in [false, true] {
            let mut conversation = Conversation::new(&search);
            let chosen = launch(&mut conversation, &search, &plan);
            if launched {
                conversation.start(&search, TERMS).expect("started");
                (conversation.again(&reply(&search, None, &Spent::default()))).expect("stopped");
            }
            let before = conversation.clone();
            // The same account keeps what was chosen, whatever else differs.
            let other = RunsOn {
                billing: Billing::Subscription,
                ..on("a", "n")
            };
            for same in [&plan, &other] {
                assert_eq!(launch(&mut conversation, &search, same), chosen);
                assert_eq!(conversation, before);
            }
            let now = launch(&mut conversation, &search, &on("a", "m"));
            assert_eq!(now.runs_on, on("a", "m"));
            assert_eq!((now.resume, now.began), (None, Began::OtherAccount));
            conversation.start(&search, TERMS).expect("started again");
            let ran: Vec<Billing> = (conversation.calls[0].executions.iter())
                .map(|one| conversation.generations[one.generation].runs_on.billing)
                .collect();
            let all = [Billing::Subscription, Billing::Metered];
            assert_eq!(ran, all[usize::from(!launched)..]);
            assert!(conversation.goes_on_from(&before) && !before.goes_on_from(&conversation));
            write(&conversation).expect("a record");
        }
    }

    /// A lost answer's work is due again, and that answer never counts.
    #[test]
    fn a_lost_answer_is_superseded_and_stays_charged() {
        let mut conversation = searched();
        let search = call(1, Duty::Search, 1);
        let posted = conversation.clone();
        conversation.lose_answers(|_| true);
        assert_eq!(conversation, posted);
        conversation.lose_answers(|_| false);
        assert!(conversation.is_superseded(&search) && conversation.answered_by(&search).is_none());
        assert_eq!(charge(&conversation, &search), Charge::Known(usage(100)));
        launch(&mut conversation, &call(1, Duty::Search, 2), &on("a", "m"));
        // The machine that had it doesn't bring it back.
        assert!(conversation.goes_on_from(&posted) && !posted.goes_on_from(&conversation));
    }

    /// A session of nobody known is left, by a new call and by a planned one.
    #[test]
    fn a_session_that_the_account_does_not_hold_is_left() {
        let check = call(2, Duty::Check, 1);
        for planned in [false, true] {
            let mut conversation = searched();
            if planned {
                launch(&mut conversation, &check, &on("a", "m"));
            }
            conversation
                .disown(&check.reviewer, |id| Ok(id == "s1"))
                .expect("held");
            assert_eq!(conversation.generations[0].lost, None);
            conversation
                .disown(&check.reviewer, |_| Ok(false))
                .expect("not held");
            let chosen = launch(&mut conversation, &check, &on("a", "m"));
            assert_eq!((chosen.resume, chosen.began), (None, Began::Lost));
            assert_eq!(chosen.unseen.len(), 1);
            write(&conversation).expect("a whole record");
        }
        searched()
            .disown(&check.reviewer, |_| Err("it can't be told".to_owned()))
            .expect_err("unknown");
    }

    /// Every state goes on from the ones before it, and from no fork.
    #[test]
    fn a_state_goes_on_from_the_earlier_ones_alone() {
        let mut now = searched();
        let mut states = vec![Conversation::new(&call(1, Duty::Search, 1)), now.clone()];
        let check = call(2, Duty::Check, 1);
        launch(&mut now, &check, &on("a", "m"));
        states.push(now.clone());
        now.start(&check, TERMS).expect("started");
        states.push(now.clone());
        let nothing = Spent {
            whole: true,
            ..Spent::default()
        };
        now.again(&reply(&check, None, &nothing)).expect("again");
        states.push(now.clone());
        now.start(&check, TERMS).expect("started again");
        states.push(now.clone());
        let mut fork = now.clone();
        let spent = spent("s1", 150, true);
        now.end(
            &check,
            End::Answered,
            Some(&reply(&check, Some("s1"), &spent)),
        )
        .expect("ended");
        states.push(now.clone());
        for (at, state) in states.iter().enumerate() {
            for (other, earlier) in states.iter().enumerate() {
                assert_eq!(state.goes_on_from(earlier), other <= at, "{at} {other}");
            }
        }
        fork.end(&check, failed(), Some(&reply(&check, Some("s1"), &spent)))
            .expect("ended otherwise");
        assert!(!fork.goes_on_from(&now) && !now.goes_on_from(&fork));
        // Another number of launches, or another charge of one, is a fork too.
        for change in [
            |call: &mut Call| call.executions.push(call.executions[0].clone()),
            |call: &mut Call| call.executions[0].charge = Charge::Unknown,
            |call: &mut Call| call.executions[0].rate.input += 1,
            |call: &mut Call| call.executions[0].session = "s-2".to_owned(),
            |call: &mut Call| call.executions[0].generation += 1,
        ] {
            let mut fork = now.clone();
            change(fork.calls.last_mut().expect("the check"));
            assert!(!fork.goes_on_from(&now) && !now.goes_on_from(&fork));
        }
    }

    /// B002 of #10523: another end is a fork, whichever charge is known.
    #[test]
    fn a_known_charge_replaces_no_answer() {
        let mut now = searched();
        now.calls[0].executions[0].charge = Charge::Unknown;
        now.calls[0].executions[0].ended = None;
        let mut fork = searched();
        fork.calls[0].state = State::Ended { end: failed() };
        assert!(!fork.goes_on_from(&now) && !now.goes_on_from(&fork));
        // The charge alone can come late.
        let late = searched();
        assert!(late.goes_on_from(&now) && !now.goes_on_from(&late));
    }

    /// B103 of #10543: a call can go back to a session it had before, and its
    /// launch in another one stays on record as it was.
    #[test]
    fn a_call_can_return_to_an_earlier_session() {
        let mut now = searched();
        let check = call(2, Duty::Check, 1);
        launch(&mut now, &check, &on("b", "m"));
        now.start(&check, TERMS).expect("started");
        let stopped = reply(&check, Some("s2"), &spent("s2", 5, false));
        now.again(&stopped).expect("stopped");
        now.generations[1].lost = Some("gone".to_owned());
        let back = launch(&mut now, &check, &on("a", "m"));
        assert_eq!(back.resume.as_deref(), Some("s1"));
        now.start(&check, TERMS).expect("started again");
        write(&now).expect("a record");
        let ran: Vec<usize> = (now.calls[1].executions.iter())
            .map(|one| one.generation)
            .collect();
        assert_eq!(ran, [1, 0]);
        now.calls[1].executions[0].generation = 2;
        assert!(write(&now).is_err(), "a session that isn't there");
    }

    /// Why an answer was refused can quote it.
    #[test]
    fn no_reason_leaves_the_machine() {
        let mut conversation = searched();
        let check = call(2, Duty::Check, 1);
        launch(&mut conversation, &check, &on("a", "m"));
        conversation.start(&check, TERMS).expect("started");
        let why = "`same as private text` is neither yes nor no".to_owned();
        let refused = End::Refused { why, of: None };
        conversation.end(&check, refused, None).expect("refused");
        conversation
            .miss(&check, (Silence::Out, "private text"))
            .expect("missed");
        let shown = write(&conversation.without_output()).expect("written");
        assert!(!shown.contains("private text"), "{shown}");
    }
}
