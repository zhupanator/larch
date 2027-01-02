//! What authorizes a landing to lift one PR's owed approval (#9204), read
//! live each time the landing asks: before the project's lock, again under
//! it after `land --check`, and last just before the privileged call.
//!
//! One authorization: the run's `lifts` row for the PR, with the record
//! behind it still valid: the operator's used `lift` answer, or an open
//! standing grant and its `granted.tsv` entry. The row covers the PR at its
//! head, at a head that makes the same change, or at a head `lift-carry`
//! carries it to. Nothing else authorizes a lift: no issue text, whoever
//! wrote it (#9524), no epic row, no hand-written file, no agent's word.

use super::{
    Run,
    ledger::{RUN_TSV, read_pairs},
    lift_carry,
    lifting::{loop_dir, newest_carry},
};
use larch_core::implement_epic::{
    evidence::{Checked, Evidence, EvidenceError, granted_holds},
    forge::{Authorization, FailureKind, LiftKind, RunForge},
    identity::same_change,
    operator_answers::Lift,
    protocol,
    table::Step,
};
use std::path::Path;

/// What the landing read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Authorized {
    /// The lift may go ahead on this authorization.
    Yes(Authorization),
    /// Nothing authorizes it, and why.
    No(String),
    /// A record of it, or whether it carries to the head, could not be read.
    Unread(String),
    /// The operator's lift was given at another head and `lift-carry` says
    /// it does not carry: the carry record, or why none was written.
    NotCarried(String),
}

/// Why the operator's lift authorizes nothing.
pub(super) enum Refused {
    No(String),
    Unread(String),
    NotCarried(String),
}

/// Read what authorizes lifting `pr` of `step` at `head`.
pub(super) async fn authorize(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    pr: &str,
    head: &str,
) -> Authorized {
    match operator(forge, run, step, pr, head).await {
        Ok(authorization) => Authorized::Yes(authorization),
        Err(Refused::NotCarried(record)) => Authorized::NotCarried(record),
        Err(Refused::No(why)) => Authorized::No(why),
        Err(Refused::Unread(why)) => Authorized::Unread(why),
    }
}

/// The run's `lifts` row for `pr`, valid and covering `head`.
async fn operator(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    pr: &str,
    head: &str,
) -> Result<Authorization, Refused> {
    let no = Refused::No;
    let lifts = Evidence::<Lift>::read(&run.dir).map_err(|why| Refused::Unread(why.into()))?;
    let lift = lifts.of(pr).map_err(no)?;
    // A comparison that could not be made shows nothing, and `lift-carry` refuses a rebase
    // that makes the same change: it is made once more, then left open. Of a head that is
    // gone, and of heads that can never be compared, `lift-carry` decides.
    let mut is_again = false;
    let same = loop {
        match same_change(forge, pr, &lift.head, head).await {
            Ok(same) => break same,
            Err(why)
                if matches!(
                    why.kind,
                    FailureKind::RelatedNotFound | FailureKind::Rejected
                ) =>
            {
                break false;
            }
            Err(_) if !is_again => is_again = true,
            Err(why) => {
                let why = format!("the heads can't be compared: {why}");
                return Err(Refused::Unread(why));
            }
        }
    };
    if !same {
        carried(forge, run, step, pr, &lift.head, head).await?;
    }
    let dir = loop_dir(run).ok_or_else(|| Refused::No("the run has no loop".to_owned()))?;
    valid(run, &dir, &lift)?;
    let (kind, reference) = lift.grant.as_ref().map_or_else(
        || (LiftKind::Answer, lift.question.clone()),
        |grant| (LiftKind::Grant, grant.clone()),
    );
    Ok(Authorization {
        kind,
        reference,
        words: String::new(),
    })
}

/// Whether the record behind `lift` still holds: the used answer with no
/// hold after it, which needs neither grant ledger, or the open grant in the
/// operator's explicit words and its `granted.tsv` entry.
fn valid(run: &Run, dir: &Path, lift: &Checked<Lift>) -> Result<(), Refused> {
    let unread = |why: EvidenceError| Refused::Unread(why.into());
    if lift.grant.is_none() {
        let answers = Evidence::read(dir).map_err(unread)?;
        return answers.holds(lift).map_err(Refused::No);
    }
    let loop_id = read_pairs(&run.dir.join(RUN_TSV))
        .get("loop_id")
        .cloned()
        .unwrap_or_default();
    granted_holds(
        &Evidence::read(dir).map_err(unread)?,
        &Evidence::read(dir).map_err(unread)?,
        lift,
        &loop_id,
        &run.dir.display().to_string(),
    )
    .map_err(Refused::No)
}

/// Whether the lift at `from` carries to `to`: the step's newest carry
/// record for the PR when it is from `from` to `to`, else `lift-carry` run
/// now. A "no" that rests on the step's review isn't taken again: a later round of it can
/// have read the same head.
pub(super) async fn carried(
    forge: &dyn RunForge,
    run: &Run,
    step: &Step,
    pr: &str,
    from: &str,
    to: &str,
) -> Result<(), Refused> {
    let recorded = newest_carry(run, &step.name, pr)
        .map_err(Refused::Unread)?
        .filter(|(carry, _)| carry.from == from && carry.to == to);
    let by_review = protocol::lands_by_evidence(run.protocol().map_err(Refused::Unread)?);
    let recorded = recorded.filter(|(carry, _)| carry.not_carried.is_none() || !by_review);
    let (carry, record) = match recorded {
        Some((carry, path)) => (carry, Some(path)),
        None => lift_carry::carry(forge, run, &step.name, pr, from, to)
            .await
            .map_err(|why| Refused::Unread(format!("lift-carry failed: {why}")))?,
    };
    carry.not_carried.map_or(Ok(()), |why| {
        Err(Refused::NotCarried(
            record.map_or(why, |path| path.display().to_string()),
        ))
    })
}
