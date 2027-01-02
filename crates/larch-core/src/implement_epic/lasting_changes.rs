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

/// What `word` begins in an item of a list, `None` for another item.
fn behind<'a>(item: &'a str, word: &str) -> Option<&'a str> {
    let text = item
        .trim_start()
        .trim_start_matches(['-', '*', '+'])
        .trim_start();
    let rest = text.strip_prefix(word)?;
    rest.starts_with([' ', ':']).then_some(rest)
}

/// The list that `description` has below its heading, an empty one without any.
///
/// # Errors
/// An item `test` that doesn't name a file and a test, both between backticks.
pub fn listed(description: &str) -> Result<Listed, String> {
    let mut listed = Listed::default();
    for (_, item) in items(description, |name| name.contains(HEADING)) {
        if behind(&item, "record").is_some() {
            listed.records += 1;
        } else if let Some(rest) = behind(&item, "test") {
            let mut quoted = rest.split('`').skip(1).step_by(2).map(str::trim);
            let (Some(path), Some(name)) = (
                quoted.next().filter(|it| !it.is_empty()),
                quoted.next().filter(|it| !it.is_empty()),
            ) else {
                return Err(format!(
                    "the list of lasting changes has an item that isn't of the form - test `<file>`: `<its name>`: <the failure>: {}",
                    item.trim()
                ));
            };
            listed.tests.push(Named {
                path: path.to_owned(),
                name: name.to_owned(),
            });
        }
    }
    Ok(listed)
}

impl Named {
    /// Whether `text`, its file's, has the test. Its name may be given with its module.
    #[must_use]
    pub fn is_in(&self, text: &str) -> bool {
        let name = self.name.rsplit("::").next().unwrap_or(&self.name);
        text.contains(name)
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
        let fault = listed("# Lasting changes\n- test of everything\n");
        assert!(fault.is_err_and(|why| why.contains("test of everything")));
    }
}
