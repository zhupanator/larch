//! Names the unit tests of larch-cli that are heavy and have no line in
//! `test-sets.tsv` (#10267, `docs/rust-testing.md`, "Heavy unit tests").
//!
//! `heavy-tests <tests> <counts> <sets> [<again>]`: the tests that a shard ran, one a
//! line, what `crates/larch-unit-test-starts/src/files.c` wrote for them, and the marks.
//! With `<again>` none fails: those over the limit get a warning, and that file their
//! names, one a line, to be run and judged once more. A test that asks until another
//! thread is done makes more calls on a busy machine.

use std::{collections::BTreeMap, env, fs, process::ExitCode};

/// Above these a test without a mark fails the shard. The numbers are Linux's.
const MOST: Counts = Counts {
    opens: 6_000,
    changes: 3_000,
    milliseconds: u64::MAX,
};
/// Above these it is named. The time only names, since the runners differ.
const MUCH: Counts = Counts {
    opens: 4_000,
    changes: 2_000,
    milliseconds: 2_200,
};

#[derive(Clone, Copy, Default)]
struct Counts {
    opens: u64,
    changes: u64,
    milliseconds: u64,
}

impl Counts {
    const fn over(self, limit: Self) -> bool {
        self.opens > limit.opens
            || self.changes > limit.changes
            || self.milliseconds > limit.milliseconds
    }
}

/// What to print: a warning for a test that is near the limit, an error with its name
/// for one over it.
#[derive(Default)]
struct Judged<'a> {
    warnings: Vec<String>,
    errors: Vec<(&'a str, String)>,
}

///
/// # Errors
/// A line that can't be read, or a test without its counts.
fn judge<'a>(tests: &'a str, counts: &str, sets: &str) -> Result<Judged<'a>, String> {
    let mut found: BTreeMap<&str, Counts> = BTreeMap::new();
    for line in counts.lines() {
        let numbers = |text: &str| text.parse::<u64>().ok();
        let read = match line.split('\t').collect::<Vec<_>>()[..] {
            [test, opens, changes, time] => numbers(opens)
                .zip(numbers(changes))
                .zip(numbers(time))
                .map(|((opens, changes), milliseconds)| (test, opens, changes, milliseconds)),
            _ => None,
        };
        let (test, opens, changes, milliseconds) =
            read.ok_or_else(|| format!("not the counts of a test: {line}"))?;
        // A test that runs itself again has more than one line.
        let sum = found.entry(test).or_default();
        sum.opens += opens;
        sum.changes += changes;
        sum.milliseconds += milliseconds;
    }
    let marked: Vec<&str> = sets
        .lines()
        .filter_map(|line| {
            line.strip_prefix("larch-cli/larch_cli\t")?
                .split('\t')
                .next()
        })
        .collect();
    let mut judged = Judged::default();
    for test in tests.lines() {
        let counts = *found
            .get(test)
            .ok_or_else(|| format!("nothing counted the file calls of {test}"))?;
        // Each process opens some files before its test begins.
        if counts.opens == 0 {
            return Err(format!("the counting misses the opens of {test}"));
        }
        if marked.contains(&test) || !counts.over(MUCH) {
            continue;
        }
        let Counts {
            opens,
            changes,
            milliseconds,
        } = counts;
        let what = format!(
            "title=Heavy unit test::{test} makes {opens} opens and {changes} file changes and takes {milliseconds} ms of processor time."
        );
        if counts.over(MOST) {
            let advice = "A test without a mark may make 6000 and 3000. Give it the state it needs in place of the steps that lead there, or test the logic in larch-core, or mark it in crates/larch-validate/test-sets.tsv.";
            judged
                .errors
                .push((test, format!("::error {what} {advice}")));
        } else {
            judged.warnings.push(format!(
                "::warning {what} That is much for a test that runs on every Mac."
            ));
        }
    }
    Ok(judged)
}

