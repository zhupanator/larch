//! A run whose repository has another name now (#10130): its old name replaced
//! in what a run goes on from, and the loop's record of each such change.

use super::table::one_line;

/// The loop's file of its repository's changes of name. A last line that is
/// not done holds back every `loop-start`.
pub const RELOCATIONS: &str = "relocations.tsv";

/// One change of name of the repository of a loop's epic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Relocation {
    /// The loop's directory before, which is named after the epic.
    pub dir: String,
    pub from: String,
    pub to: String,
    /// The repository's number, which proved that both names are one.
    pub id: u64,
    pub done: bool,
}

impl Relocation {
    #[must_use]
    pub fn line(&self) -> String {
        let state = if self.done { "done" } else { "open" };
        let dir = one_line(&self.dir);
        format!("{dir}\t{}\t{}\t{}\t{state}\n", self.from, self.to, self.id)
    }

    /// The relocations of `text`, in order.
    ///
    /// # Errors
    /// Names a line that is none: what was changed can't be told from it.
    pub fn parse_all(text: &str) -> Result<Vec<Self>, String> {
        text.lines()
            .map(|line| {
                let bad = || format!("{RELOCATIONS}: not a relocation: {line}");
                let [dir, from, to, id, state] = line
                    .split('\t')
                    .collect::<Vec<_>>()
                    .try_into()
                    .map_err(|_| bad())?;
                Ok(Self {
                    dir: dir.to_owned(),
                    from: from.to_owned(),
                    to: to.to_owned(),
                    id: id.parse().map_err(|_| bad())?,
                    done: match state {
                        "done" => true,
                        "open" => false,
                        _ => return Err(bad()),
                    },
                })
            })
            .collect()
    }
}

/// `text` with the project `from` named `to`: in a reference, a forge's URL
/// and alone. A longer name that holds `from` is another project's, so doing
/// it twice changes nothing more.
#[must_use]
pub fn rename_project(text: &str, from: &str, to: &str) -> String {
    let mut renamed = String::with_capacity(text.len());
    let mut at = 0;
    for (start, _) in text.match_indices(from) {
        // Matches overlap in no name that holds a `/`, but be exact.
        if start < at {
            continue;
        }
        let end = start + from.len();
        if begins(&text[..start]) && ends(&text[end..]) {
            renamed.push_str(&text[at..start]);
            renamed.push_str(to);
            at = end;
        }
    }
    renamed.push_str(&text[at..]);
    renamed
}

/// The names that the issue `reference` had before `moves`, each from which name to which,
/// the newest first.
#[must_use]
pub fn names_before(reference: &str, moves: &[(String, String)]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for (from, to) in moves.iter().rev() {
        let now = all.last().map_or(reference, String::as_str);
        let was = rename_project(now, to, from);
        if was != now {
            all.push(was);
        }
    }
    all
}

/// The record `text`, which is JSON, with its values that name `from` named of `to`.
///
/// Such a value is `from`, an issue or change of it, or a branch of it that has no change
/// yet, and nothing else. What the record quotes stays as it was: a digest may be of it.
#[must_use]
pub fn rename_values(text: &str, from: &str, to: &str) -> String {
    let quoted = format!("\"{from}");
    let mut renamed = String::with_capacity(text.len());
    let mut at = 0;
    for (start, _) in text.match_indices(&quoted) {
        let rest = &text[start + quoted.len()..];
        let end = match rest.as_bytes().first() {
            Some(b'#' | b'!') => rest[1..].trim_start_matches(|it: char| it.is_ascii_digit()),
            Some(b'@') => &rest[within_string(rest)..],
            _ => rest,
        };
        if end.starts_with('"') && !text[..start].ends_with('\\') {
            renamed.push_str(&text[at..=start]);
            renamed.push_str(to);
            at = start + quoted.len();
        }
    }
    renamed.push_str(&text[at..]);
    renamed
}

const fn in_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
}

