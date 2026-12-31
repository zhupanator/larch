#[cfg(test)]
mod one_owner_tests {
    use super::super::super::requests::{Acknowledged, Due};
    use super::super::*;

    fn start(number: u32, agent: Option<&str>) -> Request {
        let of = ("run-1", 1, "key");
        let mut made = Request::start(of, ("s1", number, "owner"), Cause::Begin, 100);
        made.acknowledged = agent.map(|agent| Acknowledged {
            at: 120,
            agent: agent.to_owned(),
        });
        made
    }

    fn wake(number: u32, how: How) -> Request {
        let due = vec![Due::new(Cause::Repair, vec!["findings-1.md".to_owned()])];
        let mut made = start(number, None).to(Channel::Wake, "a1", 1, due);
        made.end(200, how, "why");
        made
    }

    /// Acceptance 4: what loses an owner, and what doesn't.
    #[test]
    fn an_owner_is_lost_by_a_failed_wake_or_two_ends_without_a_result() {
        use How::{Failed, NoResult, Result, Withdrawn};
        let known = Owner::Known("a1");
        assert_eq!(owner(&[]), Owner::None);
        assert_eq!(owner(&[start(1, None)]), Owner::None);
        for (ends, lost) in [
            (vec![], None),
            (vec![Result, Result], None),
            (vec![NoResult], None),
            (vec![NoResult, Result, NoResult], None),
            (vec![NoResult, Withdrawn], None),
            (vec![NoResult, NoResult], Some("twice")),
            (vec![NoResult, Withdrawn, NoResult], Some("twice")),
            (vec![Result, Failed], Some("could not wake it: why")),
        ] {
            let mut requests = vec![start(1, Some("a1"))];
            requests[0].end(150, Result, "-");
            for (number, how) in (2..).zip(&ends) {
                requests.push(wake(number, *how));
            }
            match (owner(&requests), lost) {
                (Owner::Lost(why), Some(lost)) => assert!(why.contains(lost), "{why}"),
                (found, lost) => assert_eq!((found, lost), (known.clone(), None), "{ends:?}"),
            }
        }
        // Once a successor was asked for, no later end brings the first back.
        let mut requests = vec![start(1, Some("a1")), start(2, None)];
        requests[1].end(200, Failed, "no slot");
        assert!(matches!(owner(&requests), Owner::Lost(_)));
        requests.push(start(3, Some("a3")));
        assert_eq!(owner(&requests), Owner::Known("a3"));
    }

    #[test]
    fn only_what_was_left_undone_is_asked_again() {
        let mut requests = vec![wake(1, How::Result)];
        assert_eq!(unanswered(&requests), Vec::new());
        requests.push(wake(2, How::NoResult));
        let stale = Due::new(Cause::Stale, Vec::new());
        requests[1].due.insert(0, stale);
        let mut again = unanswered(&requests);
        assert_eq!(again, requests[0].due);
        join(&mut again, requests[0].due.clone());
        assert_eq!(again.len(), 1);
    }

    /// Acceptance 3: a red or a conflict of a head that was left is no round of
    /// its own.
    #[test]
    fn a_red_or_a_conflict_counts_only_while_its_head_is_the_steps() {
        let red = |cause| Due {
            head: Some("aa".to_owned()),
            ..Due::new(cause, Vec::new())
        };
        let heads = ["bb".to_owned()];
        assert!(!still_counts(&red(Cause::Red), &heads));
        assert!(!still_counts(&red(Cause::Conflict), &heads));
        assert!(still_counts(&red(Cause::Red), &["aa".to_owned()]));
        assert!(still_counts(&red(Cause::Red), &[]));
        assert_eq!(red(Cause::Red).line(), "due red at aa");
    }

    #[test]
    fn the_name_of_a_file_tells_who_took_what_is_due() {
        for (number, by) in [(1, None), (12, Some(3))] {
            assert_eq!(owed_of(&owed_file(number, by)), Some((number, by)));
        }
        for name in ["owed-1.history", "owed-.json", "owed-1.x.json", "owing-1"] {
            assert_eq!(owed_of(name), None, "{name}");
        }
    }
}
