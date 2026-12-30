//! Which tests run where. `test-sets.tsv` names those that don't run on the Mac
//! before every push, and is the one place that says so. `docs/validate.md`
//! tells what goes there.

const TEST_SETS: &str = include_str!("../test-sets.tsv");

/// The tests of a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tests {
    /// All but those that the list leaves to GitHub.
    #[default]
    Mac,
    /// All, as GitHub runs them for each pull request and after its merge.
    All,
}

impl Tests {
    pub const EACH: [Self; 2] = [Self::Mac, Self::All];

    /// How `TESTS` and a receipt name it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mac => "mac",
            Self::All => "all",
        }
    }

    pub fn named(name: &str) -> Result<Self, String> {
        let mut each = Self::EACH.into_iter();
        each.find(|tests| tests.name() == name)
            .ok_or_else(|| format!("TESTS is mac or all, not {name}"))
    }

    /// The call of a target of the Makefile for these tests.
    pub fn call(self, target: &str) -> String {
        match self {
            Self::Mac => format!("make {target}"),
            Self::All => format!("make {target} TESTS=all"),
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
    /// Whether it stays on the Mac all the same.
    pub on_mac: bool,
}

/// What a line of the list says, or what is wrong with it.
fn mark_of(line: &str) -> Result<Mark<'_>, &'static str> {
    let columns: Vec<&str> = line.split('\t').collect();
    let [program, test, set, reason] = columns[..] else {
        return Err("not a program, a test, a set and a reason");
    };
    // It becomes an argument.
    let is_name = |byte: u8| byte.is_ascii_alphanumeric() || b"_:-/".contains(&byte);
    if [program, test].contains(&"")
        || !program.bytes().chain(test.bytes()).all(is_name)
        || test.starts_with('-')
    {
        return Err("no name of a program or a test");
    }
    if reason.trim().is_empty() {
        return Err("no reason");
    }
    let on_mac = match set {
        "mac" => true,
        "github" => false,
        _ => return Err("the set is neither mac nor github"),
    };
    Ok(Mark {
        program,
        test,
        on_mac,
    })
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

/// The tests that such a run leaves out.
pub fn left_out(tests: Tests) -> Result<Vec<Mark<'static>>, String> {
    let mut marks = marks(TEST_SETS)?;
    marks.retain(|mark| tests == Tests::Mac && !mark.on_mac);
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
        let checked = [
            "larch-adapters/larch_adapters",
            "larch-cli/integration",
            "larch-cli/larch_cli",
            "larch-test-support/in_process_fixtures",
            "larch-test-support/in_process_git",
            "larch-test-support/larch_test_support",
            "larch-test-support/recorded_git",
        ];
        assert!(marks.iter().all(|mark| checked.contains(&mark.program)));
        assert_eq!(left_out(Tests::All), Ok(Vec::new()));
        let left_out = left_out(Tests::Mac).expect("marks");
        assert!(left_out.iter().all(|mark| !mark.on_mac));
    }

    #[test]
    fn a_line_that_is_not_right_is_refused() {
        assert_eq!(
            marks("# a comment\na/a\tb::c\tgithub\tslow\n"),
            Ok(vec![Mark {
                program: "a/a",
                test: "b::c",
                on_mac: false
            }])
        );
        for (list, why) in [
            ("a/a\tb\tgithub", "a reason"),
            ("a/a\tb\tgithub\t \n", "no reason"),
            ("a/a\t--b\tgithub\tslow\n", "no name"),
            ("a/a\tb c\tgithub\tslow\n", "no name"),
            ("a/a\tb\tgithub\tslow\t\n", "a reason"),
            ("a/a\t\tgithub\tslow\n", "no name"),
            ("a/a\tb\tlinux\tslow\n", "neither mac nor github"),
            ("a/a\tb\tgithub\tslow\na/a\tb\tmac\tslow\n", "twice"),
            ("a/a\tc\tgithub\tslow\na/a\tb\tgithub\tslow\n", "not sorted"),
        ] {
            let told = marks(list).expect_err(list);
            assert!(told.contains(why), "{told}");
        }
    }

    #[test]
    fn a_run_has_a_name_and_no_other_is_known() {
        for tests in Tests::EACH {
            assert_eq!(Tests::named(tests.name()), Ok(tests));
        }
        assert!(Tests::named("pr").is_err());
        assert_eq!(Tests::Mac.call("validate-wait"), "make validate-wait");
        assert_eq!(Tests::All.call("validate"), "make validate TESTS=all");
    }
}
