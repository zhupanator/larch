//! What a change does to what outlasts it, as its author lists it (#10762).
//!
//! The pull request's description has a test for each failure between two lasting
//! changes, and each lasting record with who writes and who reads it.
//!
//! larch can look whether a named test is there. Whether the list is complete it
//! can't tell.

use super::epic_snapshot::items;

/// What the heading of the list has in its name.
const HEADING: &str = "lasting change";

/// A test that the list names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Named {
    /// The file that it stands in.
    pub path: String,
    pub name: String,
}

/// The list of one description.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Listed {
    pub tests: Vec<Named>,
    pub records: usize,
}

/// What an item of the list begins with and what comes behind that, without the marks that
/// Markdown has for a list, a task and bold text.
fn parts(item: &str) -> (String, &str) {
    let text = item.trim_start();
    let text = text.trim_start_matches(|c: char| c.is_ascii_digit() || "-*+.)".contains(c));
    let text = text.trim_start();
    let task = ["[ ]", "[x]", "[X]"]
        .iter()
        .find_map(|it| text.strip_prefix(it));
    let text = task
        .unwrap_or(text)
        .trim_start()
        .trim_start_matches(['*', '_']);
    let end = text
        .find(|c: char| !c.is_alphabetic())
        .unwrap_or(text.len());
    let (word, rest) = text.split_at(end);
    (word.to_lowercase(), rest)
}

/// The list that `description` has below its heading, an empty one without any.
///
/// # Errors
/// An item that is neither a test nor a record, and a test that doesn't name a file and
/// itself, both between backticks.
pub fn listed(description: &str) -> Result<Listed, String> {
    let mut listed = Listed::default();
    for (_, item) in items(description, |name| name.contains(HEADING)) {
        let (word, rest) = parts(&item);
        if word == "record" {
            listed.records += 1;
            continue;
        }
        let mut quoted = rest.split('`').skip(1).step_by(2).map(str::trim);
        let mut next = || {
            quoted
                .next()
                .filter(|it| !it.is_empty() && !it.ends_with("::"))
        };
        let (true, Some(path), Some(name)) = (word == "test", next(), next()) else {
            return Err(format!(
                "the list of lasting changes has an item that is neither - test `<file>`: `<its name>`: <the failure> nor - record `<what>`: <who writes and reads it>: {}",
                item.trim()
            ));
        };
        listed.tests.push(Named {
            path: path.to_owned(),
            name: name.to_owned(),
        });
    }
    Ok(listed)
}

impl Named {
    /// Whether `text`, its file's, has the test: its name outside a line of comment. That
    /// name may be given with its module.
    #[must_use]
    pub fn is_in(&self, text: &str) -> bool {
        let name = self.name.rsplit("::").next().unwrap_or(&self.name);
        let is_of_name = |c: char| c.is_alphanumeric() || c == '_';
        let is_comment = |line: &&str| {
            let line = line.trim_start();
            let marked = ["//", "#", "*", "/*"].iter().any(|it| line.starts_with(it));
            marked && !line.starts_with("#[")
        };
        text.lines().filter(|it| !is_comment(it)).any(|line| {
            line.match_indices(name).any(|(at, _)| {
                !line[..at].ends_with(is_of_name)
                    && !line[at + name.len()..].starts_with(is_of_name)
            })
        })
    }
}

#[cfg(test)]
mod lasting_changes_tests {
    use super::*;

    const LIST: &str = "It keeps the login.\n\n## Lasting changes\n\n- test `src/auth.rs`: `tests::cut_between_note_and_push`: the note is written, and the push fails\n- record `login.json`: written by `login`, read by `logout`;\n  when it is lost, the next login writes it again\n\n## Acceptance\n\n- test `other`: no list of tests\n";

    #[test]
    fn a_description_lists_its_lasting_changes() {
        let list = listed(LIST).expect("a list");
        assert_eq!(
            (list.tests[0].path.as_str(), list.tests.len(), list.records),
            ("src/auth.rs", 1, 1)
        );
        assert!(list.tests[0].is_in("fn cut_between_note_and_push() {}"));
        assert!(!list.tests[0].is_in("fn another() {}"));
        assert_eq!(listed("It keeps the login."), Ok(Listed::default()));
        assert!(!list.tests[0].is_in("fn cut_between_note_and_push_again() {}"));
        assert!(!list.tests[0].is_in("// cut_between_note_and_push is to be written"));
        for item in ["1. test", "- **Test**", "* [ ] test"] {
            let list = listed(&format!(
                "# Lasting changes\n{item} `a.rs`: `t`: it fails\n"
            ));
            assert_eq!(list.map(|it| it.tests.len()), Ok(1), "{item}");
        }
        for item in [
            "test of everything",
            "test `a.rs`: `tests::`: it fails",
            "the login",
        ] {
            let fault = listed(&format!("# Lasting changes\n- {item}\n"));
            assert!(fault.is_err_and(|why| why.contains(item)), "{item}");
        }
    }
}
