//! What a child's review leaves, as the file on its PR (#9556).
//!
//! `review-remainder-<n>.md` tells a person what stays unchecked or disputed,
//! and ends with the record itself. The text follows from the record, so a file
//! in which either was changed is no longer taken.

use super::{
    left::{Carried, LastRepair, Left},
    position::{Required, View, Wording},
    record::{Fault, read, write},
    repairs::inset,
    settled::{Settled, Stand},
    subject::{Digest, Evidence, Place, Severity, Unit},
};
use crate::{
    implement_epic::rounds::longest_backtick_run, private_key_line, redact_issue_text_outbound,
    text::is_sha256_hex,
};
use serde_json::Value;
use std::fmt::Write as _;

/// What the mark of a key begins with.
const BEGIN: &str = "-----BEGIN ";
const TITLE: &str = "# What the review of step ";
const RECORD: &str = "\n## Record\n\n";

/// Most characters of one file. A comment on GitHub takes 65,536 characters,
/// what frames the file among them.
const MOST: usize = 64_000;

/// The name of the file's `part`, counted from 1. Nearly always there is one.
#[must_use]
pub fn file_name(round: u32, part: usize) -> String {
    if part == 1 {
        format!("review-remainder-{round}.md")
    } else {
        format!("review-remainder-{round}-{part}.md")
    }
}

/// The file that holds `left`, cut into as many parts as its comments need.
/// Whatever is secret is taken out of record and text alike, so it is posted as
/// it stands.
///
/// # Errors
/// A record that isn't one of a child, one that can't be written, and a text
/// whose secrets can't be taken out.
pub fn remainder(left: &Left) -> Result<Vec<String>, String> {
    let public = |text: &str| redact_issue_text_outbound(text).map_err(|error| error.to_string());
    let mut value = serde_json::to_value(left).map_err(|error| error.to_string())?;
    each_text(&mut value, &|text| {
        let public = public(&before_a_line(text))?;
        // What has to be one line stays one.
        Ok(if text.contains('\n') {
            public
        } else {
            public.replace('\n', " ")
        })
    })?;
    let left: Left = serde_json::from_value(value).map_err(|error| error.to_string())?;
    let kept = public(&write(&left)?)?;
    let left = read::<Left>("the record without its secrets", Some(&kept), &left.place)
        .map_err(|fault| fault.to_string())?
        .ok_or("the record is empty")?;
    let text = render(&left)?;
    let texts = if longest(&text) <= MOST {
        vec![text]
    } else {
        cut(&text, &left.place)?
    };
    for text in &texts {
        if public(text)? != *text {
            return Err("what the review left can't be made public".to_owned());
        }
    }
    Ok(texts)
}

/// Change every text in `value`, whose names are the form's own.
fn each_text(
    value: &mut Value,
    change: &dyn Fn(&str) -> Result<String, String>,
) -> Result<(), String> {
    match value {
        Value::String(text) => *text = change(text)?,
        Value::Array(all) => all.iter_mut().try_for_each(|it| each_text(it, change))?,
        Value::Object(all) => {
            all.values_mut().try_for_each(|it| each_text(it, change))?;
        }
        _ => {}
    }
    Ok(())
}

/// `text` with every private key's BEGIN mark at the start of a line. Only from
/// there is it taken out with all that may be the key.
fn before_a_line(text: &str) -> String {
    let mut own = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(BEGIN) {
        let (before, mark) = rest.split_at(at);
        own.push_str(before);
        let label = mark[BEGIN.len()..].split("-----").next();
        let key = label.is_some_and(|it| private_key_line(&format!("{BEGIN}{it}-----")).is_some());
        if key && !own.is_empty() && !own.ends_with('\n') {
            own.push('\n');
        }
        own.push_str(BEGIN);
        rest = &mark[BEGIN.len()..];
    }
    own + rest
}

/// The characters that a comment needs for `text`, with the fence around it.
fn longest(text: &str) -> usize {
    text.chars().count() + 2 * longest_backtick_run(text)
}

