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

/// What a line of the list says, or what is wrong with it.
fn mark_of(line: &str) -> Result<Mark<'_>, &'static str> {
    let mut words = line.split('\t');
    let mut word = || words.next().filter(|word| !word.trim().is_empty());
    let (Some(program), Some(test), Some(set), Some(_reason), None) =
        (word(), word(), word(), word(), word())
    else {
        return Err("not a program, a test, a set and a reason");
    };
    // It becomes an argument, and a part of an expression for nextest.
    let is_name = |byte: u8| byte.is_ascii_alphanumeric() || b"_:-/".contains(&byte);
    if !program.bytes().chain(test.bytes()).all(is_name) || test.starts_with('-') {
        return Err("no name of a program or a test");
    }
    let set = Set::ALL.into_iter().find(|one| one.mark() == set);
    let set = set.ok_or("the set is not mac, pr or merge")?;
    Ok(Mark { program, test, set })
}

/// The lines of `list`, sorted by program and test, each once.
pub fn marks(list: &str) -> Result<Vec<Mark<'_>>, String> {
    let lines = (1..).zip(list.lines());
    let marks = lines
        .filter(|(_, line)| !line.starts_with('#'))
        .map(|(number, line)| {
            mark_of(line).map_err(|why| format!("test-sets.tsv, line {number}: {why}: {line}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let key = |mark: &Mark| (mark.program.to_owned(), mark.test.to_owned());
    if let Some([_, second]) = marks.array_windows().find(|[a, b]| key(a) >= key(b)) {
        return Err(format!(
            "test-sets.tsv: not sorted, or there twice: {}",
            second.test
        ));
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
            ("a/a\tb\tpr", "a reason"),
            ("a/a\tb\tpr\t \n", "a reason"),
            ("a/a\t--b\tpr\tslow\n", "no name"),
            ("a/a\tb c\tpr\tslow\n", "no name"),
            ("a/a\tb\tpr\tslow\tmore\n", "a reason"),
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
