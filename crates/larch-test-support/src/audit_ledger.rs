//! A ledger of an audit whose judgment doesn't matter.

use larch_core::{
    AuditSnapshot, audit_inventory, audit_snapshot_sha256,
    review_engine::ledger::{Answer, At, Covered, Entry, Ledger, Status, VERSION},
};

/// One obligation `R-<nnnn>`, from 0, for each item of `snapshot`: the first
/// `gaps` are gaps without a test, the others hold.
#[must_use]
pub fn audit_ledger(snapshot: &AuditSnapshot, gaps: usize) -> Ledger {
    let inventory = audit_inventory(snapshot);
    let id = |index: usize| format!("R-{index:04}");
    let entry = |index: usize| {
        let gap = index < gaps;
        let (status, tests, reason) = if gap {
            let none = Answer::None("no test reads it".to_owned());
            (Status::Gap, none, "It is missing.")
        } else {
            let tests = Answer::Found(vec!["tests/lib.rs".to_owned()]);
            (Status::Satisfied, tests, "")
        };
        Entry {
            id: id(index),
            requirement: "The requirement holds.".to_owned(),
            status,
            read_at: Answer::Found(vec![At {
                project: snapshot.repository.clone(),
                revision: snapshot.audited_sha.clone(),
            }]),
            code_evidence: Answer::Found(vec!["src/lib.rs".to_owned()]),
            test_evidence: tests,
            reason: reason.to_owned(),
        }
    };
    let items = inventory.items().iter().enumerate();
    Ledger {
        version: VERSION,
        snapshot_sha256: audit_snapshot_sha256(snapshot),
        obligations: (0..inventory.items().len()).map(entry).collect(),
        coverage: items
            .map(|(index, item)| Covered {
                items: item.id.clone(),
                obligations: vec![id(index)],
                excluded: None,
            })
            .collect(),
    }
}
