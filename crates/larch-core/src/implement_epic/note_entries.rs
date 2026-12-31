//! Which entries of a step's note are larch's own (#10632).
//!
//! A note is free text that many write: the operator's rules and other owners'
//! findings stand in it beside larch's records. This alone tells them apart. Each
//! record's own module knows its form.

use super::{
    already_done, elsewhere,
    handback::{recording, remainder},
    is_token,
    lift::{self, NOTE_SEPARATOR, note_parts, note_without},
    owed_check, remainder_record, repair_children, split,
    unreviewed::Accepted,
    waiting::NOTE_HOLDS,
};

/// How an entry begins that keeps what an owner was asked of CI that never started:
/// the digest of what it showed.
pub const OWNER_ASKED: &str = "owner asked: CI ";

/// Whether `part` of a note is a record that larch writes by itself while its step
/// is under way.
fn is_of_the_way(part: &str) -> bool {
    remainder_record::is_entry(part)
        || owed_check::is_entry(part)
        || repair_children::is_entry(part)
        || recording::is_entry(part)
        || elsewhere::all(part).next().is_some()
        || Accepted::parse(part).is_some()
}

/// Whether `part` of a note is a record of larch's of a fixed form.
#[must_use]
pub fn is_entry(part: &str) -> bool {
    is_of_the_way(part)
        || already_done::is_entry(part)
        || split::is_entry(part)
        || part
            .strip_prefix(NOTE_HOLDS)
            .is_some_and(|steps| steps == "-" || steps.split(',').all(|it| is_token(it.trim())))
        || part
            .strip_prefix(OWNER_ASKED)
            .is_some_and(|digest| digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Whether `part` of a note is such a record, or begins as one that has free words:
/// nothing that a note of several steps may say.
#[must_use]
pub fn is_like_one(part: &str) -> bool {
    let begins = [
        NOTE_HOLDS.trim_end(),
        remainder::ENTRY.trim_end(),
        split::MARK,
        OWNER_ASKED,
        lift::BYPASSED,
    ];
    is_entry(part) || begins.iter().any(|begin| part.starts_with(begin))
}

/// What others wrote in the `note` of a step under way, `left` its
/// [`remainder::LEFT_TSV`]: the note without what larch writes there by itself.
///
/// Larch's other records stay. It writes none of them while a step's review goes on,
/// and a person's own words can have their form.
#[must_use]
pub fn words(note: &str, left: &str) -> String {
    note_without(&remainder::without(note, left), |part| {
        part.is_empty() || part == "-" || is_of_the_way(part)
    })
}

/// What is new and what is gone in `now`, the [`words`] of a note, since they were
/// `had`. `None` while they are the same.
#[must_use]
pub fn changed(had: &str, now: &str) -> Option<String> {
    let parts = |note| -> Vec<&str> { note_parts(note).filter(|it| !it.is_empty()).collect() };
    let (mut had, mut now) = (parts(had), parts(now));
    if had == now {
        return None;
    }
    let same = |(one, other): &(&&str, &&str)| one == other;
    let before = had.iter().zip(&now).take_while(same).count();
    had.drain(..before);
    now.drain(..before);
    let after = had.iter().rev().zip(now.iter().rev());
    let after = after.take_while(same).count();
    had.truncate(had.len() - after);
    now.truncate(now.len() - after);
    let told = [("new", now), ("gone", had)].map(|(word, parts)| {
        (!parts.is_empty()).then(|| format!("{word}: {}", parts.join(NOTE_SEPARATOR)))
    });
    Some(
        told.into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(NOTE_SEPARATOR),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_larch_writes_by_itself_is_taken_out() {
        let (sha, digest) = ("a".repeat(40), "1a".repeat(32));
        let left = "the docs; and a test\ts2,s3\n";
        for own in [
            "-".to_owned(),
            String::new(),
            format!("review left review-remainder-2.md:{digest}+{digest}"),
            format!("post-merge owed o/r {sha}"),
            format!("post-merge unknown o/r {sha} it never came"),
            format!("merged elsewhere o/r#4 {sha} - not {sha} differs"),
            "repairs C1-R1-F1".to_owned(),
            "counts unknown: rounds blocking".to_owned(),
            "left: the docs; and a test, in step s2".to_owned(),
        ] {
            assert_eq!(words(&own, left), "", "{own}");
            let among = format!("Read o/r#9 first; it is short ; {own} ; keep it");
            let rest = "Read o/r#9 first; it is short ; keep it";
            assert_eq!(words(&among, left), rest, "{own}");
        }
        for theirs in [
            "review left the docs open".to_owned(),
            format!("review left review-remainder-2.md:{digest} and the docs"),
            "post-merge look at the docs".to_owned(),
            "left: the docs".to_owned(),
            "left: the guide, in step s2".to_owned(),
            "left: the docs; and a test, in step s2 as well".to_owned(),
            "so left: the docs; and a test, in step s2".to_owned(),
            "counts unknown: ask them".to_owned(),
            "already done by o/r#4".to_owned(),
            "parts missing".to_owned(),
            "repairs the parser".to_owned(),
        ] {
            assert_eq!(words(&theirs, left), theirs);
        }
    }
}
