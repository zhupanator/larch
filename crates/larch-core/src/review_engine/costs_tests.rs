//! What the reviewers' calls cost, each launch once (#9551).
#[cfg(test)]
mod review_engine_costs_tests {
    use super::super::{
        call::{CallId, Duty},
        conversation::{Conversation, End, Lack, Launched, Ran, Reply, RunsOn, Spent, Terms},
        costs::{ExecutionKey, rows, table},
        panel::Setup,
        subject::{Assignment, Party, Place, Unit},
    };
    use crate::{
        VendorProgram,
        implement_epic::{
            cost::{
                AgentRow, Amount, CarriedRow, StepInputs, TripInputs, kept_trip_record,
                prices::{Billing, Rate},
                render_agents, step_totals, step_tripwire,
            },
            records::{Costs, parse_costs},
        },
        reviewer_panel::PanelUsage,
    };
    use std::collections::BTreeSet;

    const DOLLAR: u128 = 1_000_000_000_000;
    const AT: &str = "2026-01-01T00:00:00Z";
    const END: &str = "2026-01-01T00:01:00Z";
    const CYCLE: &str = "@cycle-1";

    fn call(reviewer: &str, assignment: &str, duty: Duty, round: u8, attempt: u32) -> CallId {
        CallId {
            place: Place {
                subject: "acme/widgets#7".to_owned(),
                unit: Unit::Epic { cycle: 1 },
                round,
            },
            reviewer: Party::new(reviewer).expect("party"),
            stands_for: None,
            assignment: Assignment::new(assignment).expect("assignment"),
            duty,
            part: 1,
            attempt,
        }
    }

    fn on(cli: VendorProgram, billing: Billing) -> RunsOn {
        RunsOn {
            setup: Setup {
                cli,
                model: "m".to_owned(),
                effort: None,
            },
            account: "own".to_owned(),
            billing,
        }
    }

