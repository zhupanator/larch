//! Names, comments and references by the reviewer's id (#9550).
#[cfg(test)]
mod by_reviewer_tests {
    use crate::{
        VendorProgram,
        implement_epic::{
            cost::prices::{Billing, Rate},
            publishing::Kind,
            rounds::IdComment,
        },
        review_engine::{
            call::{CallId, Duty},
            conversation::{Conversation, End, RunsOn, Terms},
            evidence::{AnswerFile, Finding, Findings, Texts, parse_unit, unit_name},
            panel::{ROLES, Setup},
            posted::{
                Answer, Posted, Restored, answer_comments, bundle_comments, conversation_comments,
                for_everyone, marker, parse_marker, public, record_comments, restore,
            },
            record::{read, write},
            subject::{Assignment, Commit, FindingRef, Party, Place, Revision, Unit, WHOLE},
        },
    };

    fn one_comment(answer: &impl Answer) -> Result<String, String> {
        let comments = answer_comments(answer)?;
        assert_eq!(comments.len(), 1);
        Ok(comments.concat())
    }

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
                at: format!("src/a.rs:{number}"),
                older: None,
                text: (*text).to_owned(),
            })
            .collect();
        Findings {
            examined: Vec::new(),
            call,
            setup: Setup {
                cli: VendorProgram::Claude,
                model: "claude-sonnet-5-6".to_owned(),
                effort: Some("high".to_owned()),
            },
            brief: "1".to_owned(),
            revisions: Vec::new(),
            read: Vec::new(),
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
            duty: Duty::Position,
            part: 2,
            ..call("epic-generic", WHOLE)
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
            (part, "position-1-2-epic-generic.md"),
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
                (Duty::Position, WHOLE),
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
            let name = file.to_string();
            let line = marker(&unit, &name);
            assert_eq!(parse_marker(&line), Some((unit, name)), "{line}");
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
        let texts = Texts::of(&restored, []).expect("texts");
        for (record, text) in records.iter().zip(["the wire", "the logs"]) {
            let name = record.reference(1).expect("reference");
            assert_eq!(name.finder, party("epic-data"));
            assert_eq!(texts.resolve(&name).expect("there").text, text);
        }
    }

    /// A saved reference leads to the very answer it was made from.
    #[test]
    fn a_reference_without_its_finding_is_named() {
        let revision = |head: &str| Revision {
            of: "a/app".to_owned(),
            base: Commit::new(&"a".repeat(40)).expect("commit"),
            head: Commit::new(&head.repeat(40)).expect("commit"),
        };
        let mut record = found(call("epic-data", "logs"), &["the logs"]);
        record.revisions = vec![revision("b")];
        let name = record.reference(1).expect("reference");
        let saved = serde_json::to_string(&name).expect("saved");
        let name: FindingRef = serde_json::from_str(&saved).expect("read back");

        let mut reworded = record.clone();
        reworded.findings[0].text = "another".to_owned();
        let mut elsewhere = record.clone();
        elsewhere.revisions = vec![revision("c")];
        let restored = |records: &[&Findings]| {
            let comments: Vec<IdComment> = (1..)
                .zip(records)
                .map(|(id, record)| comment(id, "me", &one_comment(*record).expect("comment")))
                .collect();
            back("a/app#1", &[&record.call], &comments)
        };

        let whole = restored(&[&record, &reworded]);
        let texts = Texts::of(whole.findings.values(), []).expect("texts");
        let source = texts.resolve(&name).expect("the original");
        assert_eq!(
            (source.text, source.revisions),
            ("the logs", &record.revisions[..])
        );

        for left in [&[][..], &[&reworded], &[&elsewhere]] {
            let left = restored(left);
            let texts = Texts::of(left.findings.values(), []).expect("texts");
            let why = texts.resolve(&name).expect_err("the original is gone");
            assert!(
                why.contains("epic-data-1 of assignment logs") && why.contains("missing"),
                "{why}"
            );
        }
    }

    fn comment(id: u32, author: &str, body: &str) -> IdComment {
        IdComment {
            id: id.to_string(),
            author: author.to_owned(),
            body: body.to_owned(),
        }
    }

    /// What `comments` hold of cycle 2, where each of `calls` was answered.
    fn back(subject: &str, calls: &[&CallId], comments: &[IdComment]) -> Restored {
        let mut comments = comments.to_vec();
        for (id, call) in (1_000..).zip(calls) {
            let bodies = conversation_comments(&answered(call)).expect("a conversation");
            comments.push(comment(id, "me", &bodies.concat()));
        }
        restore(subject, &Unit::Epic { cycle: 2 }, &comments, &["me"])
    }

    /// The conversation in which `call` was answered.
    fn answered(call: &CallId) -> Conversation {
        let on = RunsOn {
            setup: found(call.clone(), &[]).setup,
            account: "own".to_owned(),
            billing: Billing::Metered,
        };
        let terms = Terms {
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
        let mut conversation = Conversation::new(call);
        for attempt in 1..=call.attempt {
            let id = CallId {
                attempt,
                ..call.clone()
            };
            conversation.plan(&id, &on).expect("planned");
            conversation.start(&id, terms).expect("started");
            let end = if attempt == call.attempt {
                End::Answered
            } else {
                End::Superseded
            };
            conversation.end(&id, end, None).expect("ended");
        }
        conversation
    }

    /// Five reviewers of one CLI, one of them on two areas, come back from the
    /// comments alone, each under its own name.
    #[test]
    fn the_answers_of_a_round_come_back_from_its_comments() {
        let specialists = [
            "epic-requirements",
            "epic-data",
            "epic-state",
            "epic-security",
            "epic-tests",
        ];
        let mut records: Vec<Findings> = specialists
            .iter()
            .map(|id| found(call(id, "one"), &["```\n/merge\n```", id]))
            .collect();
        records.push(found(call("epic-data", "two"), &["the other area"]));
        let mut stand_in = call("epic-generic-substitute", WHOLE);
        stand_in.stands_for = Some(party("epic-generic"));
        stand_in.attempt = 2;
        records.push(found(stand_in, &[]));
        let comments: Vec<IdComment> = (1..)
            .zip(&records)
            .map(|(id, record)| comment(id, "me", &one_comment(record).expect("comment")))
            .collect();
        let last = &comments.last().expect("the stand-in's").body;
        assert!(
            last.contains("Findings of epic-generic-substitute for epic-generic in round 1"),
            "{last}"
        );

        let calls: Vec<&CallId> = records.iter().map(|it| &it.call).collect();
        let restored = back("a/app#1", &calls, &comments);
        assert_eq!(restored.skipped, [""; 0]);
        assert_eq!(restored.findings.len(), records.len());
        for record in &records {
            assert_eq!(
                restored.findings.get(&AnswerFile::of(&record.call)),
                Some(record)
            );
        }
        // Without its conversation nobody knows whether an answer came too late.
        let unit = Unit::Epic { cycle: 2 };
        let alone = restore("a/app#1", &unit, &comments[..1], &["me"]);
        assert!(alone.findings.is_empty() && alone.skipped[0].contains("is not there"));
        let late = found(call("epic-data", "three"), &["too late"]);
        let body = one_comment(&late).expect("comment");
        let mut second = late.call;
        second.attempt = 2;
        let restored = back("a/app#1", &[&second], &[comment(1, "me", &body)]);
        assert!(restored.findings.is_empty() && restored.skipped[0].contains("was replaced"));
        // Of another cycle there is none.
        let other = restore("a/app#1", &Unit::Epic { cycle: 1 }, &comments, &["me"]);
        assert_eq!(other, Restored::default());
    }

    /// Several files in one comment, or in the few that they fill, come back each by its
    /// name, the newest of a name, and all or none.
    #[test]
    fn files_that_went_together_come_back_apart() {
        let unit = Unit::Epic { cycle: 2 };
        let (path, long) = ("review-1/inputs.json", "a-long-word ".repeat(9000));
        let file = |said: &str| Posted::at(path, format!("{{\n  \"said\": \"{said}\"\n}}\n"));
        let other = Posted::at(
            "review-1/sorted.json",
            format!("{{\"said\": \"{long}\"}}\n"),
        );
        let old = bundle_comments(&unit, &[file("```\\n/merge <!-- x")]).expect("one");
        let new = bundle_comments(&unit, &[file("new"), other.clone()]).expect("several");
        assert!(old.len() == 1 && new.len() > 1, "{}", new.len());
        assert!(!old[0].contains("\n/merge"), "{}", old[0]);
        let all: Vec<IdComment> = (1..)
            .zip(old.iter().chain(&new))
            .map(|(id, body)| comment(id, "me", body))
            .collect();
        let back = restore("a/app#1", &unit, &all, &["me"]);
        assert_eq!(back.files.len(), 2);
        for one in [&file("new"), &other] {
            assert_eq!(back.has(one), Ok(true));
        }
        // A stop between two of the comments.
        let cut = restore("a/app#1", &unit, &all[..all.len() - 1], &["me"]);
        assert_eq!(cut.has(&other), Ok(false));
        assert_eq!(cut.has(&file("```\\n/merge <!-- x")), Ok(true));
        // Nobody else's counts.
        assert_eq!(restore("a/app#1", &unit, &all, &["you"]).files.len(), 0);
    }

    /// An ordinary file or branch can have a name that looks like a key. It is posted, and
    /// comes back as it was. In a text the same is no name.
    #[test]
    fn a_files_name_that_looks_like_a_key_is_posted() {
        const NAME: &str = "docs/task-background-processing-notes.md";
        let unit = Unit::Epic { cycle: 2 };
        for name in [
            NAME.to_owned(),
            format!("{NAME} caf\u{e9} \u{1f600} \"\\n\" \n"),
        ] {
            let value = serde_json::json!({
                "changes": [{"branch": name, "source": name, "target": name}],
                "texts": [{"name": name}],
                "parts": [[{"path": name}]],
                "paths": ["src/a.rs", name],
            });
            let text = serde_json::to_string_pretty(&value).expect("JSON") + "\n";
            let file = Posted::at("review-1/inputs.json", text);
            let bodies = bundle_comments(&unit, std::slice::from_ref(&file)).expect("posted");
            let back = restore("a/app#1", &unit, &[comment(1, "me", &bodies[0])], &["me"]);
            assert_eq!(back.has(&file), Ok(true), "{name}");
        }
        let said = Posted::at(
            "review-1/inputs.json",
            format!("{{\"said\": \"{NAME}\"}}\n"),
        );
        bundle_comments(&unit, &[said]).expect_err("a text");
    }

    /// Of a claim about security only its number is for everyone.
    #[test]
    fn what_tells_of_security_goes_by_name() {
        let claims = r#"{"claims": [{"id": "B001", "text": "it is slow"}, {"id": "B002", "text": "an attacker steals the credential"}]}"#;
        let file = Posted::at("review-1/sorted.json", claims.to_owned());
        let everyone = |files: &[&Posted]| {
            for_everyone(files.iter().copied().cloned().collect(), &|_| false).expect("JSON")
        };
        let shown = everyone(&[&file]).remove(0);
        assert!(shown.name.ends_with(&file.name) && shown.name != file.name);
        assert_eq!(shown.text, "[\"B002\"]\n");
        // So do the judge's word on a group or a claim in it, and the owner's on a repair.
        for (text, name) in [
            (
                r#"{"same": [{"claim": "B005", "of": "B003", "why": "one place", "was": {"decided": {"fact": "an attacker gets in"}}}]}"#,
                "B005",
            ),
            (
                r#"{"sorting": [{"claims": ["B003"], "outcome": {"decided": {"fact": "an attacker gets in"}}}]}"#,
                "B003",
            ),
            (
                r#"{"due": [{"cause": {"item": "R1-B004"}}], "answers": [{"fixed": {"change": "no attacker gets in"}}]}"#,
                "R1-B004",
            ),
            // What came of something kept is private in any words.
            (
                r#"{"claims": [{"id": "B006", "kept": true, "texts": ["x"]}]}"#,
                "B006",
            ),
            (
                r#"{"known": [{"claim": {"place": {}, "claim": "B007"}, "kept": true}]}"#,
                "B007",
            ),
            // What a reviewer says of a job, a conflict, a demanded check or an
            // obligation has no name of its own.
            (
                r#"{"verdicts": [{"cause": {"job": "build"}, "done": false, "why": "an attacker gets in"}]}"#,
                "a check",
            ),
            (
                r#"{"verdicts": [{"cause": {"conflict": "abc"}, "done": true, "why": "no attacker gets in"}]}"#,
                "a check",
            ),
            (
                r#"{"lists": {"holds": false, "why": "an attacker gets in"}, "words": []}"#,
                "a check",
            ),
            (
                r#"{"lists": {"holds": true, "why": "x"}, "words": [{"holds": false, "why": "an attacker gets in"}]}"#,
                "a check",
            ),
            (
                r#"{"examined": [{"what": {"requirement": "R1"}, "result": {"no": {"why": "an attacker gets in"}}}]}"#,
                "a check",
            ),
        ] {
            let one = Posted::at("review-1/sorted.json", text.to_owned());
            assert_eq!(everyone(&[&one])[0].text, format!("[\"{name}\"]\n"));
        }
        // The name of a job or of an obligation tells of no claim.
        for text in [
            r#"{"verdicts": [{"cause": {"job": "security scan"}, "done": true, "why": "it passes"}]}"#,
            r#"{"examined": [{"what": {"requirement": "an attacker is refused"}, "result": {"yes": {"evidence": []}}}]}"#,
        ] {
            let one = Posted::at("review-1/checked.json", text.to_owned());
            assert_eq!(everyone(&[&one])[0], one);
        }
        // What came before stays, and what follows tells of it in any words.
        let at = |path: &str, text: &str| Posted::at(path, text.to_owned());
        let later = at("review-2/repairs-1.json", r#"{"why": "the check is back"}"#);
        let twice = Posted {
            name: file.name.replace("review-1", "review-2"),
            ..file.clone()
        };
        let before = at(
            "review-1/gaps.json",
            r#"{"read": ["SECURITY.md"], "why": "x"}"#,
        );
        let all = everyone(&[&before, &twice, &later]);
        assert_eq!(all[0], before);
        assert!(all[1..].iter().all(|it| it.text == shown.text), "{all:?}");
        let unit = Unit::Epic { cycle: 2 };
        let bodies = bundle_comments(&unit, std::slice::from_ref(&shown)).expect("one");
        let back = restore("a/app#1", &unit, &[comment(1, "me", &bodies[0])], &["me"]);
        assert_eq!((back.has(&shown), back.has(&file)), (Ok(true), Ok(false)));
        let quiet = Posted::at(
            "review-1/sorted.json",
            claims.replace("an attacker steals the credential", "ok"),
        );
        assert_eq!(everyone(&[&quiet]), [quiet]);
    }

    #[test]
    fn a_comment_that_does_not_count_is_told() {
        let record = found(call("epic-data", WHOLE), &["first"]);
        let mut later = record.clone();
        later.findings[0].text = "second".to_owned();
        let body = one_comment(&record).expect("comment");
        let cut = &body[..body.len() - 5];
        let foreign = body.replace("a/app#1", "a/app#2");
        let comments = [
            comment(1, "someone", &one_comment(&later).expect("comment")),
            comment(2, "me", cut),
            comment(3, "me", &foreign),
            comment(
                4,
                "me",
                "<!-- implement-epic:@cycle-2:findings-1-codex.md -->\n",
            ),
            comment(6, "me", &one_comment(&later).expect("comment")),
            comment(5, "me", &body),
        ];
        let restored = back("a/app#1", &[&record.call], &comments);
        let file = AnswerFile::of(&record.call);
        assert_eq!(restored.findings.get(&file), Some(&record));
        let said = [
            "by someone",
            "is cut",
            "is another record",
            "an earlier comment",
        ];
        assert_eq!(restored.skipped.len(), said.len(), "{:?}", restored.skipped);
        for (line, says) in restored.skipped.iter().zip(said) {
            assert!(line.contains(says), "{line}");
        }
    }

    /// Redacting would cut the finding at the mark, or leave what follows it in
    /// the next field.
    #[test]
    fn an_answer_with_a_private_keys_begin_mark_is_refused_whole() {
        let mark = format!("-----BEGIN {} KEY-----", "PRIVATE");
        let body = "bm90IGEga2V5";
        let end = mark.replace("BEGIN", "END");
        let clean = found(call("epic-security", WHOLE), &["first", "second"]);
        for (title, text, says) in [
            (
                mark.clone(),
                body.to_owned(),
                "finding 2: its title's line 1",
            ),
            (
                "A key".to_owned(),
                format!("see\n{mark}\n{body}\nand the rest"),
                "finding 2: its text's line 2",
            ),
            (
                "A key".to_owned(),
                format!("it prints {mark}\n{body}\n{end}\n"),
                "finding 2: its text's line 1",
            ),
        ] {
            let mut record = clean.clone();
            record.findings[1].title = title;
            record.findings[1].text = text;
            let whys = [
                public(&record).expect_err("refused").to_string(),
                one_comment(&record).expect_err("not posted"),
                write(&record).expect_err("not kept"),
            ];
            for why in whys {
                assert!(why.contains(says) && !why.contains(body), "{why}");
            }
            // One that got there another way doesn't count.
            let posted = (one_comment(&clean).expect("comment")).replace("second", &mark);
            let restored = back("a/app#1", &[&clean.call], &[comment(1, "me", &posted)]);
            assert!(restored.findings.is_empty() && restored.skipped.len() == 1);
        }
    }

    #[test]
    fn an_answer_is_kept_and_posted_in_one_public_form() {
        let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        let record = found(call("epic-security", WHOLE), &[&format!("it logs {token}")]);
        let why = one_comment(&record).expect_err("a secret");
        assert!(
            why.contains("public form") && !why.contains(&token),
            "{why}"
        );
        let public = public(&record).expect("public");
        assert!(!public.findings[0].text.contains(&token));
        let body = one_comment(&public).expect("comment");
        let restored = back("a/app#1", &[&record.call], &[comment(1, "me", &body)]);
        let texts = Texts::of(restored.findings.values(), []).expect("texts");
        let name = public.reference(1).expect("reference");
        let source = texts.resolve(&name).expect("there");
        assert_eq!(source.text, public.findings[0].text);
    }

    /// A name that looks like a key stays, and a key in a text goes.
    #[test]
    fn a_subjects_name_is_no_secret() {
        const SUBJECT: &str = "acme/flask-admin-dashboard-service#3";
        const AREA: &str = "flask-admin-dashboard-service";
        // A text may hold the very spelling that such a name gets.
        let mut record = found(call("epic-security", AREA), &["it reads \\u002d as -"]);
        record.call.place.subject = SUBJECT.to_owned();
        let commit = Commit::new(&"a".repeat(40)).expect("commit");
        record.revisions = vec![Revision {
            of: format!("acme/ghp_{}", "a1B2c3D4e5".repeat(4)),
            base: commit.clone(),
            head: commit,
        }];
        assert_eq!(public(&record).as_ref(), Ok(&record));
        let body = one_comment(&record).expect("comment");
        // What the forge's adapter does.
        let body = crate::redact_issue_text_outbound(&body).expect("redacted");
        let restored = back(SUBJECT, &[&record.call], &[comment(1, "me", &body)]);
        assert_eq!(restored.skipped, [""; 0]);
        assert_eq!(restored.findings.values().collect::<Vec<_>>(), [&record]);
    }

    /// A long record takes several comments, and is read whole or not at all.
    #[test]
    fn a_record_longer_than_a_comment_comes_back_whole() {
        let ticks = "`".repeat(70_000);
        let long = format!("{}```\n/merge\n{ticks}", "é — a line\n".repeat(9_000));
        let record = found(call("epic-security", WHOLE), &[&long, "short"]);
        let bodies = answer_comments(&record).expect("comments");
        assert!(bodies.len() > 1);
        assert!(bodies.iter().all(|body| body.len() <= 65_536));
        let mut posted: Vec<_> = (1..)
            .zip(&bodies)
            .map(|(id, body)| comment(id, "me", body))
            .collect();
        posted.push(comment(98, "me", &bodies[0]));
        let read = |posted: &[_]| back("a/app#1", &[&record.call], posted);
        let whole = read(&posted);
        assert_eq!(whole.skipped, [""; 0]);
        assert_eq!(whole.findings.values().collect::<Vec<_>>(), [&record]);
        let cut = read(&posted[1..posted.len() - 1]);
        assert!(cut.findings.is_empty());
        assert!(cut.skipped[0].contains("part 1 of"), "{:?}", cut.skipped);
        posted[1].author = "someone".to_owned();
        assert!(read(&posted).findings.is_empty());
    }

    /// Cut in two, a secret shows in neither part.
    #[test]
    fn a_secret_that_two_parts_share_is_not_posted() {
        let token = format!("ghp_{}", "a1B2c3D4e5".repeat(4));
        for before in (63_000..65_500).step_by(20) {
            let text = format!("{} {token} {}", "é ".repeat(before / 3), "b ".repeat(5_000));
            let record = found(call("epic-security", WHOLE), &[&text]);
            let why = record_comments(&record, "acme/app").expect_err("a secret");
            assert!(why.contains("public form") && !why.contains(&token));
        }
    }
}
