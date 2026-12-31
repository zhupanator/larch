//! Names, comments and references by the reviewer's id (#9550).
#[cfg(test)]
mod by_reviewer_tests {
    use crate::{
        VendorProgram,
        implement_epic::publishing::Kind,
        review_engine::{
            call::{CallId, Duty},
            evidence::{
                AnswerFile, Finding, Findings, ShortId, Texts, WHOLE, conversation_dir, marker,
                parse_marker, parse_unit, unit_name,
            },
            panel::{ROLES, Setup},
            record::{read, write},
            subject::{Assignment, Party, Place, Unit},
        },
    };

    fn party(id: &str) -> Party {
        Party::new(id).expect("party")
    }

    fn call(reviewer: &str, assignment: &str) -> CallId {
        CallId {
            place: Place {
                subject: "a/app#1".to_owned(),
                unit: Unit::Epic { cycle: 2 },
                round: 1,
            },
            reviewer: party(reviewer),
            stands_for: None,
            assignment: Assignment::new(assignment).expect("assignment"),
            duty: Duty::Search,
            part: 1,
            attempt: 1,
        }
    }

    fn found(call: CallId, texts: &[&str]) -> Findings {
        let findings = (1..)
            .zip(texts)
            .map(|(number, text)| Finding {
                number,
                title: format!("Finding {number}"),
                text: (*text).to_owned(),
            })
            .collect();
        Findings {
            call,
            setup: Setup {
                cli: VendorProgram::Claude,
                model: "claude-sonnet-5-6".to_owned(),
                effort: Some("high".to_owned()),
            },
            brief: "1".to_owned(),
            revisions: Vec::new(),
            findings,
        }
    }

    #[test]
    fn every_answer_has_one_name_that_reads_back() {
        let stands = |mut call: CallId, role: &str| {
            call.stands_for = Some(party(role));
            call
        };
        let part = CallId {
            duty: Duty::Sort,
            part: 2,
            ..call("epic-judge", WHOLE)
        };
        for (call, name) in [
            (call("epic-data", WHOLE), "findings-1-epic-data.md"),
            (
                call("epic-data", "wire-forms"),
                "findings-1-epic-data.wire-forms.md",
            ),
            (
                stands(call("epic-generic-substitute", WHOLE), "epic-generic"),
                "findings-1-epic-generic-substitute.for.epic-generic.md",
            ),
            (
                stands(call("epic-generic-substitute", "for"), "epic-generic"),
                "findings-1-epic-generic-substitute.for.for.epic-generic.md",
            ),
            (part, "sort-1-2-epic-judge.md"),
        ] {
            let file = AnswerFile::of(&call);
            assert_eq!(file.to_string(), name);
            assert_eq!(AnswerFile::parse(name), Some(file));
        }
        // Another attempt gives the same answer's file.
        let mut second = call("epic-data", WHOLE);
        second.attempt = 2;
        assert_eq!(
            AnswerFile::of(&second),
            AnswerFile::of(&call("epic-data", WHOLE))
        );
    }

    #[test]
    fn a_name_of_another_form_is_no_answers() {
        for name in [
            "findings-1.md",
            "findings-1-codex.md",
            "findings-1-epic.md",
            "findings-1-epic-data",
            "findings-01-epic-data.md",
            "findings-0-epic-data.md",
            "findings-1-1-epic-data.md",
            "findings-1-epic-data.whole.md",
            "findings-1-epic-data.for.nobody.md",
            "findings-1-epic-data.a.b.md",
            "findings-1-epic-data..md",
            "session-epic-data.md",
        ] {
            assert_eq!(AnswerFile::parse(name), None, "{name}");
        }
        // No name of this protocol is one of protocol 2's.
        for role in ROLES {
            for (duty, assignment) in [
                (Duty::Search, WHOLE),
                (Duty::Sort, WHOLE),
                (Duty::Discuss, "interfaces"),
            ] {
                let mut call = call(role.id, assignment);
                call.duty = duty;
                let name = AnswerFile::of(&call).to_string();
                assert_eq!(Kind::of(&name), None, "{name}");
            }
        }
    }