/// Whether a project's name can begin after `before`: not inside a longer
/// name, and after a `/` only when a URL's host, or the API's `repos`, is
/// before it.
fn begins(before: &str) -> bool {
    let Some(path) = before.strip_suffix('/') else {
        return !before.bytes().next_back().is_some_and(in_name);
    };
    // A host may have a user before it and a port after it.
    let host = path.rsplit_once("://").is_some_and(|(_, host)| {
        !host.is_empty() && !host.contains(|c: char| c == '/' || c.is_whitespace())
    });
    host || path.ends_with("/repos")
}

/// Whether a project's name can end before `after`; a clone's `.git` and a
/// sentence's end are no part of it.
fn ends(after: &str) -> bool {
    let after = after.strip_prefix(".git").unwrap_or(after);
    let mut bytes = after.bytes();
    match bytes.next() {
        Some(b'.') => !bytes.next().is_some_and(in_name),
        Some(byte) => !in_name(byte),
        None => true,
    }
}

/// The length of `text`, which is within a JSON string, up to the end of that.
fn within_string(text: &str) -> usize {
    let mut is_escaped = false;
    text.bytes()
        .position(|it| {
            let ends = it == b'"' && !is_escaped;
            is_escaped = it == b'\\' && !is_escaped;
            ends
        })
        .unwrap_or(text.len())
}

#[cfg(test)]
mod tests {
    use super::{Relocation, rename_project, rename_values};

    #[test]
    fn only_the_whole_name_is_changed() {
        for (text, wanted) in [
            ("1:a\tissue\to/r#5\t-", "1:a\tissue\tn/w#5\t-"),
            ("o/r!7,o/r#8", "n/w!7,n/w#8"),
            (
                "https://github.com/o/r/pull/5",
                "https://github.com/n/w/pull/5",
            ),
            ("git@github.com:o/r.git", "git@github.com:n/w.git"),
            ("https://github.com/o/r.git", "https://github.com/n/w.git"),
            ("ssh://git@h:22/o/r.git", "ssh://git@h:22/n/w.git"),
            ("https://h/x/o/r", "https://h/x/o/r"),
            ("o/r\t8\n", "n/w\t8\n"),
            ("in o/r.", "in n/w."),
            (
                "o/r-2#5 xo/r#5 o/r.x g/o/r#5",
                "o/r-2#5 xo/r#5 o/r.x g/o/r#5",
            ),
            ("/tmp/o/r/x", "/tmp/o/r/x"),
        ] {
            let once = rename_project(text, "o/r", "n/w");
            assert_eq!(once, wanted);
            assert_eq!(rename_project(&once, "o/r", "n/w"), wanted);
        }
        // The new name may hold the old one.
        let once = rename_project("o/r#5", "o/r", "o/r-2");
        assert_eq!(rename_project(&once, "o/r", "o/r-2"), "o/r-2#5");
    }

    #[test]
    fn only_a_whole_value_of_a_record_is_changed() {
        let text = r#"{"of": "o/r#5", "on": ["o/r", "o/r!7", "o/r@keep", "o/r@a\"b"], "o/r#5": 1, "why": "in o/r#5", "says": "\"o/r\"", "not": ["o/r-2", "o/r#x"]}"#;
        let wanted = r#"{"of": "n/w#5", "on": ["n/w", "n/w!7", "n/w@keep", "n/w@a\"b"], "n/w#5": 1, "why": "in o/r#5", "says": "\"o/r\"", "not": ["o/r-2", "o/r#x"]}"#;
        assert_eq!(rename_values(text, "o/r", "n/w"), wanted);
        assert_eq!(rename_values(wanted, "o/r", "n/w"), wanted);
    }

    #[test]
    fn a_relocation_reads_back() {
        let one = Relocation {
            dir: "/s/loop-x".to_owned(),
            from: "o/r".to_owned(),
            to: "n/w".to_owned(),
            id: 7,
            done: false,
        };
        assert_eq!(Relocation::parse_all(&one.line()), Ok(vec![one]));
        for bad in ["x\n", "/s\to/r\tn/w\tx\topen\n", "/s\to/r\tn/w\t7\thalf\n"] {
            assert!(Relocation::parse_all(bad).is_err(), "{bad}");
        }
    }
}