/// `whole` in parts, each of which says which one it is and of what.
fn cut(whole: &str, place: &Place) -> Result<Vec<String>, String> {
    let mut chunks = Vec::new();
    let mut rest = whole;
    while !rest.is_empty() {
        let mut most = MOST - 1000;
        let chunk = loop {
            let end = (rest.char_indices().nth(most)).map_or(rest.len(), |(at, _)| at);
            let chunk = &rest[..end];
            if longest(chunk) <= MOST - 1000 {
                // At a line's end where there is one.
                let line = chunk.rfind('\n').filter(|_| end < rest.len());
                break &chunk[..line.map_or(end, |at| at + 1)];
            }
            most /= 2;
        };
        chunks.push(chunk);
        rest = &rest[chunk.len()..];
    }
    let (of, digest) = (chunks.len(), Digest::of(whole));
    let title = title(place)?;
    let parts = (1..).zip(chunks).map(|(part, chunk): (usize, _)| {
        format!("{title}, part {part} of {of}\n\nwhole: {digest}\n\n{chunk}\n")
    });
    Ok(parts.collect())
}

/// One part of a file that was cut.
struct Part<'a> {
    title: &'a str,
    number: usize,
    of: usize,
    whole: &'a str,
    chunk: &'a str,
}

fn part(text: &str) -> Option<Part<'_>> {
    let (head, rest) = text.split_once("\n\nwhole: ")?;
    let (title, numbers) = head.rsplit_once(", part ")?;
    let (number, of) = numbers.split_once(" of ")?;
    let (whole, chunk) = rest.split_once("\n\n")?;
    let (number, of) = (number.parse().ok()?, of.parse().ok()?);
    let known = title.starts_with(TITLE) && !title.contains('\n') && is_sha256_hex(whole);
    (known && (1..=of).contains(&number) && of > 1).then_some(Part {
        title,
        number,
        of,
        whole,
        chunk: chunk.strip_suffix('\n')?,
    })
}

/// The whole text of a file from the text of each part, in order.
///
/// # Errors
/// Names the part that is missing, or isn't one of this whole.
fn joined(parts: &[(String, Option<String>)]) -> Result<String, Fault> {
    let fault = |name: &str, why: &str| Fault::Unreadable {
        name: name.to_owned(),
        why: why.to_owned(),
    };
    let mut texts = Vec::new();
    for (name, text) in parts {
        let text = text
            .as_deref()
            .ok_or_else(|| fault(name, "it isn't there"))?;
        texts.push((name, text));
    }
    let Some((name, first)) = texts.first() else {
        return Err(fault("what the review left", "no file is named"));
    };
    let Some(own) = part(first) else {
        return if texts.len() == 1 {
            Ok((*first).to_owned())
        } else {
            Err(fault(name, "it isn't the first part of several"))
        };
    };
    if own.of != texts.len() {
        return Err(fault(name, &format!("it has {} parts", own.of)));
    }
    let mut whole = String::new();
    for (number, (name, text)) in (1..).zip(&texts) {
        let next = part(text).filter(|it| {
            (it.number, it.of, it.title, it.whole) == (number, own.of, own.title, own.whole)
        });
        let next = next.ok_or_else(|| fault(name, "it isn't the next part"))?;
        whole.push_str(next.chunk);
    }
    if Digest::of(&whole).as_str() == own.whole {
        Ok(whole)
    } else {
        Err(fault(name, "its parts don't make the whole"))
    }
}

/// What the review left, from every part of its file: each one's name and its
/// text, `None` for one that isn't there.
///
/// # Errors
/// A part that is missing, changed or another review's. None of these says that
/// nothing is left.
pub fn read_parts(parts: &[(String, Option<String>)], place: &Place) -> Result<Left, Fault> {
    let whole = joined(parts)?;
    let name = &parts[0].0;
    read_remainder(name, Some(&whole), place)?.ok_or_else(|| Fault::Unreadable {
        name: name.clone(),
        why: "it isn't there".to_owned(),
    })
}