    /// `dollars` for each million tokens of input.
    fn terms(session: &str, dollars: u64) -> Terms<'_> {
        let rate = Rate {
            input: dollars * 1_000_000,
            output: 0,
            cache_read: 0,
            write_5m: 0,
            write_1h: 0,
            long: None,
        };
        Terms {
            session,
            run: "run",
            at: AT,
            rate,
        }
    }

    fn million(input: u64) -> PanelUsage {
        PanelUsage {
            input: input * 1_000_000,
            ..PanelUsage::default()
        }
    }

    /// A whole report of `used` million tokens.
    fn whole(used: u64) -> Spent {
        Spent {
            usage: million(used),
            whole: true,
            ..Spent::default()
        }
    }

    fn reply(call: &CallId, launch: u32, spent: Spent) -> Reply {
        Reply {
            of: Launched {
                call: call.clone(),
                launch,
            },
            ran: Ran::Answered,
            answer: String::new(),
            session: None,
            spent,
            ended: END.to_owned(),
        }
    }

    fn metered() -> RunsOn {
        on(VendorProgram::Codex, Billing::Metered)
    }

    /// Launch `call` in `run`, and end it, `spent` `None` where nothing tells.
    fn make(all: &mut Conversation, call: &CallId, run: Terms<'_>, end: End, spent: Option<Spent>) {
        all.plan(call, &metered()).expect("planned");
        all.start(call, run).expect("started");
        let reply = spent.map(|spent| reply(call, 1, spent));
        all.end(call, end, reply.as_ref()).expect("ended");
    }

    fn timed_out() -> End {
        End::Failed {
            why: "it timed out".to_owned(),
        }
    }

    fn total(rows: &[AgentRow]) -> Amount {
        rows.iter().map(|row| row.cost).sum()
    }

    fn costs(rows: &[AgentRow]) -> Vec<Amount> {
        rows.iter().map(|row| row.cost).collect()
    }

    fn keys(rows: &[AgentRow]) -> BTreeSet<&str> {
        let keys = rows.iter().filter_map(|row| row.cli_key.as_deref());
        assert!(keys.clone().all(|key| ExecutionKey::parse(key).is_some()));
        keys.collect()
    }

    /// The rows as their comment holds them.
    fn recorded(rows: &[AgentRow]) -> Costs {
        let (costs, bad) = parse_costs(&render_agents("s-1", 1, rows, None)).expect("costs");
        assert_eq!(bad, Vec::<String>::new());
        costs
    }

    fn carried(rows: &[AgentRow], session: &str) -> Vec<CarriedRow> {
        rows.iter()
            .map(|row| CarriedRow {
                key: row.cli_key.clone().expect("a key"),
                agent: "-".to_owned(),
                item: row.item.clone(),
                role: row.role.clone(),
                first: row.first.clone(),
                last: row.last.clone(),
                first_id: "-".to_owned(),
                last_id: "-".to_owned(),
                session: session.to_owned(),
                cost: row.cost,
            })
            .collect()
    }

    /// Acceptance 1: six calls of one second to two CLIs, one reviewer with two
    /// assignments, are six rows, and read again they stay six.
    #[test]
    fn calls_of_one_second_are_told_apart() {
        let mut all = Vec::new();
        for (used, (reviewer, assignment, cli)) in (1..).zip([
            ("epic-data", "area-1", VendorProgram::Codex),
            ("epic-data", "area-2", VendorProgram::Codex),
            ("epic-state", "whole", VendorProgram::Codex),
            ("epic-security", "whole", VendorProgram::Claude),
            ("epic-tests", "whole", VendorProgram::Claude),
            ("epic-requirements", "whole", VendorProgram::Claude),
        ]) {
            let call = call(reviewer, assignment, Duty::Search, 1, 1);
            let mut one = Conversation::new(&call);
            one.plan(&call, &on(cli, Billing::Metered))
                .expect("planned");
            one.start(&call, terms("run-1", 1)).expect("started");
            let reply = reply(&call, 1, whole(used));
            for _ in 0..2 {
                one.end(&call, End::Answered, Some(&reply)).expect("ended");
            }
            all.extend(rows(&one, "run-1", 1));
        }
        assert_eq!((all.len(), keys(&all).len()), (6, 6));
        assert_eq!(total(&all), Amount::Known(21 * DOLLAR));
        assert!(all.iter().all(|row| row.first == AT && row.last == END));
        let steps = |carried| StepInputs {
            steps: Vec::new(),
            carried,
            partial: false,
            since: None,
        };
        let sum = |inputs| step_totals(&all, &inputs)[CYCLE];
        assert_eq!(sum(steps(carried(&all, "s-1"))), Amount::Known(21 * DOLLAR));
        let table = table(&recorded(&all).rows);
        assert_eq!(table.len(), 6, "a row for each reviewer, and the heading");
        let data = table.iter().find(|row| row[0] == "epic-data");
        assert_eq!(
            data.expect("its row")[1..],
            [
                "data", "search", "2", "0", "0", "0", "3000/0/0", "3.00", "0", "0/0/0"
            ]
        );
    }

    /// Acceptance 2: each of two resumed conversations is charged its own part of
    /// the growing total that Codex reports.
    #[test]
    fn a_resumed_conversation_is_charged_what_each_round_added() {
        for (reviewer, totals, shares) in [
            ("epic-data", [10, 13, 20], [10, 3, 7]),
            ("epic-state", [5, 9, 10], [5, 4, 1]),
        ] {
            let mut all = Conversation::new(&call(reviewer, "whole", Duty::Search, 1, 1));
            for (round, sum) in (1..).zip(totals) {
                let spent = Spent {
                    thread: Some(reviewer.to_owned()),
                    total: Some(million(sum)),
                    ..whole(sum)
                };
                let call = call(reviewer, "whole", Duty::Search, round, 1);
                make(
                    &mut all,
                    &call,
                    terms("run-1", 1),
                    End::Answered,
                    Some(spent),
                );
            }
            let rows = rows(&all, "run-1", 1);
            assert_eq!(
                costs(&rows),
                shares.map(|share| Amount::Known(share * DOLLAR))
            );
        }
    }

    /// Acceptance 3: a timed-out call, its retry and a stand-in's are a row each;
    /// what no report tells is unknown, and the total says so. Once the report
    /// of an open launch is there, it fills that launch's own row.
    #[test]
    fn each_attempt_has_its_row_with_what_is_known_of_it() {
        let first = call("child-generic", "whole", Duty::Search, 1, 1);
        let mut all = Conversation::new(&first);
        make(&mut all, &first, terms("run-1", 1), timed_out(), None);
        let retry = CallId {
            attempt: 2,
            ..first.clone()
        };
        let cut = Spent {
            whole: false,
            ..whole(2)
        };
        make(&mut all, &retry, terms("run-1", 1), timed_out(), Some(cut));
        let other = CallId {
            reviewer: Party::new("child-proposer").expect("party"),
            stands_for: Some(first.reviewer.clone()),
            ..first
        };
        all.plan(&other, &metered()).expect("planned");
        all.start(&other, terms("run-1", 1)).expect("started");
        let open = rows(&all, "run-1", 1);
        assert_eq!(keys(&open).len(), 3);
        let known = [
            Amount::Unknown,
            Amount::AtLeast(2 * DOLLAR),
            Amount::Unknown,
        ];
        assert_eq!(costs(&open), known);
        assert_eq!(total(&open), Amount::AtLeast(2 * DOLLAR));
        let told: Vec<&str> = open.iter().map(|row| row.description.as_str()).collect();
        assert_eq!(
            told,
            [
                "@cycle-1 search 1 child-generic failed, usage incomplete",
                "@cycle-1 search 1 child-generic failed, usage incomplete",
                "@cycle-1 search 1 child-proposer for child-generic outstanding, usage incomplete",
            ]
        );
        let late = reply(&other, 1, whole(4));
        all.end(&other, End::Answered, Some(&late)).expect("ended");
        let ended = rows(&all, "run-1", 1);
        assert_eq!(keys(&ended), keys(&open));
        assert_eq!(total(&ended), Amount::AtLeast(6 * DOLLAR));
        // Another session read the row while it was open.
        let inputs = StepInputs {
            steps: Vec::new(),
            carried: carried(&open, "s-1"),
            partial: false,
            since: None,
        };
        let sum = step_totals(&ended, &inputs)[CYCLE];
        assert_eq!(sum, Amount::AtLeast(6 * DOLLAR));
    }

    /// Acceptance 4: a session has the launches that it made, each at the price of
    /// its launch, whatever a later price is.
    #[test]
    fn a_session_pays_its_own_launches_at_their_price() {
        let [first, second] =
            [1, 2].map(|round| call("epic-data", "whole", Duty::Search, round, 1));
        let mut all = Conversation::new(&first);
        make(
            &mut all,
            &first,
            terms("run-1", 1),
            End::Answered,
            Some(whole(5)),
        );
        let before = rows(&all, "run-1", 1);
        assert_eq!(rows(&all, "run-2", 1), []);
        make(
            &mut all,
            &second,
            terms("run-2", 3),
            End::Answered,
            Some(whole(5)),
        );
        assert_eq!(rows(&all, "run-1", 1), before);
        assert_eq!(total(&before), Amount::Known(5 * DOLLAR));
        assert_eq!(costs(&rows(&all, "run-2", 1)), [Amount::Known(15 * DOLLAR)]);
    }

    /// B008 of #10543: a launch keeps the model and billing it ran on when its
    /// call is planned on another login.
    #[test]
    fn a_launch_keeps_what_it_ran_on() {
        let first = call("epic-data", "whole", Duty::Search, 1, 1);
        let second = call("epic-data", "whole", Duty::Search, 2, 1);
        let mut all = Conversation::new(&first);
        make(
            &mut all,
            &first,
            terms("s-1", 1),
            End::Answered,
            Some(whole(1)),
        );
        all.plan(&second, &metered()).expect("planned");
        all.start(&second, terms("s-1", 1)).expect("started");
        (all.again(&reply(&second, 1, whole(5)))).expect("stopped");
        let before = rows(&all, "s-1", 1);
        all.disown(&second.reviewer, |_| Ok(false))
            .expect("no session");
        all.generations[0].lost = Some("gone".to_owned());
        let other = on(VendorProgram::Claude, Billing::Subscription);
        all.plan(&second, &other).expect("planned again");
        all.start(&second, terms("s-1", 0)).expect("started again");
        let now = rows(&all, "s-1", 1);
        assert_eq!(now[..2], before);
        assert_eq!(
            costs(&now[..2]),
            [1, 5].map(|cost| Amount::Known(cost * DOLLAR))
        );
        let billed: Vec<_> = now.iter().map(|row| row.billing).collect();
        let [metered, subscription] = [Billing::Metered, Billing::Subscription].map(Some);
        assert_eq!(billed, [metered, metered, subscription]);
    }

    /// Acceptance 5: a sort without any usable answer, its retry and its
    /// substitute are told apart and cost what each used, and the review of the
    /// whole epic trips the limit by itself.
    #[test]
    fn a_review_of_the_epic_trips_the_limit_alone() {
        let first = call("epic-generic", "whole", Duty::Position, 1, 1);
        let mut all = Conversation::new(&first);
        let refused = || End::Refused {
            why: "no answer in form".to_owned(),
            of: Some(Lack::Form),
        };
        make(
            &mut all,
            &first,
            terms("run-1", 1),
            refused(),
            Some(whole(6)),
        );
        let retry = CallId {
            attempt: 2,
            ..first.clone()
        };
        make(
            &mut all,
            &retry,
            terms("run-1", 1),
            refused(),
            Some(whole(7)),
        );
        let other = CallId {
            reviewer: Party::new("epic-generic-substitute").expect("party"),
            stands_for: Some(first.reviewer.clone()),
            ..first
        };
        make(
            &mut all,
            &other,
            terms("run-1", 1),
            refused(),
            Some(whole(8)),
        );
        let rows = rows(&all, "run-1", 1);
        assert_eq!(keys(&rows).len(), 3);
        let judged = |limit| {
            let steps = StepInputs::default();
            step_tripwire(&rows, &TripInputs::default(), &steps, limit, 1)
        };
        assert!(!judged(2_100).tripped);
        let trip = judged(2_000);
        let last = "tripwire 20.00 tripped @cycle-1 21.00";
        assert_eq!(trip.lines.last().map(String::as_str), Some(last));
        let kept = kept_trip_record(&trip.lines).expect("kept");
        assert!(kept.contains("kind review"), "{kept}");
        let table = table(&recorded(&rows).rows);
        let shown: Vec<&[String]> = table[1..].iter().map(|row| &row[..6]).collect();
        assert_eq!(
            shown,
            [
                ["epic-generic", "-", "position", "2", "1", "1"],
                ["epic-generic-substitute", "-", "position", "1", "0", "0"],
            ]
        );
    }

    /// #10722: only an attempt after an answer that was refused for its form counts as
    /// one for the form.
    #[test]
    fn the_calls_repeated_for_their_form_are_counted() {
        let refused = |of| End::Refused {
            why: "no".to_owned(),
            of,
        };
        let lost = End::SessionLost {
            why: "no".to_owned(),
        };
        for (first, count) in [
            (refused(Some(Lack::Form)), "1"),
            (refused(Some(Lack::Content)), "0"),
            (refused(None), "0"),
            (timed_out(), "0"),
            (lost, "0"),
        ] {
            let judge = |attempt| call("child-generic", "whole", Duty::Position, 1, attempt);
            let mut all = Conversation::new(&judge(1));
            for (attempt, end) in [(1, first), (2, End::Answered)] {
                let spent = Some(whole(u64::from(attempt)));
                make(&mut all, &judge(attempt), terms("run-1", 1), end, spent);
            }
            let of = |rows: &[AgentRow]| table(&recorded(rows).rows);
            let mut made = rows(&all, "run-1", 1);
            let whole = of(&made);
            assert_eq!(whole[0][4..6], ["Retries", "For the form"]);
            assert_eq!(whole[1][3..6], ["2", "1", count]);
            // The session that made only the second call says it too.
            assert_eq!(of(&made.split_off(1))[1][3..6], ["1", "1", count]);
        }
    }

    /// A launch that was stopped or never began is made again as the same attempt: one call
    /// for the form, or none while nothing ran.
    #[test]
    fn a_stopped_launch_repeats_nothing() {
        let judge = |attempt| call("child-generic", "whole", Duty::Position, 1, attempt);
        let mut all = Conversation::new(&judge(1));
        let refused = End::Refused {
            why: "no".to_owned(),
            of: Some(Lack::Form),
        };
        make(&mut all, &judge(1), terms("run-1", 1), refused, None);
        let second = judge(2);
        all.plan(&second, &metered()).expect("planned");
        all.start(&second, terms("run-1", 1)).expect("started");
        all.again(&reply(&second, 1, whole(0))).expect("stopped");
        let shown = |all: &Conversation| {
            let table = table(&recorded(&rows(all, "run-1", 1)).rows);
            table[1][5].clone()
        };
        assert_eq!(shown(&all), "0");
        all.plan(&second, &metered()).expect("planned again");
        all.start(&second, terms("run-1", 1))
            .expect("started again");
        let brought = reply(&second, 2, whole(1));
        all.end(&second, End::Answered, Some(&brought))
            .expect("ended");
        assert_eq!(shown(&all), "1");
    }

    /// What a subscription pays, what is metered and what is unknown stay apart.
    #[test]
    fn the_three_kinds_of_cost_stay_apart() {
        let mut found = Vec::new();
        for (round, billing, spent) in [
            (1, Billing::Subscription, Some(whole(9))),
            (2, Billing::Metered, Some(whole(2))),
            (3, Billing::Metered, None),
        ] {
            let call = call("epic-data", "whole", Duty::Search, round, 1);
            let mut one = Conversation::new(&call);
            one.plan(&call, &on(VendorProgram::Codex, billing))
                .expect("planned");
            let price = u64::from(billing == Billing::Metered);
            one.start(&call, terms("run-1", price)).expect("started");
            let reply = spent.map(|spent| reply(&call, 1, spent));
            one.end(&call, End::Answered, reply.as_ref())
                .expect("ended");
            found.extend(rows(&one, "run-1", 1));
        }
        let table = table(&recorded(&found).rows);
        assert_eq!(
            table[1][3..],
            [
                "3",
                "0",
                "0",
                "1",
                "2000/0/0",
                "\u{2265} 2.00",
                "1",
                "9000/0/0"
            ]
        );
    }
}
