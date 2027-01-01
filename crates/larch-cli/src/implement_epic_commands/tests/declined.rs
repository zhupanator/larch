//! Calls that the host declines (#10699), on both fake forges.
#[cfg(test)]
mod declined_tests {
    use super::super::{
        recovering::recovering_tests::Says,
        session_command::session_command_tests::{Host, KINDS, agreed, red, verb},
    };
    use crate::implement_epic_commands::{binding::Pace, looping::record_answer};
    use larch_core::implement_epic::{forge::ForgeKind, requests::How, table::WaitingKind};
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
    /// order and names the call, and so does the next one, which tries it once more.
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
            for n in [1, 2] {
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

    /// The owner of `step` hands back that its push was declined.
    fn escalates(host: &Host, step: &str) {
        host.hand_back(step, "escalate", "-", None);
        let file = host.step_dir(step).join("handback.md");
        let text = fs::read_to_string(&file).expect("hand-back");
        let line = format!("escalate: declined git-push origin x: {WHY}");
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
        assert_eq!(host.how("a"), [Some(How::Failed)]);
        assert_eq!(host.started("b.1", "id-b", "b own"), TOLD);
        assert_eq!(host.after(&DONE), "wait -");
        works_to_its_end(&host, "b");
        assert_eq!(host.next(), "end declined");
        assert_eq!(host.how("a"), [Some(How::Failed)]);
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
        let ended = host.looped.end();
        assert!(!ended[0].contains("broken"), "{ended:?}");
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
        assert!(with(&[(1, "b.7")]).contains("has no open line"));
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