/// Whether the shard is right so far.
fn run(files: &[String]) -> Result<bool, String> {
    let (files, again) = match files {
        [files @ .., again] if files.len() == 3 => (files, Some(again)),
        _ => (files, None),
    };
    let [tests, counts, sets] = files else {
        return Err("usage: heavy-tests <tests> <counts> <sets> [<again>]".to_owned());
    };
    let read = |file: &String| fs::read_to_string(file).map_err(|error| format!("{file}: {error}"));
    let tests = read(tests)?;
    let judged = judge(&tests, &read(counts)?, &read(sets)?)?;
    for warning in judged.warnings {
        println!("{warning}");
    }
    if let Some(again) = again {
        for (_, error) in &judged.errors {
            println!("{}", error.replacen("::error", "::warning", 1));
        }
        let names: Vec<&str> = judged.errors.iter().map(|(test, _)| *test).collect();
        fs::write(again, names.join("\n")).map_err(|error| format!("{again}: {error}"))?;
        return Ok(true);
    }
    for (_, error) in &judged.errors {
        println!("{error}");
    }
    Ok(judged.errors.is_empty())
}

fn main() -> ExitCode {
    let files: Vec<String> = env::args().skip(1).collect();
    match run(&files) {
        Ok(right) => ExitCode::from(u8::from(!right)),
        Err(error) => {
            println!("::error title=Heavy unit tests::{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{judge, run};
    use std::{env, fs, process};

    const SETS: &str =
        "larch-cli/larch_cli\ta::marked\tgithub\tslow\nother/other\ta::plain\tgithub\tslow\n";

    /// The warnings, and the tests over the limit.
    fn of<'a>(tests: &'a str, counts: &str) -> (Vec<String>, Vec<&'a str>) {
        let judged = judge(tests, counts, SETS).expect("counts");
        for (test, error) in &judged.errors {
            assert!(
                error.starts_with("::error title=Heavy unit test::"),
                "{error}"
            );
            assert!(error.contains(&format!("{test} makes ")), "{error}");
        }
        let over = judged.errors.iter().map(|(test, _)| *test).collect();
        (judged.warnings, over)
    }

    #[test]
    fn a_light_or_marked_test_is_not_named() {
        let counts = "a::plain\t4000\t2000\t2200\na::marked\t90000\t9000\t9000\n";
        assert_eq!(of("a::plain\na::marked\n", counts), (vec![], vec![]));
    }

    #[test]
    fn a_heavy_test_without_a_mark_is_named_and_over_the_limit_an_error() {
        for (counts, over) in [
            ("4001\t1\t1", false),
            ("1\t2001\t1", false),
            ("6000\t3000\t1", false),
            ("6001\t1\t1", true),
            ("1\t3001\t1", true),
            ("1\t1\t99999", false),
        ] {
            let (warnings, errors) = of("a::plain\n", &format!("a::plain\t{counts}\n"));
            assert_eq!(
                (warnings.len(), errors.len()),
                if over { (0, 1) } else { (1, 0) }
            );
        }
    }

    #[test]
    fn the_processes_of_a_test_count_together() {
        let counts = "a::plain\t3500\t1\t1\na::plain\t3500\t1\t1\n";
        assert_eq!(of("a::plain\n", counts).1, ["a::plain"]);
    }

    #[test]
    fn a_count_that_is_missing_or_broken_is_an_error() {
        for counts in [
            "",
            "a::plain\t0\t0\t1\n",
            "a::plain\t1\t1\n",
            "a::plain\tx\t1\t1\n",
        ] {
            assert!(judge("a::plain\n", counts, SETS).is_err(), "{counts}");
        }
    }

    #[test]
    fn a_first_look_fails_none_and_names_those_to_run_again() {
        let folder = env::temp_dir().join(format!("larch-heavy-tests-{}", process::id()));
        fs::create_dir(&folder).expect("a folder");
        let file = |name: &str, text: &str| {
            let path = folder.join(name);
            fs::write(&path, text).expect("a file");
            path.display().to_string()
        };
        let mut files = vec![
            file("tests", "a::light\na::one\na::two\n"),
            file(
                "counts",
                "a::light\t1\t1\t1\na::one\t7000\t1\t1\na::two\t1\t4000\t1\n",
            ),
            file("sets", SETS),
        ];
        assert_eq!(run(&files), Ok(false));
        files.push(file("again", ""));
        assert_eq!(run(&files), Ok(true));
        assert_eq!(
            fs::read_to_string(&files[3]).expect("names"),
            "a::one\na::two"
        );
        files.push(String::new());
        assert!(run(&files).is_err());
        fs::remove_dir_all(folder).expect("remove the folder");
    }
}
