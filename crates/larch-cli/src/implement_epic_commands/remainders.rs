//! The end of a child's review under protocol 3 (#9556): what it left goes on
//! the child's PR, is read back, and only then is named in the epic's state.
//!
//! A new session reads it by that name. A file that is missing, changed or in
//! another form is an error, and never says that nothing is left.

use super::{
    Run,
    posting::Unposted,
    publishing::establish,
    recording::StateLock,
    relocating,
    round_files::{counting_files, post_once, write_durable},
};
use larch_core::{
    implement_epic::{
        forge::RunForge,
        identity::{StackResult, StepPr, stack_change},
        protocol,
        relocation::rename_project,
        remainder_record::{self, Named, noted},
        shared_notes,
        table::{epic_mark, project_of},
    },
    review_engine::{
        left::Left,
        record::Fault,
        remainder::{file_name, read_parts, remainder},
        subject::{Digest, Place, Unit},
    },
};

/// The PRs of a step as its review left them.
pub(super) fn step_prs(left: &Left) -> Vec<StepPr> {
    (left.revisions.iter())
        .map(|it| StepPr {
            change: it.of.clone(),
            reviewed: it.head.to_string(),
        })
        .collect()
}

/// Put what the review of `step` left on `pr`, its first PR, read it back, and
/// name it in the step's row. The review has then ended in agreement. Done
/// again, it posts nothing twice.
///
/// # Errors
/// A record of another step or of heads that the PRs no longer have, a post
/// that fails or that nothing shows to be there, a PR that shows another text,
/// and a file error. The step then names no new file.
pub async fn publish(
    forge: &dyn RunForge,
    run: &Run,
    (step, pr): (&str, &str),
    left: &Left,
) -> Result<Named, Unposted> {
    if !protocol::keeps_remainders(run.protocol()?) {
        return Err("only a review of protocol 3 leaves such a file"
            .to_owned()
            .into());
    }
    if place(run, step, left.place.round) != left.place {
        return Err(format!("what is left is of {}, not of step {step}", left.place).into());
    }
    let ended = step_prs(left);
    for at in &left.revisions {
        let now = forge.read_change(&at.of).await;
        let now = now.map_err(|error| error.to_string())?.head;
        // The same change on a newer target, or put back, is where it ended.
        if now != at.head.as_str()
            && stack_change(forge, &ended, &at.of, at.head.as_str(), &now)
                .await
                .map_err(|error| error.to_string())?
                == StackResult::Differs
        {
            return Err(
                format!("{} is at {now}, and its review ended at {}", at.of, at.head).into(),
            );
        }
    }
    let to = establish(forge, run, step, pr, None).await?;
    let shown = shown_on(pr, left);
    if shown != *left
        && let Some(named) = named_as(forge, (step, pr), left, left).await?
    {
        keep(run, step, &named)?;
        return Ok(named);
    }
    let texts = remainder(&shown)?;
    let round = u32::from(left.place.round);
    let named = name_of(round, &texts);
    // A part is judged with the others.
    for (part, text) in (1..).zip(&texts) {
        write_durable(&to.dir, &file_name(round, part), text.as_bytes(), None)?;
    }
    for (part, text) in (1..).zip(&texts) {
        let file = file_name(round, part);
        let what = (texts.len() > 1).then(|| {
            format!(
                "What the review left after round {round}, part {part} of {}",
                texts.len()
            )
        });
        post_once(
            forge,
            &to,
            &[pr.to_owned()],
            &file,
            Ok(text.clone()),
            what.as_deref(),
        )
        .await?;
    }
    let shown = read_back(&texts, &named, (pr, left))?;
    if on_the_pr(forge, (step, pr), &named, &left.place).await?? != shown {
        return Err(format!("{pr} shows another text of what the review left").into());
    }
    keep(run, step, &named)?;
    Ok(named)
}

/// `left` as `pr` has it: of the epic by its digest, where that is another project's.
fn shown_on(pr: &str, left: &Left) -> Left {
    let mut own = left.clone();
    own.place.subject = epic_mark(&left.place.subject, project_of(pr).unwrap_or_default());
    own
}

/// The name of the record that `texts` are, after `round`.
fn name_of(round: u32, texts: &[String]) -> Named {
    let digests = texts.iter().map(|text| Digest::of(text).to_string());
    Named {
        round,
        digests: digests.collect(),
    }
}

/// Name the record in the step's row.
fn keep(run: &Run, step: &str, named: &Named) -> Result<(), String> {
    let _lock = StateLock::take(run, step)?;
    let mut table = run.table()?;
    let row = table.get_mut(step)?;
    shared_notes::whole(row)?;
    row.note = noted(&row.note, named);
    run.save_table(&table)
}

