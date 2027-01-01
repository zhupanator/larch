#[cfg(test)]
mod short_tests {
    use super::super::{END, is_short, of};
    use crate::implement_epic::{
        handback::{
            Verdict,
            recording::{Move, known_count, make},
            remainder::Left,
            v2::{OwnerHandbackV2, parse_owner_v2},
        },
        landed::left,
        ops::RunLists,
        table::{StateTable, Step, StepKind, StepState},
    };

    const HEAD: &str = "3333333333333333333333333333333333333333";

    fn read(lines: &str) -> Result<OwnerHandbackV2, String> {
        parse_owner_v2(&format!("handback: 3\n{lines}{END}\n"), "a")
    }

    fn agreed() -> String {
        format!("request: a.2\nstep: a\nverdict: agreed\nmr: a/app#7\nhead: {HEAD}\nblocking: 1\n")
    }

    #[test]
    fn what_is_left_out_has_its_default() {
        let short = read(&agreed()).expect("short");
        let long = format!(
            "step: a\nverdict: agreed\nmr: a/app#7\nhead: {HEAD}\nmerged: -\nlanding: -\ndone_by: -\nred_after: 0\nrisk: -\nreviewers: -\ncontested: 0\nsettled: -\nrounds: 0\nblocking: 1\nother: -\ncapped: 0\ndecided_alone: 0\nnext: -\nleft: none\n"
        );
        assert!(!is_short(&long));
        let mut want = parse_owner_v2(&long, "a").expect("long");
        assert_eq!(want.request, None);
        want.request = Some("a.2".to_owned());
        // It says nothing of what is left, which isn't to say that nothing is.
        assert_eq!(
            std::mem::replace(&mut want.left, Left::Unsaid),
            Left::Nothing
        );
        assert_eq!(short, want);
        let says = read(&format!("{}left: none\n", agreed())).expect("says");
        assert_eq!(says.left, Left::Nothing);
        // What larch itself writes: the long form made short, and read again.
        let made = of("a.2", &long).expect("made");
        assert_eq!(made.lines().count(), 8, "{made}");
        assert_eq!(parse_owner_v2(&made, "a").expect("read"), want);
    }

    #[test]
    fn a_cut_at_any_place_is_refused() {
        let whole = format!("handback: 3\n{}found: a bug\n{END}\n", agreed());
        parse_owner_v2(&whole, "a").expect("whole");
        for cut in 1..whole.len() {
            assert!(parse_owner_v2(&whole[..cut], "a").is_err(), "{cut}");
        }
        assert!(parse_owner_v2(&(whole + "left: more\n"), "a").is_err());
    }

    #[test]
    fn an_unknown_count_is_no_zero() {
        let short = read(&(agreed() + "rounds: unknown\ndecided_alone: unknown\n")).expect("read");
        assert!(short.is_unknown("rounds") && !short.is_unknown("capped"));
        let mut step = Step::new("a", StepKind::Issue, Some("a/app#2"));
        step.state = StepState::Doing;
        step.rounds = 2;
        let mut table = StateTable::new(vec![step]);
        make(&mut table, &mut RunLists::default(), &short, &Move::Fields).expect("made");
        let row = table.get("a").expect("a");
        assert_eq!((row.rounds, row.decided_alone), (2, None));
        assert!(row.note.contains("counts unknown: rounds decided_alone"));
        let why = read(&(agreed() + "risk: unknown\n")).expect_err("no count");
        assert!(why.contains("only a count"), "{why}");
        assert!(read(&(agreed() + "rounds:\n")).is_err());
    }

    /// What was known stays, and what one hand-back couldn't tell stays unknown,
    /// whatever a later one says or leaves out.
    #[test]
    fn an_unknown_count_takes_nothing_away() {
        let mut step = Step::new("a", StepKind::Issue, Some("a/app#2"));
        step.state = StepState::Doing;
        step.decided_alone = Some(2);
        let mut table = StateTable::new(vec![step]);
        let mut row = |lines: &str| {
            let short = read(&(agreed() + lines)).expect("read");
            make(&mut table, &mut RunLists::default(), &short, &Move::Fields).expect("made");
            table.get("a").expect("a").clone()
        };
        let unknown = "decided_alone: unknown\ncapped: unknown\nred_after: unknown\n";
        let after = row(unknown);
        assert_eq!(after.decided_alone, Some(2));
        assert_eq!(left(&after), ["capped:unknown", "alone:2", "alone:unknown"]);
        let note = "counts unknown: red_after capped decided_alone";
        assert_eq!(after.note, note);
        let after = row("decided_alone: 3\ncapped: 1\n");
        let want = ["capped:1", "capped:unknown", "alone:3", "alone:unknown"];
        assert_eq!(left(&after), want);
        assert_eq!(after.note, note);
        assert_eq!(known_count(&after, "capped", 1), Some(1));
        assert_eq!(known_count(&after, "capped", 0), None);
        assert_eq!(known_count(&after, "rounds", 0), Some(0));
    }

    /// The words of a note that no hand-back of this form wrote stay.
    #[test]
    fn a_long_hand_back_leaves_the_note_alone() {
        let mut step = Step::new("a", StepKind::Issue, Some("a/app#2"));
        step.state = StepState::Doing;
        step.note = "counts unknown: rounds; counts unknown: ask them".to_owned();
        let note = step.note.clone();
        let mut table = StateTable::new(vec![step]);
        for unknown in ["", "other: unknown\n"] {
            let mut given = read(&(agreed() + unknown)).expect("read");
            if unknown.is_empty() {
                given.request = None;
            }
            make(&mut table, &mut RunLists::default(), &given, &Move::Fields).expect("made");
            let now = &table.get("a").expect("a").note;
            if unknown.is_empty() {
                assert_eq!(*now, note);
            } else {
                assert!(now.contains("counts unknown: ask them"), "{now}");
                assert!(now.contains("counts unknown: rounds other"), "{now}");
            }
        }
    }

    #[test]
    fn more_names_what_is_next_and_no_other_verdict_does() {
        let more = "request: a.2\nstep: a\nverdict: more\n";
        let why = read(more).expect_err("no phase");
        assert!(why.contains("successor's phase"), "{why}");
        let next = read(&format!("{more}next: round 2 check\n")).expect("more");
        assert_eq!(next.owner.verdict, Verdict::More);
        assert!(next.next.is_some());
        assert!(read(&(agreed() + "next: first review\n")).is_err());
    }

    #[test]
    fn a_hand_back_names_its_form_and_its_request() {
        for (lines, want) in [
            ("handback: 4\n".to_owned() + &agreed(), "has the form `4`"),
            (agreed(), "doesn't begin with"),
            (
                "handback: 3\nstep: a\nverdict: more\n".to_owned(),
                "names no `request`",
            ),
            (
                "handback: 3\nhandback: 3\n".to_owned() + &agreed(),
                "stands twice",
            ),
            (
                "handback: 3\n".to_owned() + &agreed() + "request: a.3\n",
                "duplicate",
            ),
            (
                "handback: 3\n".to_owned() + &agreed() + "extra: 1\n",
                "unknown key",
            ),
            (
                "handback: 3\nrequest: a.1\nstep: a\n".to_owned(),
                "missing key `verdict`",
            ),
        ] {
            let text = format!("{lines}{END}\n");
            let why = super::super::long(&text, &["step", "verdict"])
                .and_then(|_| parse_owner_v2(&text, "a").map(drop))
                .expect_err(want);
            assert!(why.contains(want), "{why}");
        }
    }
}