/// The record that `text`, the content of `name`, holds of the round `place`.
/// `None` when there is no file, which never means that nothing is left.
///
/// # Errors
/// A file that is there and is empty, cut, changed or another's.
pub fn read_remainder(
    name: &str,
    text: Option<&str>,
    place: &Place,
) -> Result<Option<Left>, Fault> {
    let Some(text) = text else {
        return Ok(None);
    };
    let changed = |why: &str| Fault::Unreadable {
        name: name.to_owned(),
        why: why.to_owned(),
    };
    let (_, record) = (text.split_once(RECORD)).ok_or_else(|| changed("it holds no record"))?;
    let left = read::<Left>(name, Some(record), place)?;
    if left.as_ref().map(render) == Some(Ok(text.to_owned())) {
        Ok(left)
    } else {
        Err(changed("its text isn't the one of its record"))
    }
}

/// Whether `text` may be posted as step `step`'s file `name` of round `round`,
/// whose PRs are `prs`. A part is judged with the others, which `file` gives by
/// their names.
#[must_use]
pub fn is_of(
    (step, prs): (&str, &[String]),
    (name, round): (&str, u32),
    text: &str,
    file: &dyn Fn(&str) -> Option<String>,
) -> bool {
    let whole = match part(text) {
        None if name == file_name(round, 1) => text.to_owned(),
        None => return false,
        Some(own) => {
            let names = (1..=own.of).map(|number| file_name(round, number));
            let parts: Vec<_> = names.map(|name| (name.clone(), file(&name))).collect();
            let same = parts.get(own.number - 1);
            if !same.is_some_and(|(at, held)| at == name && held.as_deref() == Some(text)) {
                return false;
            }
            let Ok(whole) = joined(&parts) else {
                return false;
            };
            whole
        }
    };
    let Some(left) = any(&whole) else {
        return false;
    };
    matches!(&left.place.unit, Unit::Child { step: own } if own == step)
        && u32::from(left.place.round) == round
        && left.revisions.iter().all(|it| prs.contains(&it.of))
}

/// Whether `text` is in the form of such a file or of one of its parts. Only
/// all of them together tell more.
#[must_use]
pub fn in_form(text: &str) -> bool {
    part(text).is_some() || any(text).is_some()
}

/// The record of a file in form, whichever review it is of.
#[must_use]
pub fn any(text: &str) -> Option<Left> {
    let (_, record) = text.split_once(RECORD)?;
    let value: serde_json::Value = serde_json::from_str(record).ok()?;
    let place = serde_json::from_value(value.get("body")?.get("place")?.clone()).ok()?;
    read_remainder("the file", Some(text), &place)
        .ok()
        .flatten()
}

fn title(place: &Place) -> Result<String, String> {
    let Unit::Child { step } = &place.unit else {
        return Err(format!("{place} is no child's review"));
    };
    Ok(format!("{TITLE}{step} left after round {}", place.round))
}

fn render(left: &Left) -> Result<String, String> {
    let mut text = format!("{}\n\n", title(&left.place)?);
    for at in &left.revisions {
        let _ = writeln!(text, "{} ended at {}", at.of, at.head);
    }
    if left.is_empty() {
        text.push_str(
            "\nnone: every repair was checked, and no disagreement and no gap is left.\n",
        );
    }
    for repair in &left.repairs {
        unchecked(&mut text, repair);
    }
    for carried in &left.disagreements {
        apart(&mut text, carried);
    }
    for open in &left.open {
        let _ = writeln!(text, "\n## Open: {}\n\n{}", open.item, inset(&open.why));
    }
    for gap in &left.gaps {
        let what = gap.what.as_ref().map_or_else(
            || format!("its assignment {}", gap.assignment),
            |what| format!("{what:?}"),
        );
        let _ = writeln!(
            text,
            "\n## Missing: {}\n\nNobody did {what}. {}",
            gap.reviewer,
            inset(&gap.why)
        );
    }
    text.push_str(RECORD);
    text.push_str(&write(left)?);
    Ok(text)
}