/// Name `left` in the step's row again, where a session that broke off took the name
/// with it. Nothing is posted: the row stays as it is unless `pr` shows that record.
///
/// # Errors
/// A forge read that fails, and a file error.
pub async fn name_again(
    forge: &dyn RunForge,
    run: &Run,
    (step, pr): (&str, &str),
    left: &Left,
) -> Result<(), String> {
    for shown in [&shown_on(pr, left), left] {
        if let Some(named) = named_as(forge, (step, pr), left, shown).await? {
            return keep(run, step, &named);
        }
    }
    Ok(())
}

/// The name of the record of `left` on `pr`, if it is there as `shown`: as [`shown_on`]
/// gives it or, where an earlier larch put it there, with the epic's name.
async fn named_as(
    forge: &dyn RunForge,
    (step, pr): (&str, &str),
    left: &Left,
    shown: &Left,
) -> Result<Option<Named>, String> {
    let texts = remainder(shown)?;
    let named = name_of(u32::from(left.place.round), &texts);
    let there = on_the_pr(forge, (step, pr), &named, &left.place).await?;
    let own = read_back(&texts, &named, (pr, left))?;
    Ok(there.is_ok_and(|there| there == own).then_some(named))
}

/// The record as its own texts hold it, without its secrets.
fn read_back(texts: &[String], named: &Named, (pr, left): (&str, &Left)) -> Result<Left, String> {
    let texts = texts.iter().cloned().map(Some);
    let parts: Vec<_> = (named.parts().map(|(file, _)| file)).zip(texts).collect();
    parts_of(&parts, pr, &left.place).map_err(|fault| fault.to_string())
}

/// What `parts` on `pr` hold of `place`. One from before [`shown_on`] has the epic's name.
fn parts_of(parts: &[(String, Option<String>)], pr: &str, place: &Place) -> Result<Left, Fault> {
    let marked = Place {
        subject: epic_mark(&place.subject, project_of(pr).unwrap_or_default()),
        ..place.clone()
    };
    let left = read_parts(parts, &marked).or_else(|_| read_parts(parts, place))?;
    Ok(Left {
        place: place.clone(),
        ..left
    })
}

/// What the review of `step` left, by the file that its row names. `None` when
/// the row names none: then nobody knows what is left.
///
/// # Errors
/// A forge read that fails, and a file that is missing, changed or another's.
pub async fn read(forge: &dyn RunForge, run: &Run, step: &str) -> Result<Option<Left>, String> {
    let table = run.table()?;
    let row = table.get(step).ok_or_else(|| format!("no step `{step}`"))?;
    let Some(named) = remainder_record::of(row) else {
        return Ok(None);
    };
    let pr = (row.mr.first()).ok_or_else(|| format!("step {step} has no PR on record"))?;
    read_named(forge, run, (step, pr), &named).await?.map(Some)
}

/// What the review of `step` left, as its file `named` on `pr` has it. The inner
/// error is a file that is missing, changed or another's.
///
/// # Errors
/// A forge read that fails.
pub(super) async fn read_named(
    forge: &dyn RunForge,
    run: &Run,
    (step, pr): (&str, &str),
    named: &Named,
) -> Result<Result<Left, String>, String> {
    let round = u8::try_from(named.round).map_err(|error| error.to_string())?;
    let mut place = place(run, step, round);
    let mut left = on_the_pr(forge, (step, pr), named, &place).await?;
    // One written before its epic's repository moved names the epic as it was.
    for (from, to) in relocating::moves(run)?.iter().rev() {
        if left.is_ok() {
            break;
        }
        place.subject = rename_project(&place.subject, to, from);
        left = left.or(on_the_pr(forge, (step, pr), named, &place).await?);
    }
    Ok(left)
}

/// The record on `pr`, each part of it with the digest that `named` has. The
/// inner error is one that isn't it.
async fn on_the_pr(
    forge: &dyn RunForge,
    (step, pr): (&str, &str),
    named: &Named,
    place: &Place,
) -> Result<Result<Left, String>, String> {
    let mut files = counting_files(forge, step, pr).await?;
    let mut parts = Vec::new();
    for (name, digest) in named.parts() {
        let text = files.remove(&name);
        if let Some(text) = &text
            && Digest::of(text).to_string() != digest
        {
            return Ok(Err(format!(
                "{name} on {pr} isn't the one that step {step} names"
            )));
        }
        parts.push((name, text));
    }
    Ok(parts_of(&parts, pr, place).map_err(|fault| format!("{pr}: {fault}")))
}

/// The place of round `round` of the review of `step`, whose subject is the epic.
pub(super) fn place(run: &Run, step: &str, round: u8) -> Place {
    Place {
        subject: run.epic(),
        unit: Unit::Child {
            step: step.to_owned(),
        },
        round,
    }
}
