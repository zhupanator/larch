//! The check of a ledger (#9710).

#[cfg(test)]
pub mod ledger_tests {
    use super::super::{
        Answer, At, Covered, Entry, Excluded, Inventory, Item, Kind, Ledger, Status, Summary,
        VERSION, is_layout,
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
            read_at: inventory.read_at.iter().take(1).cloned().collect(),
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
            read_at: vec![at()],
            code_evidence: some("src/keep.rs:4"),
            test_evidence: some("tests/keep.rs:7"),
            reason: String::new(),
        };
        Ledger {
            version: VERSION,
            snapshot_sha256: SNAPSHOT.to_owned(),
            coverage: vec![
                excluded("a/app#1:title", Kind::Context),
                excluded("a/app#1:body:1", Kind::Formatting),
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
                it.obligations[0].read_at[0].revision = "2".repeat(40);
            }),
            ("revision entry=kept", |it| {
                it.obligations[0].read_at.push(at());
            }),
            // What is satisfied has code, a test, and nothing to say against it.
            ("satisfied-evidence entry=kept", |it| {
                it.obligations[0].test_evidence = Answer::None("there is none".to_owned());
            }),
            ("satisfied-evidence entry=kept", |it| {
                it.obligations[0].code_evidence = Answer::Open;
            }),
            ("satisfied-evidence entry=kept", |it| {
                it.obligations[0].read_at.clear();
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
    }

    /// A refusal is one short line, whatever the ledger holds.
    #[test]
    fn a_refusal_is_bounded() {
        let body = "line\n".repeat(500);
        let inventory = Inventory::new(SNAPSHOT, [at()], [("a/app#1", "", body.as_str())]);
        let first = Item {
            id: "a/app#1:body:1".to_owned(),
            text: "line",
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

    #[test]
    fn layout_says_nothing() {
        for text in [
            "## A heading",
            "---",
            "```rust",
            "| --- |",
            "<!-- x -->",
            "</details>",
        ] {
            assert!(is_layout(text), "{text}");
        }
        for text in ["#9710 says so", "- x", "a < b", "< b", "<b>x</b>", "| a |"] {
            assert!(!is_layout(text), "{text}");
        }
    }
}