    #[test]
    fn a_marker_names_the_review_and_the_file() {
        let check = "r-1.2".to_owned();
        for (unit, name) in [
            (Unit::Child { step: "s1".into() }, "s1"),
            (Unit::Epic { cycle: 2 }, "@cycle-2"),
            (
                Unit::Repairs {
                    cycle: 1,
                    check: check.clone(),
                },
                "@repairs-1.r-1.2",
            ),
            (
                Unit::Resolution {
                    check: check.clone(),
                },
                "@resolution.r-1.2",
            ),
            (Unit::Closing { check }, "@closing.r-1.2"),
        ] {
            assert_eq!(unit_name(&unit), name);
            let file = AnswerFile::of(&call("epic-data", "wire-forms"));
            let line = marker(&unit, &file);
            assert_eq!(parse_marker(&line), Some((unit, file)), "{line}");
        }
        for name in [
            "",
            "@",
            "@cycle-0",
            "@cycle-x",
            "@other.x",
            "@closing.",
            "a b",
        ] {
            assert_eq!(parse_unit(name), None, "{name}");
        }
    }

    #[test]
    fn a_stand_in_works_in_the_directory_of_whom_it_stands_for() {
        let assignment = Assignment::new(WHOLE).expect("assignment");
        let unit = Unit::Child { step: "s1".into() };
        assert_eq!(
            conversation_dir(&unit, &party("child-generic"), &assignment),
            std::path::Path::new("s1/child-generic/whole")
        );
    }

    #[test]
    fn a_short_id_ends_at_its_last_hyphen() {
        let id = ShortId::parse("child-requirements-12").expect("id");
        assert_eq!((id.finder.as_str(), id.number), ("child-requirements", 12));
        assert_eq!(id.to_string(), "child-requirements-12");
        for text in [
            "epic-requirements",
            "Epic-1",
            "epic-data-0",
            "epic-data-01",
            "-1",
            "7",
        ] {
            ShortId::parse(text).expect_err(text);
        }
    }

    /// One reviewer has two areas in one round and numbers both from 1.
    #[test]
    fn two_assignments_keep_their_findings_apart() {
        let records = [
            found(call("epic-data", "wire-forms"), &["the wire"]),
            found(call("epic-data", "logs"), &["the logs", "more"]),
        ];
        // As they come back from their comments.
        let restored = records.each_ref().map(|record| {
            let text = write(record).expect("written");
            read::<Findings>("a comment", Some(&text), &record.call)
                .expect("read")
                .expect("there")
        });
        assert_eq!(restored, records);
        let texts = Texts::of(&restored).expect("texts");
        for (record, text) in records.iter().zip(["the wire", "the logs"]) {
            let name = record.reference(1);
            assert_eq!(name.finder, party("epic-data"));
            assert_eq!(texts.resolve(&name).expect("there").text, text);
        }
        let place = &records[0].call.place;
        let select = |text: &str| texts.select(place, &ShortId::parse(text).expect("id"));
        let why = select("epic-data-1").expect_err("two have it");
        assert!(why.contains("wire-forms") && why.contains("logs"), "{why}");
        assert_eq!(select("epic-data-2"), Ok(&records[1].reference(2)));
        let why = select("epic-state-1").expect_err("none has it");
        assert!(why.contains("epic-state-1 is no finding"), "{why}");
    }

    #[test]
    fn a_reference_without_its_finding_is_named() {
        let record = found(call("epic-data", "logs"), &["the logs"]);
        let name = record.reference(1);
        let why = (Texts::default().resolve(&name)).expect_err("removed");
        assert!(
            why.contains("epic-data-1 of assignment logs") && why.contains("missing"),
            "{why}"
        );
        let mut other = record.clone();
        other.call.attempt = 2;
        assert!(Texts::of([&record, &other]).is_ok(), "the same text");
        other.findings[0].text = "another".to_owned();
        let why = Texts::of([&record, &other]).expect_err("two texts");
        assert!(why.contains("two different texts"), "{why}");
    }
}
