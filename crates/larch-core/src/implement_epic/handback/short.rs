//! Protocol 3's short hand-back (#9740): the version of its form first, the
//! request it answers, only the fields that differ from their default, and an
//! end marker, so that a cut one is refused.
//!
//! It is read into the long form's fields, whose checks hold for it too.

use super::{
    key_value_lines,
    remainder::{LEFT, NOTHING},
    v2::OwnerHandbackV2,
};
use std::{collections::BTreeSet, fmt::Write as _};

/// The version of the form.
pub const VERSION: &str = "3";
/// The first key, whose value is [`VERSION`].
const HEAD: &str = "handback";
/// The last line.
pub const END: &str = "end: handback";
/// The key of what it answers: an owner's request, `<step>.<k>`, or an operation
/// of the command, `<step>:<id>`.
const REQUEST: &str = "request";
/// What a value that its writer can't tell is written as.
pub const UNKNOWN: &str = "unknown";

/// The fields that every hand-back gives.
const GIVEN: [&str; 2] = ["step", "verdict"];
/// The counts, which may be unknown.
pub(super) const COUNTS: [&str; 7] = [
    "red_after",
    "contested",
    "rounds",
    "blocking",
    "other",
    "capped",
    "decided_alone",
];

/// The default of a field that a short hand-back leaves out. `-` for a count
/// means that the owner ran no review.
fn default(key: &str) -> &'static str {
    match key {
        "red_after" | "contested" | "rounds" | "capped" | "decided_alone" => "0",
        LEFT => NOTHING,
        _ => "-",
    }
}

/// Whether `text` begins as a short hand-back does, whatever follows.
#[must_use]
pub fn is_short(text: &str) -> bool {
    let first = text.lines().find(|line| !line.trim().is_empty());
    first.is_some_and(|line| line.split(':').next().map(str::trim) == Some(HEAD))
}

/// The request that a short hand-back of any kind answers, and its lines
/// between the version and the end marker.
///
/// # Errors
/// A missing or other version, a missing end marker, text after it, and a
/// hand-back that names no request.
pub fn body(text: &str) -> Result<(String, String), String> {
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    // A cut in the last line leaves no line end.
    if !text.ends_with('\n') || lines.pop().map(str::trim) != Some(END) {
        return Err(format!(
            "the hand-back doesn't end with the line `{END}`: it was cut, or something follows it"
        ));
    }
    let mut request = None;
    let mut rest = String::new();
    for (at, line) in lines.iter().enumerate() {
        let pair = line
            .split_once(':')
            .map(|(key, value)| (key.trim(), value.trim()));
        match pair {
            Some((HEAD, VERSION)) if at == 0 => {}
            Some((HEAD, other)) if at == 0 => {
                return Err(format!(
                    "the hand-back has the form `{other}`, and this larch reads {VERSION}"
                ));
            }
            _ if at == 0 => {
                return Err(format!(
                    "the hand-back doesn't begin with `{HEAD}: {VERSION}`"
                ));
            }
            Some((HEAD | "end", _)) => {
                return Err(format!("`{line}` stands twice, or in the wrong place"));
            }
            Some((REQUEST, name)) => {
                if request.replace(name.to_owned()).is_some() {
                    return Err(format!("duplicate key `{REQUEST}`"));
                }
            }
            _ => {
                let _ = writeln!(rest, "{line}");
            }
        }
    }
    let request = request
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("the hand-back names no `{REQUEST}`"))?;
    Ok((request, rest))
}

/// The short form of the hand-back `long`, which answers `request`.
///
/// # Errors
/// A line of `long` that has no key.
pub fn of(request: &str, long: &str) -> Result<String, String> {
    let mut text = format!("{HEAD}: {VERSION}\n{REQUEST}: {request}\n");
    for (key, value) in key_value_lines(long)? {
        if GIVEN.contains(&key) || value != default(key) {
            let _ = writeln!(text, "{key}: {value}");
        }
    }
    let _ = writeln!(text, "{END}");
    Ok(text)
}

/// A short hand-back of an owner read into the long form.
pub(super) struct Long {
    pub request: String,
    pub text: String,
    /// The counts it calls unknown. The text has their defaults, which nobody
    /// may take for their values.
    pub unknown: BTreeSet<String>,
    /// Whether it has a `left` of its own, `none` too.
    pub gives_left: bool,
}

/// Read the short hand-back `text` into the long form, whose keys are `single`.
///
/// # Errors
/// As [`body`], a blank value, and `unknown` for what is no count.
pub(super) fn long(text: &str, single: &[&str]) -> Result<Long, String> {
    let (request, rest) = body(text)?;
    let mut unknown = BTreeSet::new();
    let mut given = BTreeSet::new();
    let mut long = String::new();
    for (key, value) in key_value_lines(&rest)? {
        given.insert(key);
        if value.is_empty() {
            return Err(format!(
                "`{key}` is blank: leave it out, or say `{UNKNOWN}`"
            ));
        }
        if value != UNKNOWN {
            let _ = writeln!(long, "{key}: {value}");
        } else if COUNTS.contains(&key) {
            // Given twice, the long form's own check refuses it.
            unknown.insert(key.to_owned());
            let _ = writeln!(long, "{key}: {}", default(key));
        } else {
            return Err(format!("`{key}` can't be `{UNKNOWN}`: only a count can"));
        }
    }
    if let Some(missing) = GIVEN.iter().find(|key| !given.contains(**key)) {
        return Err(format!("missing key `{missing}`"));
    }
    for key in single.iter().filter(|key| !given.contains(**key)) {
        let _ = writeln!(long, "{key}: {}", default(key));
    }
    Ok(Long {
        request,
        text: long,
        unknown,
        gives_left: given.contains(LEFT),
    })
}

impl OwnerHandbackV2 {
    /// Whether its writer couldn't tell the count `key`: its value here is then
    /// no count at all.
    #[must_use]
    pub fn is_unknown(&self, key: &str) -> bool {
        self.unknown.contains(key)
    }
}

#[cfg(test)]
mod tests;
