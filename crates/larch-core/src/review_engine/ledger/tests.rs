//! The check of a ledger (#9710).

#[cfg(test)]
pub mod ledger_tests {
    use super::super::{
        Answer, At, Covered, Entry, Excluded, Inventory, Item, Kind, Ledger, Status, Summary,
        VERSION, bounded,
    };

    const SNAPSHOT: &str = "the snapshot";

    const BODY: &str = "\
## Behavior

Nothing is ever lost.
It holds after a restart,
and a caller gets one answer.

---
As said above.
";

    fn at() -> At {
        At {
            project: "a/app".to_owned(),
            revision: "1".repeat(40),
        }
    }

    fn inventory() -> Inventory<'static> {
        Inventory::new(SNAPSHOT, [at()], [("a/app#1", "Keep all", BODY)])
    }

    fn some(text: &str) -> Answer<String> {
        Answer::Found(vec![text.to_owned()])
    }

    pub fn covered(items: &str, obligations: &[&str]) -> Covered {
        Covered {
            items: items.to_owned(),
            obligations: obligations.iter().map(|it| (*it).to_owned()).collect(),
            excluded: None,
        }
    }

    pub fn excluded(items: &str, kind: Kind) -> Covered {
        Covered {
            excluded: Some(Excluded {
                kind,
                reason: "it demands nothing".to_owned(),
            }),
            ..covered(items, &[])
        }
    }

    /// One gap, `R-<n>` from 1, for each item of `inventory`.
    pub fn each_line(inventory: &Inventory<'_>, snapshot: &str) -> Ledger {
        let id = |at: usize| format!("R-{}", at + 1);
        let entry = |at: usize| Entry {
            id: id(at),
            requirement: "Account for the item".to_owned(),
            status: Status::Gap,
            read_at: Answer::Found(inventory.read_at.iter().take(1).cloned().collect()),
            code_evidence: some("src/lib.rs: symbol is absent"),
            test_evidence: some("tests/fixture.rs: missing assertion"),
            reason: "It is absent.".to_owned(),
        };
        let items = inventory.items().iter().enumerate();
        Ledger {
            version: VERSION,
            snapshot_sha256: snapshot.to_owned(),
            obligations: (0..inventory.items().len()).map(entry).collect(),
            coverage: items
                .map(|(at, item)| covered(&item.id, &[&id(at)]))
                .collect(),
        }
    }

    /// Three lines give one obligation, and the last of them another one too.
    fn ledger() -> Ledger {
        let entry = |id: &str| Entry {
            id: id.to_owned(),
            requirement: "Nothing is lost".to_owned(),
            status: Status::Satisfied,
            read_at: Answer::Found(vec![at()]),
            code_evidence: some("src/keep.rs:4"),
            test_evidence: some("tests/keep.rs:7"),
            reason: String::new(),
        };
        Ledger {
            version: VERSION,
            snapshot_sha256: SNAPSHOT.to_owned(),
            coverage: vec![
                excluded("a/app#1:title", Kind::Context),
                excluded("a/app#1:body:1", Kind::Context),
                covered("a/app#1:body:3-4", &["kept"]),
                covered("a/app#1:body:5", &["kept", "one-answer"]),
                excluded("a/app#1:body:7", Kind::Formatting),
                excluded("a/app#1:body:8", Kind::Context),
            ],
            obligations: vec![entry("kept"), entry("one-answer")],
        }
    }

    /// Acceptance 1 and 2: prose outside any list is accounted for, several lines
    /// give one obligation, and one line gives two.
    #[test]
    fn every_line_is_accounted_for() {
        let inventory = inventory();
        let ids: Vec<&str> = inventory.items().iter().map(|it| it.id.as_str()).collect();
        let line = |number: usize| format!("a/app#1:body:{number}");
        let lines = [1, 3, 4, 5, 7, 8].map(line);
        assert_eq!(ids[0], "a/app#1:title");
        assert_eq!(ids[1..], lines);
        let whole = Summary {
            total: 2,
            satisfied: 2,
            ..Summary::default()
        };
        let ledger = ledger();
        assert_eq!(ledger.check(&inventory), Ok(whole));
        let sources = ledger.sources(&inventory);
        assert_eq!(sources["kept"], lines[1..4]);
        assert_eq!(sources["one-answer"], lines[3..4]);
        // It is read back from its text alone.
        let text = serde_json::to_string(&ledger).expect("text");
        assert_eq!(serde_json::from_str::<Ledger>(&text).expect("read"), ledger);
    }

    /// Acceptance 3: each fault has its name.
    #[test]
    fn a_fault_is_refused_by_name() {
        type Harm = fn(&mut Ledger);
        let harms: [(&str, Harm); 28] = [
            ("version", |it| it.version = 1),
            ("snapshot-binding", |it| it.snapshot_sha256.push('0')),
            ("empty-entries", |it| it.obligations.clear()),
            ("malformed-entry-id entry=notanid", |it| {
                it.obligations[0].id = "not an id".to_owned();
            }),
            ("duplicate-entry-id entry=kept", |it| {
                it.obligations[1].id = "kept".to_owned();
            }),
            ("requirement-line entry=kept", |it| {
                it.obligations[0].requirement.push('\n');
            }),
            ("code-evidence entry=kept", |it| {
                it.obligations[0].code_evidence = Answer::Found(Vec::new());
            }),
            ("test-evidence entry=kept", |it| {
                it.obligations[0].test_evidence = Answer::None(" ".to_owned());
            }),
            ("reason-shape entry=kept", |it| {
                it.obligations[0].reason = "a\rb".to_owned();
            }),
            ("revision entry=kept", |it| {
                let mut other = at();
                other.revision = "2".repeat(40);
                it.obligations[0].read_at = Answer::Found(vec![other]);
            }),
            ("revision entry=kept", |it| {
                it.obligations[0].read_at = Answer::Found(vec![at(), at()]);
            }),
            // What is satisfied has code, a test, and nothing to say against it.
            ("satisfied-evidence entry=kept", |it| {
                it.obligations[0].test_evidence = Answer::None("there is none".to_owned());
            }),
            ("satisfied-evidence entry=kept", |it| {
                it.obligations[0].code_evidence = Answer::Open;
            }),
            ("satisfied-evidence entry=kept", |it| {
                it.obligations[0].read_at = Answer::None("it is nowhere".to_owned());
            }),
            ("satisfied-evidence entry=kept", |it| {
                it.obligations[0].reason = "but for one case".to_owned();
            }),
            ("gap-evidence entry=kept", |it| {
                it.obligations[0].status = Status::Gap;
            }),
            ("gap-evidence entry=kept", |it| {
                it.obligations[0].status = Status::Gap;
                it.obligations[0].reason = "it is lost".to_owned();
                it.obligations[0].test_evidence = Answer::Open;
            }),
            ("not-applicable-shape entry=kept", |it| {
                it.obligations[0].status = Status::NotApplicable;
                it.obligations[0].reason = "it is no demand".to_owned();
            }),
            ("blocked-shape entry=kept", |it| {
                it.obligations[0].status = Status::Blocked;
            }),
            ("coverage-record entry=a/app#1:title", |it| {
                it.coverage[0].obligations.push("kept".to_owned());
            }),
            ("coverage-record entry=a/app#1:title", |it| {
                it.coverage[0].excluded = None;
            }),
            (
                "unknown-obligation entry=a/app#1:body:5 first=other",
                |it| it.coverage[3].obligations[1] = "other".to_owned(),
            ),
            ("duplicate-source-item entry=a/app#1:body:4", |it| {
                it.coverage[3].items = "a/app#1:body:4-5".to_owned();
            }),
            // A demand can't pass as the text's form.
            ("excluded-as-formatting entry=a/app#1:body:8", |it| {
                it.coverage[5] = excluded("a/app#1:body:8", Kind::Formatting);
            }),
            (
                "coverage uncovered=1 unknown=0 first=a/app#1:body:8",
                |it| drop(it.coverage.pop()),
            ),
            // No line is there, or a range begins at a blank one.
            ("coverage uncovered=0 unknown=1 first=a/app#2:title", |it| {
                it.coverage.push(excluded("a/app#2:title", Kind::Context));
            }),
            (
                "coverage uncovered=2 unknown=1 first=a/app#1:body:2-4,a/app#1:body:3,a/app#1:body:4",
                |it| it.coverage[2].items = "a/app#1:body:2-4".to_owned(),
            ),
            ("obligation-without-source entry=one-answer", |it| {
                it.coverage[3].obligations.truncate(1);
            }),
        ];
        let inventory = inventory();
        for (fault, harm) in harms {
            let mut ledger = ledger();
            harm(&mut ledger);
            let violation = ledger.check(&inventory).expect_err(fault);
            assert_eq!(
                violation.to_string(),
                format!("ledger-violation constraint={fault}")
            );
        }
    }

    /// Acceptance 4: a missing test is counted, a blocked obligation leaves the whole
    /// incomplete, and a gap doesn't.
    #[test]
    fn what_is_missing_stays_visible() {
        let mut ledger = ledger();
        let gap = &mut ledger.obligations[0];
        gap.status = Status::Gap;
        gap.reason = "nothing shows it".to_owned();
        gap.test_evidence = Answer::None("no test stops it in between".to_owned());
        let summary = ledger.check(&inventory()).expect("a gap is a finding");
        assert!(summary.is_complete());
        assert_eq!(
            summary.to_string(),
            "2 satisfied=1 gap=1 untested=1 not-applicable=0 blocked=0"
        );
        let blocked = &mut ledger.obligations[1];
        blocked.status = Status::Blocked;
        blocked.reason = "the repository can't be read".to_owned();
        blocked.code_evidence = Answer::Open;
        blocked.test_evidence = Answer::Open;
        let summary = ledger.check(&inventory()).expect("it says so");
        assert_eq!((summary.blocked, summary.is_complete()), (1, false));
        // Somebody says where it applies, or why nobody can.
        ledger.obligations[1].read_at = Answer::None("its project is not named".to_owned());
        assert!(ledger.check(&inventory()).is_ok());
        ledger.obligations[1].read_at = Answer::Open;
        let why = ledger.check(&inventory()).expect_err("nobody says");
        assert_eq!(why.constraint, "revision");
    }

    /// A refusal is one short line, whatever the ledger holds.
    #[test]
    fn a_refusal_is_bounded() {
        let body = "line\n".repeat(500);
        let inventory = Inventory::new(SNAPSHOT, [at()], [("a/app#1", "", body.as_str())]);
        let first = Item {
            id: "a/app#1:body:1".to_owned(),
            text: "line",
            is_layout: false,
        };
        assert_eq!(inventory.items()[0], first);
        let mut ledger = ledger();
        ledger.coverage = vec![excluded(&"é\n x".repeat(500), Kind::Context)];
        let violation = ledger.check(&inventory).expect_err("nothing is covered");
        let line = violation.to_string();
        assert!(
            line.contains(" uncovered=500 unknown=1 first=xxx"),
            "{line}"
        );
        assert!(line.len() < 1_000 && !line.contains('\n'), "{line}");
        assert_eq!(violation.first.len(), 10);
    }

    /// Only what says nothing passes as form: a heading and a fence's text can
    /// demand something.
    #[test]
    fn layout_says_nothing() {
        let body = "\
---
| --- |
<details><br/>
</details>
```rust
# never delete it
[]
```
## Never retry it
```run `x` or not
<!-- keep it -->
<https://forge.test/spec>
<refuse stale input>
#9710 says so
a < b
<b>x</b>
```text must stay
kept
```
";
        let inventory = Inventory::new(SNAPSHOT, [at()], [("a", "Title", body)]);
        let layout = inventory.items().iter().filter(|it| it.is_layout);
        let layout: Vec<&str> = layout.map(|it| it.text).collect();
        assert_eq!(
            layout,
            [
                "---",
                "| --- |",
                "<details><br/>",
                "</details>",
                "```rust",
                "```",
                "```"
            ]
        );
    }

    /// Each criterion gives an obligation, whatever else its lines are.
    #[test]
    fn a_criterion_without_an_obligation_is_refused() {
        let mut inventory = inventory();
        inventory.demand("a/app#1:exit:1", |item| item == "a/app#1:body:3");
        inventory.demand("a/app#1:exit:2", |item| item == "a/app#1:body:8");
        let why = ledger()
            .check(&inventory)
            .expect_err("the second is context");
        assert_eq!(
            why.to_string(),
            "ledger-violation constraint=criterion-without-obligation first=a/app#1:exit:2"
        );
    }

    /// A wrong form is refused by the record that has it.
    #[test]
    fn a_wrong_form_names_its_record() {
        let ledger = serde_json::to_string(&ledger()).expect("a ledger");
        let of = |from: &str, to: &str| {
            assert!(ledger.contains(from), "{from}: {ledger}");
            let why = Ledger::parse(&ledger.replacen(from, to, 1)).expect_err(to);
            why.to_string()
        };
        assert!(Ledger::parse(&ledger).is_ok());
        let why = of("\"status\":\"satisfied\"", "\"status\":\"holds\"");
        assert!(why.contains("constraint=shape entry=kept detail="), "{why}");
        assert!(why.contains("holds"), "{why}");
        let why = of("{\"items\":\"a/app#1:title\"", "{\"item\":\"x\"");
        assert!(why.contains("constraint=shape entry=coverage[0] "), "{why}");
        let why = of("\"version\":2", "\"version\":1");
        assert_eq!(why, "ledger-violation constraint=version");
        let why = of("\"version\":2", "\"version\":2,\"version\":2");
        assert!(why.contains("constraint=json detail="), "{why}");
    }

    /// The driver's text names each status by the word that its answer needs.
    #[test]
    fn the_driver_is_told_the_words_that_are_read() {
        let text =
            include_str!("../../../../../skills/implement-epic/references/v3/grand-driver.md");
        let (_, rest) = text.split_once("how it stands, ").expect("the statuses");
        let (words, _) = rest.split_once(", by evidence").expect("their end");
        let words: Vec<Status> = words
            .split('`')
            .skip(1)
            .step_by(2)
            .map(|word| serde_json::from_str(&format!("\"{word}\"")).expect("a status"))
            .collect();
        assert_eq!(
            words,
            [
                Status::Satisfied,
                Status::Gap,
                Status::NotApplicable,
                Status::Blocked
            ]
        );
    }

    /// What the driver's text says of evidence that stays open is what is taken.
    #[test]
    fn the_driver_is_told_which_evidence_stays_open() {
        let text =
            include_str!("../../../../../skills/implement-epic/references/v3/grand-driver.md");
        let (rest, _) = text.split_once(" stay `open`").expect("the exception");
        let (_, rule) = rest.rsplit_once(". Only the ").expect("its beginning");
        for (status, word) in [
            (Status::Satisfied, "satisfied"),
            (Status::Gap, "gap"),
            (Status::NotApplicable, "not_applicable"),
            (Status::Blocked, "blocked"),
        ] {
            let mut ledger = ledger();
            let entry = &mut ledger.obligations[0];
            entry.status = status;
            entry.code_evidence = Answer::Open;
            entry.test_evidence = Answer::Open;
            "it is not ours".clone_into(&mut entry.reason);
            let taken = ledger.check(&inventory()).is_ok();
            assert_eq!(rule.contains(&format!("`{word}`")), taken, "{word}");
        }
    }

    #[test]
    fn a_long_text_loses_its_middle() {
        assert_eq!(bounded("a\u{1b}b\nc"), "a?b?c");
        let text = bounded(&format!("first {} last", "x".repeat(9_000)));
        assert!(
            text.starts_with("first ") && text.ends_with(" last"),
            "{text}"
        );
        assert_eq!(text.chars().count(), 603);
    }
}