fn unchecked(text: &mut String, repair: &LastRepair) {
    let cause = &repair.due.cause;
    let _ = writeln!(
        text,
        "\n## Unchecked: {cause}\n\nNo one reviewed this repair.\n"
    );
    for touched in &repair.changes {
        let change = &touched.change;
        let read = repair.reviewed.iter().find(|it| it.of == change.pr);
        let read = read.map_or("no commit", |it| it.head.as_str());
        let _ = writeln!(
            text,
            "{}: reviewed last at {read}, changed by this repair's push from {} to {}",
            change.pr, change.from, change.to
        );
        for path in &touched.paths {
            let _ = writeln!(text, "- {}", inset(path));
        }
    }
    text.push('\n');
    repair.due.body(text);
    let _ = writeln!(text, "fixed in: {}", repair.fix.commit);
    repair.fix.write(text);
}

fn apart(text: &mut String, carried: &Carried) {
    let _ = writeln!(text, "\n## Disagreement: {}\n", carried.item);
    for about in &carried.about {
        let _ = writeln!(text, "- {}", inset(about));
    }
    let outcome = match &carried.outcome {
        Settled::Repair { severity, .. } => format!("a repair, {}", grade(Some(*severity))),
        Settled::Refuted => "no defect".to_owned(),
        Settled::NotNeeded { severity } => format!("not needed here, {}", grade(*severity)),
        Settled::File { severity } => format!("filed as older, {}", grade(*severity)),
    };
    let disagreement = &carried.disagreement;
    let _ = writeln!(
        text,
        "\noutcome: {outcome}\ndecided by: {}",
        inset(&disagreement.decided_by)
    );
    for stand in &disagreement.views {
        position(text, stand);
    }
}

fn position(text: &mut String, stand: &Stand) {
    let (view, wants) = match &stand.view {
        View::Repair {
            severity,
            condition,
        } => (
            format!("a repair is needed, {}", grade(Some(*severity))),
            wanted(condition),
        ),
        View::Older { severity } => (format!("older, {}", grade(*severity)), None),
        View::NotNeeded { severity, why } => (
            format!("not needed here, {}: {}", grade(*severity), inset(why)),
            None,
        ),
        View::NoDefect => ("no defect".to_owned(), None),
    };
    let _ = writeln!(text, "\n### {}\n\nview: {view}", stand.by);
    if let Some((failure, required)) = wants {
        let _ = writeln!(
            text,
            "failure: {}\nrequired: {}",
            inset(failure),
            inset(required)
        );
    }
    let mut lines = |label: &str, evidence: &Evidence, judgment: Option<&str>| {
        let _ = write!(
            text,
            "{label}: {} {}: {}",
            evidence.kind.word(),
            inset(&evidence.reference),
            inset(&evidence.shows)
        );
        let _ = writeln!(
            text,
            "{}",
            judgment.map_or_else(String::new, |why| format!(". {}", inset(why)))
        );
    };
    for one in &stand.evidence {
        lines("evidence", one, None);
    }
    for one in &stand.refutations {
        lines("refutes", &one.evidence, Some(&one.judgment));
    }
    for one in &stand.against {
        lines(&format!("against {}", inset(&one.to)), &one.evidence, None);
    }
    if let Some(one) = &stand.changed {
        lines("changed by", one, None);
    }
}

/// The failure and the result required, where the record holds them in full.
fn wanted(condition: &Wording) -> Option<(&str, &str)> {
    let Wording::Text(condition) = condition else {
        return None;
    };
    let Required::Text(required) = &condition.required else {
        return None;
    };
    Some((&condition.failure, required))
}

const fn grade(severity: Option<Severity>) -> &'static str {
    match severity {
        Some(Severity::Critical) => "critical",
        Some(Severity::Blocking) => "blocking",
        None => "not serious",
    }
}
