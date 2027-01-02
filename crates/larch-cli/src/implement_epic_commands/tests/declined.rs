//! Calls that the host declines (#10699), on both fake forges.
#[cfg(test)]
mod declined_tests {
    use super::super::{
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, agreed, red, verb},
    };
    use crate::implement_epic_commands::{
        binding::Pace,
        declined::{named_and_why, of_owner},
        looping::record_answer,
        open_costs,
        session_requests::requests_of,
        waitlist::add_row,
    };
    use larch_core::implement_epic::{
        forge::ForgeKind,
        one_owner::{Owner, owner},
        requests::How,
        table::{StepState, WaitingKind},
    };
    use std::fs;

    const TOLD: &str = "send notice:questions";
    const DONE: [&str; 2] = ["--done", "notice:questions"];
    const WHY: &str = "denied by the policy of /Users/someone";
    const WORDS: &str = "Merge nothing of b before Monday.";
    /// The session's answer about the rule that it couldn't write.
    const RULE: [&str; 10] = [
        "--declined",
        "inbox",
        "--call",
        "rule",
        "--word",
        "w1",
        "--holds",
        "b",
        "--why",
        WHY,
    ];

    /// The operator writes [`WORDS`] to the loop.
    fn word(host: &Host) {
        let words = host.looped.dir().join("words.tsv");
        let head = "word\tkind\tdone\tinput\twords\n";
        fs::write(words, format!("{head}w1\tword\t-\ti1\t{WORDS}\n")).expect("word");
    }

    /// `a` is at work, `b` and `c` are ready, and the rule's call is declined.
    fn declined_rule(kind: ForgeKind) -> Host {
        let host = Host::new(kind, &[("a", ""), ("b", ""), ("c", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        word(&host);
        assert_eq!(host.started("a.1", "id-a", "a own"), "judge inbox");
        // Its first start had a brief without the words.
        assert_eq!(host.after(&RULE), "start c.2");
        host
    }

    fn works_to_its_end(host: &Host, step: &str) {
        host.agent(&format!("id-{step}"), &format!("{step} own"), Says::Ended);
        host.hand_back_read(step);
        host.finish(step);
    }

    /// The text that the session agent returns, once it has: the loop's own file.
    fn hands_back(host: &Host, end: &[String]) -> String {
        let file = end.iter().find_map(|line| line.strip_prefix("hand-back "));
        let text = fs::read_to_string(file.expect("a file")).expect("it");
        let (n, _) = host.run.session();
        host.agent_of(n, &format!("s{n}"), Says::Ended);
        text
    }

    /// Everything that the forge shows of the epic and its issues.
    fn public(host: &Host) -> String {
        format!("{:?}", host.looped.world.forge.state())
    }

    /// Acceptance 1 and 3: the steps go on with the rule in force, the session ends in
    /// order and names the call, and so does the next one, which tries it once more. The
    /// one after that doesn't.
    #[test]
    fn a_declined_rule_stops_only_what_it_forbids() {
        for kind in KINDS {
            let mut host = declined_rule(kind);
            // Its owner has the words, and the step that they forbid waits.
            let brief = host.step_dir("c").join("brief-own.md");
            assert!(fs::read_to_string(brief).expect("brief").contains(WORDS));
            assert_eq!(host.started("c.2", "id-c", "c own"), TOLD);
            assert_eq!(host.after(&DONE), "wait -");
            // The owner that was at work reads them with its request.
            let turn = verb(&["owner-turn", "--run", &host.dir(), "--step", "a"]);
            let turn = turn.expect("turn").lines;
            assert!(turn.iter().any(|line| line.contains(WORDS)), "{turn:?}");
            works_to_its_end(&host, "a");
            works_to_its_end(&host, "c");
            for n in [1, 2, 3] {
                let end = host.call(&[]);
                assert_eq!(end[0], "action end declined", "{end:?}");
                let text = hands_back(&host, &end);
                assert!(text.contains("verdict: blocked"), "{text}");
                let named = format!("declined `rule` for the operator's `w1`: {WHY}");
                assert!(text.contains(&named), "{text}");
                assert!(text.contains("allow the call, then answer q"), "{text}");
                let given = host.all_given();
                assert!(!given.iter().any(|act| act.contains(" b.")), "{given:?}");
                let shown = public(&host);
                assert!(shown.contains("declined the call `rule`"), "{shown}");
                assert!(!shown.contains(WORDS) && !shown.contains(WHY), "{shown}");
                let ended = host.looped.end();
                assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
                if n == 1 {
                    host.run = Host::session(&host.looped, 2, None);
                    // Once more, and nothing starts before that.
                    assert_eq!(host.next(), "judge inbox");
                    assert_eq!(host.run.waiting().expect("rows"), []);
                    let next = host.call(&RULE);
                    assert_eq!(next[0], "action judge continuation", "{next:?}");
                    let command = next.iter().find_map(|line| line.strip_prefix("command "));
                    let words: Vec<&str> = command.expect("a command").split(' ').collect();
                    verb(&words).expect("read");
                }
                if n == 2 {
                    host.run = Host::session(&host.looped, 3, None);
                    host.read_on();
                }
            }
        }
    }

    /// A step that the words forbid isn't merged either, and another one is.
    #[test]
    fn what_a_declined_rule_forbids_is_not_merged() {
        let host = Host::new(ForgeKind::GitHub, &[("b", ""), ("c", "")]).begun();
        word(&host);
        agreed(&host, "b");
        agreed(&host, "c");
        assert_eq!(host.next(), "judge inbox");
        assert_eq!(host.jobs(), [""; 0]);
        host.after(&RULE);
        assert_eq!(host.jobs(), ["c:land-1"]);
    }

    /// The operator allows the call while the session goes on: it is made again.
    #[test]
    fn an_answer_has_the_call_made_again() {
        let host = declined_rule(ForgeKind::GitHub);
        assert_eq!(host.started("c.2", "id-c", "c own"), TOLD);
        let rows = host.run.waiting().expect("rows");
        assert_eq!((rows.len(), rows[0].kind), (1, WaitingKind::Question));
        let question = rows[0].reference.clone();
        let pace = Pace::fake(0);
        record_answer(&host.looped.dir(), &question, "allowed", None, &pace).expect("recorded");
        let lines = host.call(&DONE);
        assert_eq!(lines[0], "action judge inbox");
        let said = lines.join("\n");
        assert!(said.contains(WORDS) && said.contains("allowed"), "{said}");
    }

    /// Session 1 was told nothing, and the next one reads what it is given.
    fn next_session(host: &mut Host, n: u32) {
        let end = host.call(&[]);
        assert_eq!(end[0], "action end declined", "{end:?}");
        hands_back(host, &end);
        let ended = host.looped.end();
        assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
        host.run = Host::session(&host.looped, n, None);
    }

    /// The operator's other words are given all the same, also those that come later.
    #[test]
    fn another_line_of_the_inbox_is_given() {
        let host = declined_rule(ForgeKind::GitHub);
        let words = host.looped.dir().join("words.tsv");
        let had = fs::read_to_string(&words).expect("words");
        fs::write(&words, format!("{had}w2\tword\t-\ti2\tStart c now.\n")).expect("word");
        let lines = host.call(&["--started", "c.2", "--agent", "id-c"]);
        assert_eq!(lines[0], "action judge inbox");
        let said = lines.join("\n");
        assert!(
            said.contains("Start c now.") && !said.contains(WORDS),
            "{said}"
        );
    }

    /// An inbox that can't be read has no line to name.
    #[test]
    fn a_declined_repair_of_the_inbox_ends_the_session() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        fs::write(host.looped.dir().join("words.tsv"), "damaged\n").expect("words");
        assert_eq!(host.next(), "judge inbox");
        let declined = ["--declined", "inbox", "--call", "Edit", "--why", WHY];
        let end = host.call(&declined);
        assert_eq!(end[0], "action end declined", "{end:?}");
        assert!(hands_back(&host, &end).contains("declined `Edit` for `inbox`"));
    }

    /// It may be read again before the agent answers: what it was given had no line.
    #[test]
    fn a_declined_repair_of_an_inbox_that_is_read_again_is_taken() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        fs::write(host.looped.dir().join("words.tsv"), "damaged\n").expect("words");
        assert_eq!(host.next(), "judge inbox");
        word(&host);
        let declined = ["--declined", "inbox", "--call", "Edit", "--why", WHY];
        let lines = host.call(&declined);
        assert_eq!(lines[0], "action judge inbox", "{lines:?}");
        assert!(lines.join("\n").contains(WORDS), "{lines:?}");
    }

    /// The operator's answer that the session couldn't act on came in time, so the loop
    /// asks about the call and doesn't start at once.
    #[test]
    fn a_declined_answer_does_not_start_the_loop_again() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        let wall = "Wall (approval): May b merge?";
        let question = add_row(
            &host.run,
            WaitingKind::Question,
            "",
            &["a".to_owned()],
            wall,
        );
        let question = question.expect("asked").reference;
        host.started("a.1", "id-a", "a own");
        let pace = Pace::fake(0);
        record_answer(&host.looped.dir(), &question, WORDS, None, &pace).expect("recorded");
        assert_eq!(host.next(), "judge inbox");
        let mut declined = RULE;
        (declined[5], declined[7]) = (&question, "a");
        host.after(&declined);
        works_to_its_end(&host, "a");
        let end = host.call(&[]);
        assert_eq!(end[0], "action end declined", "{end:?}");
        hands_back(&host, &end);
        let ended = host.looped.end();
        assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
        let asked = ended.join("\n");
        assert!(asked.contains("declined the call `rule`"), "{asked}");
    }

    /// Declined again after the operator's answer, it is asked anew.
    #[test]
    fn a_call_declined_after_an_answer_is_asked_again() {
        let host = declined_rule(ForgeKind::GitHub);
        let first = host.run.waiting().expect("rows")[0].reference.clone();
        host.started("c.2", "id-c", "c own");
        let pace = Pace::fake(0);
        record_answer(&host.looped.dir(), &first, "allowed", None, &pace).expect("recorded");
        assert_eq!(host.after(&DONE), "judge inbox");
        let lines = host.call(&RULE);
        assert!(!lines.join("\n").contains(WORDS), "{lines:?}");
        let rows = host.run.waiting().expect("rows");
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows.iter().all(|row| row.holds == ["b"]), "{rows:?}");
    }

    /// What the session was given to read, and couldn't, is the next one's as it is.
    #[test]
    fn a_continuation_that_was_not_read_goes_on_whole() {
        for kind in KINDS {
            const OWED: &str = "Ask Ada about b.";
            let mut host = declined_rule(kind);
            let read = format!(
                "#### Where the run stands\nx\n#### First\n- {OWED}\n#### Instructions\nnone.\n"
            );
            host.run.write("continued.md", &read).expect("read");
            host.started("c.2", "id-c", "c own");
            host.after(&DONE);
            works_to_its_end(&host, "a");
            works_to_its_end(&host, "c");
            next_session(&mut host, 2);
            let given = host.run.read("continuation-epic.md");
            assert!(given.contains("declined"), "{given}");
            assert_eq!(host.next(), "judge inbox");
            assert_eq!(host.after(&RULE), "judge continuation");
            let call = "continuation-read";
            let declined = ["--declined", "continuation", "--call", call, "--why", WHY];
            let end = host.call(&declined);
            assert_eq!(end[0], "action end declined", "{end:?}");
            let text = hands_back(&host, &end);
            assert!(text.contains("declined `continuation-read` for"), "{text}");
            let ended = host.looped.end();
            assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
            host.run = Host::session(&host.looped, 3, None);
            // All that the first session left is in what the third one reads.
            let next = host.run.read("continuation-epic.md");
            let left = given
                .lines()
                .filter(|line| line.contains("steps/") || line.contains(OWED));
            let left: Vec<&str> = left.collect();
            assert!(left.len() > 1, "{given}");
            for line in left {
                assert!(next.contains(line), "{line}: {next}");
            }
            host.read_on();
        }
    }

    /// One with no room for a line more goes on all the same. Its entries stay in a file that
    /// it names, over two sessions that couldn't read it.
    #[test]
    fn a_full_continuation_that_was_not_read_goes_on_too() {
        for kind in KINDS {
            let mut host = Host::new(kind, &[("a", "")]).begun();
            let entries: Vec<String> = (1..=54).map(|n| format!("- Do thing {n}.")).collect();
            let all = entries.join("\n");
            let [own, first, rest] = larch_core::implement_epic::blocks::CONTINUATION_HEADINGS;
            let stood = "Ada has the keys.";
            let given = format!("{own}\n{stood}\n{first}\n{all}\n{rest}\n- Be brief.\n");
            assert_eq!(given.lines().count(), 59);
            host.run
                .write("continuation-epic.md", &given)
                .expect("given");
            let host_file = host.run.dir.join("continue-whole.md");
            for n in 2..=3 {
                let call = "continuation-read";
                let declined = ["--declined", "continuation", "--call", call, "--why", WHY];
                assert_eq!(host.next(), "judge continuation");
                let end = host.call(&declined);
                assert_eq!(end[0], "action end declined", "{end:?}");
                let next = host.run.read("continue.md");
                assert!(next.lines().count() <= 60, "{next}");
                assert!(next.contains(stood), "{next}");
                let file = format!("`{}`", host_file.display());
                assert!(next.contains(&file), "{next}");
                hands_back(&host, &end);
                let ended = host.looped.end();
                assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
                host.run = Host::session(&host.looped, n, None);
            }
            let whole = fs::read_to_string(&host_file).expect("the entries");
            let held = |text: &str| larch_core::implement_epic::continuation::entries(text);
            assert_eq!(held(&whole), held(&given), "{whole}");
            // The instructions outlive the actions.
            let last = host.run.read("continuation-epic.md");
            let (_, rules) = last.split_once(rest).expect("a heading");
            assert!(rules.contains("continue-whole.md"), "{last}");
        }
    }

    /// The owner keeps its conversation, and nothing public has why.
    #[test]
    fn a_declined_wake_keeps_the_owner() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "wait -");
        host.hand_back("a", "more", "implement the rest", None);
        host.agent("id-a", "a own", Says::Ended);
        assert_eq!(host.next(), "wake a.2");
        let declined = ["--declined", "a.2", "--call", "SendMessage", "--why", WHY];
        let end = host.call(&declined);
        assert_eq!(end[0], "action end declined", "{end:?}");
        assert_eq!(host.run.read("owner-mode"), "wakes\t-\n");
        let requests = requests_of(&host.step_dir("a")).expect("requests");
        assert_eq!(owner(&requests), Owner::Known("id-a"));
        assert!(hands_back(&host, &end).contains(WHY));
        host.looped.end();
        host.run = Host::session(&host.looped, 2, None);
        host.read_on();
        host.next();
        assert!(!public(&host).contains(WHY));
    }

    /// Another call for the step, declined before, is none of its owner's.
    #[test]
    fn an_owners_first_declined_call_is_asked_about() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        let declined = ["--declined", "a.1", "--call", "Agent", "--why", WHY];
        assert_eq!(host.after(&declined), "end declined");
        hands_back_again(&mut host, 2);
        host.read_on();
        assert_eq!(host.next(), "start a.2");
        host.started("a.2", "id-a", "a own");
        escalates(&host, "a");
        let end = host.call(&[]);
        assert_eq!(end[0], "action end declined", "{end:?}");
        let text = hands_back(&host, &end);
        assert!(text.contains("declined `git-push` for"), "{text}");
        assert!(!text.contains("given up"), "{text}");
    }

    /// An end that the loop has is over, and session `n` is the next one.
    fn hands_back_again(host: &mut Host, n: u32) {
        let last = n - 1;
        host.agent_of(last, &format!("s{last}"), Says::Ended);
        host.looped.end();
        host.run = Host::session(&host.looped, n, None);
    }

    /// The third session gives no start whose call was declined in two.
    #[test]
    fn a_start_declined_in_two_sessions_waits_for_an_answer() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        for n in [2, 3] {
            let next = host.next();
            let name = next.strip_prefix("start ").expect("a start");
            let declined = ["--declined", name, "--call", "Agent", "--why", WHY];
            assert_eq!(host.after(&declined), "end declined");
            hands_back_again(&mut host, n);
            host.read_on();
        }
        let end = host.call(&[]);
        assert_eq!(end[0], "action end declined", "{end:?}");
        assert!(hands_back(&host, &end).contains("declined `Agent` for"));
        assert!(!host.looped.end()[0].contains("broken"));
    }

    /// Acceptance 2: an owner's declined call holds its step alone. The next session asks
    /// the owner once more, and gives the step up when it is declined again.
    #[test]
    fn a_declined_call_of_an_owner_holds_its_step_alone() {
        for kind in KINDS {
            let mut host = Host::new(kind, &[("a", ""), ("b", "")]).begun();
            assert_eq!(host.next(), "start a.1");
            assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
            assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
            escalates(&host, "a");
            assert_eq!(host.next(), TOLD);
            assert_eq!(host.after(&DONE), "wait -");
            let rows = host.run.waiting().expect("rows");
            assert_eq!(rows[0].holds, ["a"]);
            works_to_its_end(&host, "b");
            let end = host.call(&[]);
            assert_eq!(end[0], "action end declined", "{end:?}");
            let text = hands_back(&host, &end);
            let named = format!("declined `git-push` for `a:owner`: {WHY}");
            assert!(text.contains(&named), "{text}");
            assert!(!public(&host).contains(WHY));
            let ended = host.looped.end();
            assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
            host.run = Host::session(&host.looped, 2, None);
            host.read_on();
            let next = host.next();
            let (act, name) = next.split_once(' ').expect("an action");
            assert!(["start", "wake"].contains(&act), "{next}");
            assert!(name.starts_with("a."), "{next}");
            host.started(name, "id-a", "a own");
            escalates(&host, "a");
            let end = host.call(&[]);
            assert_eq!(end[0], "action end operator", "{end:?}");
            let text = hands_back(&host, &end);
            assert!(
                text.contains("given up a: The host, or a person, declined the call `git-push`"),
                "{text}"
            );
            assert!(text.contains(WHY), "{text}");
            assert!(!public(&host).contains(WHY));
            assert!(!host.looped.end()[0].contains("broken"));
        }
    }

    /// A hand-back that is taken again counts its declined call once, and the next counts.
    #[test]
    fn a_hand_back_taken_again_counts_a_declined_call_once() {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
        escalates(&host, "a");
        let handback = host.step_dir("a").join("handback.md");
        let first = fs::read_to_string(&handback).expect("hand-back");
        assert_eq!(host.next(), TOLD);
        assert_eq!(host.after(&DONE), "wait -");
        works_to_its_end(&host, "b");
        next_session(&mut host, 2);
        host.read_on();
        let name = host.next();
        // The record of its outcome was lost: the same one comes again.
        let handback = host.step_dir("a").join("handback.md");
        let said = format!("git-push origin x: {WHY}");
        let given_up = || {
            let rows = host.run.waiting().expect("rows");
            rows.iter().any(|row| row.kind == WaitingKind::Decision)
        };
        for (text, counts) in [(&first, false), (&format!("{first}\n"), true)] {
            fs::write(&handback, text).expect("hand-back");
            of_owner(&host.run, "a", &said).expect("taken");
            assert_eq!(given_up(), counts, "{name}");
        }
    }

    /// The session of `host` ended after the owner of `a` was declined `call`, and the next
    /// one asks it again. Gives the name of that request.
    fn asked_again(call: &str) -> (Host, String) {
        let mut host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        assert_eq!(host.started("a.1", "id-a", "a own"), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), "wait -");
        escalates_call(&host, "a", call);
        assert_eq!(host.next(), TOLD);
        assert_eq!(host.after(&DONE), "wait -");
        works_to_its_end(&host, "b");
        next_session(&mut host, 2);
        host.read_on();
        let next = host.next();
        let name = next.split_once(' ').expect("an action").1.to_owned();
        (host, name)
    }

    fn is_given_up(host: &Host) -> bool {
        let rows = host.run.waiting().expect("rows");
        rows.iter().any(|row| row.kind == WaitingKind::Decision)
    }

    /// B217: only the same call, declined again, gives its step up.
    #[test]
    fn another_call_of_the_same_tool_is_asked_about_anew() {
        let call = "git push origin HEAD:one";
        for (said, counts) in [("git push origin HEAD:two", false), (call, true)] {
            let (host, name) = asked_again(call);
            host.started(&name, "id-a", "a own");
            escalates_call(&host, "a", said);
            host.next();
            assert_eq!(is_given_up(&host), counts, "{call}, then {said}");
            let rows = host.run.waiting().expect("rows");
            assert!(rows[0].why.contains("`git`"), "{rows:?}");
            assert!(!public(&host).contains(said));
        }
    }

    /// B217: no part of a call is lost, and its reason is none of it.
    #[test]
    fn a_declined_call_is_read_whole() {
        for (said, call) in [
            ("git tag v1", "git tag v1"),
            ("git push origin HEAD:two", "git push origin HEAD:two"),
            ("`git add \"a  b\"`", "git add \"a  b\""),
            ("`curl -H \"A: x\" u`", "curl -H \"A: x\" u"),
            ("`git log -S '`x`: one'`", "git log -S '`x`: one'"),
            ("`Grep pattern=foo`", "Grep pattern=foo"),
            ("`Grep pattern=foo``", "Grep pattern=foo`"),
            ("`Grep pattern=`foo`", "Grep pattern=`foo"),
        ] {
            let said = format!("{said}: {WHY}");
            assert_eq!(named_and_why(&said), (call, WHY));
        }
        assert_eq!(named_and_why("`git tag v1`"), ("git tag v1", "-"));
    }

    /// B217: a hand-back without it shows that the call went through meanwhile.
    #[test]
    fn a_call_that_went_through_is_asked_about_anew() {
        // Recorded outside the pass, or by one that broke off then, it counts the same.
        for is_recorded in [false, true] {
            let (host, name) = asked_again("git push origin x");
            host.started(&name, "id-a", "a own");
            host.hand_back("a", "more", "implement the rest", None);
            if is_recorded {
                host.record("a");
            }
            host.agent("id-a", "a own", Says::Ended);
            let next = host.next();
            let name = next.split_once(' ').expect("an action").1.to_owned();
            assert!(name.starts_with("a."), "{next}");
            host.started(&name, "id-a", "a own");
            escalates_call(&host, "a", "git push origin x");
            host.next();
            assert!(!is_given_up(&host), "{is_recorded}");
        }
    }

    /// B217: a hand-back that can't be read any more shows nothing of the calls.
    #[test]
    fn a_damaged_hand_back_settles_no_declined_call() {
        let (host, name) = asked_again("git push origin x");
        host.started(&name, "id-a", "a own");
        escalates_call(&host, "a", "git push origin x");
        host.record("a");
        let kept = host.looped.dir().join("declined.tsv");
        let before = fs::read_to_string(&kept).expect("records");
        assert!(
            before.contains("\tback\t") || before.contains("back\t"),
            "{before}"
        );
        fs::write(host.step_dir("a").join("handback.md"), "damaged").expect("hand-back");
        host.next();
        let after = fs::read_to_string(&kept).expect("records");
        assert!(
            before.lines().all(|line| after.contains(line)),
            "{before}{after}"
        );
    }

    /// The owner of `step` hands back that its push was declined.
    fn escalates(host: &Host, step: &str) {
        escalates_call(host, step, "git-push origin x");
    }

    fn escalates_call(host: &Host, step: &str, call: &str) {
        host.hand_back(step, "escalate", "-", None);
        let file = host.step_dir(step).join("handback.md");
        let text = fs::read_to_string(&file).expect("hand-back");
        let line = format!("escalate: declined {call}: {WHY}");
        let text = text.replace("end: handback", &format!("{line}\nend: handback"));
        fs::write(&file, text).expect("hand-back");
        host.after_given(step, &file);
        host.agent(&format!("id-{step}"), &format!("{step} own"), Says::Ended);
    }

    /// An agent's start that is declined isn't tried again, and the others start.
    #[test]
    fn a_declined_start_is_not_tried_again() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        let declined = ["--declined", "a.1", "--call", "Agent", "--why", WHY];
        assert_eq!(host.after(&declined), "start b.1");
        assert_eq!(host.how("a"), [Some(How::Withdrawn)]);
        assert_eq!(host.started("b.1", "id-b", "b own"), TOLD);
        assert_eq!(host.after(&DONE), "wait -");
        works_to_its_end(&host, "b");
        assert_eq!(host.next(), "end declined");
        assert_eq!(host.how("a"), [Some(How::Withdrawn)]);
    }

    /// What nothing can go on without ends the session in order too.
    #[test]
    fn a_declined_first_record_ends_the_session() {
        let host = Host::new(ForgeKind::GitLab, &[("a", "")]);
        let first = host.next();
        let name = first.split_once(' ').expect("an action").1.to_owned();
        let declined = ["--declined", &name, "--call", "checkpoint", "--why", WHY];
        assert_eq!(host.after(&declined), "end declined", "{first}");
    }

    /// So does the start of a default branch's repair, and what it holds.
    #[test]
    fn a_declined_repair_of_a_branch_is_not_tried_again() {
        let (host, _) = red();
        assert_eq!(host.next(), "start @red-main.1");
        let declined = ["--declined", "@red-main.1", "--call", "Agent", "--why", WHY];
        assert_eq!(host.after(&declined), "start b.1");
        assert_eq!(host.started("b.1", "id-b", "b own"), TOLD);
        assert_eq!(host.after(&DONE), "wait -");
        works_to_its_end(&host, "b");
        assert_eq!(host.next(), "end declined");
    }

    /// An end that the agent isn't let complete is an end all the same.
    #[test]
    fn a_declined_repair_of_the_end_ends_the_session() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        host.ask("a");
        let fails = Some("no checkpoint");
        *host.no_checkpoints.borrow_mut() = vec![fails; 2];
        assert_eq!(host.next(), "judge ending");
        let declined = ["--declined", "ending", "--call", "Bash", "--why", WHY];
        let end = host.call(&declined);
        assert_eq!(end[0], "action end operator", "{end:?}");
        let text = hands_back(&host, &end);
        assert!(text.contains("the last checkpoint isn't made"), "{text}");
        assert!(text.contains("declined `Bash` for `ending`"), "{text}");
        // An earlier checkpoint published its costs, and the last ones are still to come.
        let (_, key) = host.run.session();
        let open = open_costs::all(&host.looped.dir()).expect("read");
        assert!(open.iter().any(|one| one.key == key));
        let ended = host.looped.end();
        assert!(!ended[0].contains("broken"), "{ended:?}");
    }

    /// Nor does a step that is taken for running keep the loop from taking the hand-back.
    #[test]
    fn a_declined_end_over_a_running_step_is_no_broken_one() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        host.started("a.1", "id-a", "a own");
        host.agent("id-a", "a own", Says::Ended);
        host.ask("a");
        host.row("a", |step| step.state = StepState::Doing);
        let why = "the operator's";
        host.run
            .write("ending", &format!("operator\n{why}\n"))
            .expect("an end");
        *host.no_move.borrow_mut() = Some("no move");
        assert_eq!(host.next(), "judge ending");
        *host.no_move.borrow_mut() = Some("no move");
        let declined = ["--declined", "ending", "--call", "Bash", "--why", WHY];
        let end = host.call(&declined);
        assert_eq!(end[0], "action end operator", "{end:?}");
        let text = hands_back(&host, &end);
        assert!(
            text.contains("a isn't given up in order: no move"),
            "{text}"
        );
        let ended = host.looped.end();
        assert!(!ended[0].contains("broken"), "{ended:?}");
    }

    /// A phase whose last record isn't made is not done. Made after all, it is, and nothing
    /// is asked.
    #[test]
    fn a_declined_last_record_of_a_done_epic_is_blocked() {
        for fails in [1, 2] {
            last_record(fails);
        }
    }

    fn last_record(fails: usize) {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        host.finish("a");
        let summary = "FYI: Epic done: https://forge.test/e\nx\nChild Issues: 1\nSummary: x\n";
        host.run.write("summary.md", summary).expect("summary");
        host.run
            .write("ending", "phase-done\nevery phase is done\n")
            .expect("an end");
        *host.no_checkpoints.borrow_mut() = vec![Some("no checkpoint"); fails];
        assert_eq!(host.next(), "judge ending");
        let before = public(&host);
        let declined = ["--declined", "ending", "--call", "Bash", "--why", WHY];
        let end = host.call(&declined);
        if fails == 1 {
            assert_eq!(end[0], "action end phase-done", "{end:?}");
            assert_eq!(host.run.waiting().expect("rows"), []);
            assert!(hands_back(&host, &end).contains("verdict: done"));
            return;
        }
        // The closed epic is left as it is.
        assert_eq!(public(&host), before);
        assert_eq!(end[0], "action end declined", "{end:?}");
        let text = hands_back(&host, &end);
        assert!(text.contains("verdict: blocked"), "{text}");
        assert!(text.contains("the last checkpoint isn't made"), "{text}");
        let ended = host.looped.end();
        assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
    }

    /// A run that another one went past writes nothing, and ends in order.
    #[test]
    fn a_declined_new_run_ends_the_session() {
        let host = Host::new(ForgeKind::GitHub, &[("a", "")]).begun();
        let why = "the epic holds a state that this run never loaded";
        host.run
            .write("superseded", &format!("{why}\n"))
            .expect("superseded");
        assert_eq!(host.next(), "judge superseded");
        let declined = [
            "--declined",
            "superseded",
            "--call",
            "start-run",
            "--why",
            WHY,
        ];
        let before = public(&host);
        let end = host.call(&declined);
        assert_eq!(end[0], "action end declined", "{end:?}");
        assert_eq!(public(&host), before);
        let text = hands_back(&host, &end);
        assert!(text.contains(why), "{text}");
        assert!(text.contains("declined `start-run` for"), "{text}");
        let ended = host.looped.end();
        assert!(ended[0].starts_with("ask\tblocked\t"), "{ended:?}");
    }

    /// However much there is to say, what was declined comes first, and where the rest is.
    #[test]
    fn a_crowded_hand_back_names_the_calls_first() {
        let host = declined_rule(ForgeKind::GitHub);
        let file = host.looped.dir().join("declined.tsv");
        let line = fs::read_to_string(&file).expect("records");
        let more: String = (0..20)
            .map(|n| line.replace("\tw1\t", &format!("\tv{n}\t")))
            .collect();
        fs::write(&file, line + &more).expect("records");
        host.started("c.2", "id-c", "c own");
        works_to_its_end(&host, "a");
        works_to_its_end(&host, "c");
        host.after(&DONE);
        let end = host.call(&[]);
        let text = hands_back(&host, &end);
        let named = text.lines().filter(|line| line.starts_with("declined `"));
        assert!(named.count() > 10, "{text}");
        assert!(text.contains("`declined.tsv` of its loop"), "{text}");
    }

    /// An answer that names nothing that is open changes nothing.
    #[test]
    fn a_wrong_answer_is_refused() {
        let host = Host::new(ForgeKind::GitHub, &[("a", ""), ("b", "")]).begun();
        assert_eq!(host.next(), "start a.1");
        word(&host);
        assert_eq!(host.started("a.1", "id-a", "a own"), "judge inbox");
        let with = |change: &[(usize, &'static str)]| {
            let mut words = RULE;
            for (at, word) in change {
                words[*at] = word;
            }
            host.refused(&words)
        };
        assert!(with(&[(1, "b.7")]).contains("no action `b.7` is open"));
        assert!(with(&[(3, "rule --file x")]).contains("is no name of a call"));
        assert!(with(&[(5, "w9")]).contains("has no open line `w9`"));
        assert!(with(&[(7, "z")]).contains('z'));
        let none = ["--declined", "inbox", "--call", "rule", "--why", WHY];
        assert!(host.refused(&none).contains("--word"));
        let other = ["--declined", "b.7", "--call", "Agent", "--why", WHY];
        assert!(host.refused(&other).contains("no action `b.7` is open"));
        assert_eq!(host.run.waiting().expect("rows"), []);
        assert_eq!(host.next(), "wait -");
    }
}
