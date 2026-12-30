//! Which tests run where. `test-sets.tsv` names those that don't run on the Mac
//! before every push, and is the one place that says so. `docs/validate.md`
//! tells what goes there.

const TEST_SETS: &str = include_str!("../test-sets.tsv");

/// The sets, from the first to run to the last. A run of one has all before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Set {
    /// Runs everywhere. A test that the list doesn't name is in it.
    #[default]
    Mac,
    /// Runs on GitHub, for a pull request and after its merge.
    Pr,
    /// Runs on GitHub after a merge.
    Merge,
}

impl Set {
    pub const ALL: [Self; 3] = [Self::Mac, Self::Pr, Self::Merge];

    /// The run of this set and all before it, as `TESTS` and a receipt name it.
    pub const fn run(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::Pr => "pr",
            Self::Merge => "all",
        }
    }

    pub fn of_run(name: &str) -> Result<Self, String> {
        let mut all = Self::ALL.into_iter();
        all.find(|set| set.run() == name)
            .ok_or_else(|| format!("TESTS is mac, pr or all, not {name}"))
    }

    const fn mark(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::Pr => "pr",
            Self::Merge => "merge",
        }
    }
}

/// A line of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark<'a> {
    /// Cargo's `package/target`.
    pub program: &'a str,
    /// Its full name.
    pub test: &'a str,
    pub set: Set,
}

/// The lines of `list`, sorted by program and test, each once.
pub fn marks(list: &str) -> Result<Vec<Mark<'_>>, String> {
    let mut marks: Vec<Mark<'_>> = Vec::new();
    for (index, line) in list.lines().enumerate() {
        if line.starts_with('#') {
            continue;
        }
        let wrong = |what: &str| format!("test-sets.tsv, line {}: {what}: {line}", index + 1);
        let columns: Vec<&str> = line.split('\t').collect();
        let [program, test, set, reason] = columns[..] else {
            return Err(wrong("not four columns"));
        };
        let plain = |word: &str| {
            !word.is_empty()
                && word
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_:-/".contains(&byte))
        };
        if !plain(program) || !plain(test) || test.starts_with('-') || reason.trim().is_empty() {
            return Err(wrong("no program, test or reason"));
        }
        let set = Set::ALL.into_iter().find(|one| one.mark() == set);
        let set = set.ok_or_else(|| wrong("the set is not mac, pr or merge"))?;
        if marks
            .last()
            .is_some_and(|last| (last.program, last.test) >= (program, test))
        {
            return Err(wrong("not sorted, or there twice"));
        }
        marks.push(Mark { program, test, set });
    }
    Ok(marks)
}

/// The tests that a run of `set` leaves out.
pub fn left_out(set: Set) -> Result<Vec<Mark<'static>>, String> {
    let mut marks = marks(TEST_SETS)?;
    marks.retain(|mark| mark.set > set);
    Ok(marks)
}

/// The arguments with which a test program leaves out exactly these.
pub fn skipping<'a>(left_out: impl IntoIterator<Item = &'a Mark<'a>>) -> Vec<String> {
    let skips = left_out
        .into_iter()
        .flat_map(|mark| ["--skip".to_owned(), mark.test.to_owned()]);
    let mut arguments: Vec<String> = skips.collect();
    if !arguments.is_empty() {
        // Without it a name also stands for every test whose name has it inside.
        arguments.insert(0, "--exact".to_owned());
    }
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_right() {
        let marks = marks(TEST_SETS).expect("the list");
        // In each of these programs a test demands that its marks name tests.
        // Another one needs such a test before it gets marks.
        let checked = ["larch-cli/larch", "larch-cli/integration"];
        assert!(marks.iter().all(|mark| checked.contains(&mark.program)));
        assert_eq!(left_out(Set::Merge), Ok(Vec::new()));
        let (mac, pr) = (left_out(Set::Mac), left_out(Set::Pr));
        assert!(mac.expect("marks").len() >= pr.expect("marks").len());
    }

    #[test]
    fn a_line_that_is_not_right_is_refused() {
        assert_eq!(
            marks("# a comment\na/a\tb::c\tmerge\tslow\n"),
            Ok(vec![Mark {
                program: "a/a",
                test: "b::c",
                set: Set::Merge
            }])
        );
        for (list, why) in [
            ("a/a\tb\tpr", "four columns"),
            ("a/a\tb\tpr\t \n", "reason"),
            ("a/a\t--b\tpr\tslow\n", "no program, test"),
            ("a/a\tb c\tpr\tslow\n", "no program, test"),
            ("a/a\tb\tlinux\tslow\n", "mac, pr or merge"),
            ("a/a\tb\tpr\tslow\na/a\tb\tmerge\tslow\n", "twice"),
            ("a/a\tc\tpr\tslow\na/a\tb\tpr\tslow\n", "not sorted"),
        ] {
            let told = marks(list).expect_err(list);
            assert!(told.contains(why), "{told}");
        }
    }

    #[test]
    fn a_run_is_named_by_the_last_set_in_it() {
        for set in Set::ALL {
            assert_eq!(Set::of_run(set.run()), Ok(set));
        }
        assert!(Set::of_run("merge").is_err());
    }
}
