//! What the driver of an epic's review is asked, and how its answer is read.
//!
//! A request is made from the records alone. Its first line is the digest of the
//! rest, which the answer repeats: so an answer belongs to exactly the items that
//! were shown, and whoever kept the request can tell that it wasn't changed.

use super::{
    conversation::Launch,
    material::{AFRESH, Read, session},
    repairs::piece,
    settled::Condition,
    subject::{Digest, Evidence, ItemId, Party, Severity},
};
use crate::{
    implement_epic::panel_answer::{Fault, between_markers, quoted},
    text::balanced_fence_line_indices,
};
use std::fmt::Write as _;

/// The request's file beside a reviewer's brief.
pub const REQUEST: &str = "request.md";

/// The files of a reviewer's call for `request`, launched as `launch`.
/// `review` is the full material of the review, and `refused` why the last
/// answer could not be read.
#[must_use]
pub fn files(
    request: &Request,
    review: &[(String, String)],
    launch: &Launch,
    refused: Option<&str>,
) -> Vec<(String, String)> {
    let goes_on = "Its material is in `review/` where you need it again.";
    let brief = format!(
        "# Take your positions\n\nRead `{REQUEST}` beside this brief whole, and answer it as it says. Your working directory is a clone at the reviewed commit. Reach no network, and change and write no file.\n\n{}",
        session(
            launch,
            &Read {
                goes_on,
                afresh: AFRESH
            },
            refused
        )
    );
    let mut files = vec![
        ("brief.md".to_owned(), brief),
        (REQUEST.to_owned(), request.text.clone()),
    ];
    let review = review.iter();
    files.extend(review.map(|(path, text)| (format!("review/{path}"), text.clone())));
    files
}

/// One waking's worth of questions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub role: Party,
    pub items: Vec<ItemId>,
    pub text: String,
}

/// The first line of a request whose rest is `body`.
fn binding(body: &str) -> String {
    format!("request: {}", &Digest::of(body).as_str()[..16])
}

impl Request {
    /// What `role` is asked about `items`.
    pub(super) fn new(role: Party, items: Vec<ItemId>, body: &str) -> Self {
        Self {
            role,
            items,
            text: format!("{}\n\n{body}", binding(body)),
        }
    }

    fn binding(&self) -> &str {
        self.text.lines().next().unwrap_or_default()
    }
}

/// `text` as a quotation, so that no line of it is a heading or a label.
pub(crate) fn cited(text: &str) -> String {
    let lines = text.trim().lines().map(|line| format!("> {line}\n"));
    lines.collect()
}

pub(crate) const fn severity(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "critical",
        Severity::Blocking => "blocking",
    }
}

pub(crate) fn shown(evidence: &Evidence) -> String {
    format!(
        "{} {}: {}",
        evidence.kind.word(),
        evidence.reference,
        evidence.shows
    )
}

/// A heading and the lines below it.
pub(super) type Section<'a> = (&'a str, Fields);

/// Refuse an answer whose `lines` say, above every heading, that something needed could
/// not be read.
pub(super) fn was_read(lines: &[&str]) -> Result<(), Fault> {
    let fenced = balanced_fence_line_indices(lines);
    let plain = (lines.iter().enumerate()).filter(|(at, _)| !fenced.contains(at));
    let mut above = plain.take_while(|(_, line)| !line.starts_with("## "));
    if above.any(|(_, line)| line.starts_with("unread:")) {
        return Err(Fault::new(
            "you could not read what you need to judge".to_owned(),
        ));
    }
    Ok(())
}

/// The answer's headings with the lines below each, and what is no line of a form
/// whose labels are those `known`.
pub(super) fn labelled<'a>(
    request: &Request,
    answer: &'a str,
    known: &dyn Fn(&str) -> bool,
) -> Result<(Vec<Section<'a>>, Vec<String>), Fault> {
    let lines = between_markers(answer).map_err(Fault::new)?;
    if lines[0].trim() != request.binding() {
        return Err(Fault::new(format!(
            "the first line is not `{}`: it answers another request",
            request.binding()
        )));
    }
    let body = &lines[1..];
    was_read(body)?;
    let fenced = balanced_fence_line_indices(body);
    let mut faults = Vec::new();
    let mut sections: Vec<Section<'_>> = Vec::new();
    for (at, line) in body.iter().enumerate() {
        let plain = !fenced.contains(&at);
        if let Some(heading) = line.strip_prefix("## ").filter(|_| plain) {
            sections.push((heading, Fields::default()));
            continue;
        }
        match sections.last_mut() {
            Some((heading, fields)) => {
                if !fields.line(line, plain, known) {
                    faults.push(format!(
                        "line {} of the answer, below {}, begins with no label of the form, and a further line of a text is set in by two spaces: {}",
                        at + 2,
                        quoted(heading),
                        quoted(line)
                    ));
                }
            }
            None if line.trim().is_empty() => {}
            None => faults.push(format!("text before the first item: {}", quoted(line))),
        }
    }
    Ok((sections, faults))
}

pub(super) fn condition_lines(text: &mut String, condition: &Condition) {
    let _ = writeln!(text, "failure: {}", condition.failure);
    let _ = writeln!(text, "required: {}", condition.required);
    for case in &condition.cases {
        let _ = writeln!(text, "case: {case}");
    }
    let _ = writeln!(text, "proof: {}", condition.proof);
}

fn no_piece(what: &str, label: &str) -> String {
    format!("{what}'s `{label}` is no `<test, contract, code or run> <where>: <what it shows>`")
}

pub(super) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The labelled lines below a heading, a further line joined to the one before.
#[derive(Default)]
pub(super) struct Fields(pub(super) Vec<(String, String)>);

impl Fields {
    /// Take one line, unless it neither has a label nor goes on with a text.
    fn line(&mut self, line: &str, plain: bool, known: &dyn Fn(&str) -> bool) -> bool {
        if plain
            && let Some((label, rest)) = line.split_once(':')
            && known(label)
        {
            self.0.push((label.to_owned(), rest.trim().to_owned()));
            return true;
        }
        let blank = line.trim().is_empty();
        let Some((_, last)) = self.0.last_mut() else {
            return blank;
        };
        last.push('\n');
        last.push_str(line.strip_prefix("  ").unwrap_or(line));
        blank || !plain || line.starts_with("  ")
    }

    /// The evidence of every line with `label`.
    pub(super) fn pieces(
        &self,
        label: &str,
        what: &str,
        faults: &mut Vec<String>,
    ) -> Vec<Evidence> {
        let read = |text| {
            let read = piece(text);
            if read.is_none() {
                faults.push(no_piece(what, label));
            }
            read
        };
        self.all(label).filter_map(read).collect()
    }

    pub(super) fn all<'f>(&'f self, label: &'f str) -> impl Iterator<Item = &'f str> {
        (self.0.iter())
            .filter(move |(of, _)| of == label)
            .map(|(_, text)| text.trim())
    }

    pub(super) fn one(&self, label: &str, what: &str, faults: &mut Vec<String>) -> Option<String> {
        let mut all = self.all(label);
        let first = all.next().map(str::to_owned);
        if all.next().is_some() {
            faults.push(format!("{what} has more than one `{label}:` line"));
        }
        first
    }

    pub(super) fn needed(&self, label: &str, what: &str, faults: &mut Vec<String>) -> String {
        let text = self.one(label, what, faults).unwrap_or_default();
        if text.is_empty() {
            faults.push(format!("{what} needs a `{label}:` line"));
        }
        text
    }
}
