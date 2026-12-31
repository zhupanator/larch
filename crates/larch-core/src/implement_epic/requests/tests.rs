#[cfg(test)]
mod requests_tests {
    use super::super::*;

    fn request(number: u32) -> Request {
        let of = ("run-1", 2, "key");
        Request::start(of, ("s1", number, "owner"), Cause::Begin, 100)
    }

    fn given(number: u32) -> Request {
        Request {
            launch: Some(Launch::default()),
            given: Some(110),
            ..request(number)
        }
    }

    fn acknowledged(number: u32, agent: &str) -> Request {
        Request {
            acknowledged: Some(Acknowledged {
                at: 120,
                agent: agent.to_owned(),
            }),
            ..given(number)
        }
    }

    #[test]
    fn a_request_reads_back_as_it_was_written() {
        let whole = acknowledged(3, "a1");
        assert_eq!(Request::parse(&whole.render().expect("text")), Ok(whole));
        let text = request(1).render().expect("text");
        for (from, to, why) in [
            ("\"version\": 1", "\"version\": 2", "version 2 is not 1"),
            ("\"start\"", "\"wake\"", "any other request names one"),
            ("\"made\"", "\"mode\"", "unknown field `mode`"),
        ] {
            let refused = Request::parse(&text.replace(from, to)).expect_err("refused");
            assert!(refused.contains(why), "{refused}");
        }
        assert_eq!(Request::number_of(&Request::file(12)), Some(12));
        assert_eq!(Request::number_of("request-1.json.tmp"), None);
        assert_eq!(Request::named("s1.12"), Some(("s1", 12)));
    }

    /// Acceptance 2 of #9739: only the request's own agent, and its own answer,
    /// tell how it stands.
    #[test]
    fn a_request_stands_by_its_own_evidence() {
        let running = || Seen::Running("a1".to_owned());
        let ended = || Seen::Ended("a1".to_owned());
        let unread = || Seen::Unread("x".to_owned());
        let ready = Request {
            given: None,
            ..given(1)
        };
        let known = acknowledged(1, "a1");
        for (request, seen, back, stands) in [
            (&request(1), running(), Back::Read, Stands::Unprepared),
            (&ready, Seen::Nothing, Back::Nothing, Stands::Ready),
            (&given(1), Seen::Nothing, Back::Nothing, Stands::Unconfirmed),
            (&given(1), unread(), Back::Nothing, Stands::Unconfirmed),
            (&known, running(), Back::Nothing, Stands::Live),
            (&known, running(), Back::Unrecorded, Stands::Returned),
            (&known, running(), Back::Read, Stands::Leaving),
            (&known, ended(), Back::Read, Stands::Done),
            (&known, running(), Back::Refused, Stands::Leaving),
            (&known, ended(), Back::Refused, Stands::NoResult),
            (&known, ended(), Back::Nothing, Stands::NoResult),
            (
                &known,
                unread(),
                Back::Read,
                Stands::Uncertain("x".to_owned()),
            ),
        ] {
            assert_eq!(request.stands(&seen, back), stands, "{seen:?} {back:?}");
        }
        let lost = known.stands(&Seen::Nothing, Back::Nothing);
        assert!(matches!(lost, Stands::Uncertain(_)), "{lost:?}");
    }

    #[test]
    fn a_step_keeps_the_agent_of_its_newest_acknowledged_start() {
        let mut requests = vec![acknowledged(1, "a1"), acknowledged(2, "a2"), given(3)];
        assert_eq!(owner_of(&requests).map(|(_, agent)| agent), Some("a2"));
        // Only the failures in a row, of this session, count.
        assert_eq!(failed_starts(&requests, 2), 0);
        requests[1].end(1, How::NoResult, "-");
        requests[2].end(1, How::Failed, "-");
        assert_eq!(failed_starts(&requests, 2), 1);
        assert_eq!(failed_starts(&requests, 3), 0);
        // A wake that failed is no failed start.
        let mut wake = given(4);
        wake.channel = Channel::Wake;
        wake.end(1, How::Failed, "-");
        requests.push(wake);
        assert_eq!(failed_starts(&requests, 2), 1);
    }

    #[test]
    fn a_request_counts_for_the_strongest_of_what_is_due() {
        let mut one = request(1);
        assert_eq!(one.reason(), Reason::Judgment);
        for (cause, reason) in [
            (Cause::Position, Reason::Position),
            (Cause::Unblocked, Reason::Position),
            (Cause::Red, Reason::Repair),
        ] {
            one.due.push(Due {
                cause,
                evidence: Vec::new(),
            });
            assert_eq!(one.reason(), reason);
        }
    }

    #[test]
    fn a_damaged_count_is_named_and_never_left_out() {
        assert_eq!(counts(""), Ok(Vec::new()));
        assert_eq!(
            counts("t\taction\tstart\ts1.1\nt\towner\n"),
            Err("line 2 is damaged".to_owned())
        );
    }
}
