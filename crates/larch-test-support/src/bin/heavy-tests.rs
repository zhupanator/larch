//! Names the unit tests of larch-cli that are heavy and have no line in
//! `test-sets.tsv` (#10267, `docs/rust-testing.md`, "Heavy unit tests").
//!
//! `heavy-tests <tests> <counts> <sets>`: the tests that a shard ran, one a line, what
//! `crates/larch-unit-test-starts/src/files.c` wrote for them, and the marks.

use std::{collections::BTreeMap, env, fs, process::ExitCode};

/// Above these a test without a mark fails the shard. The numbers are Linux's.
const MOST: Counts = Counts {
    opens: 4_000,
    changes: 2_000,
    milliseconds: u64::MAX,
};
/// Above these it is named. The time only names, since the runners differ.
const MUCH: Counts = Counts {
    opens: 3_000,
    changes: 1_500,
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

/// The lines to print, and whether the shard fails.
///
/// # Errors
/// A line that can't be read, or a test without its counts.
fn judge(tests: &str, counts: &str, sets: &str) -> Result<(Vec<String>, bool), String> {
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
        .filter_map(|line| line.strip_prefix("larch-cli/larch\t")?.split('\t').next())
        .collect();
    let (mut lines, mut fails) = (Vec::new(), false);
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
        let too_much = counts.over(MOST);
        fails |= too_much;
        lines.push(format!(
            "::{} title=Heavy unit test::{test} makes {} opens and {} file changes and takes {} ms of processor time. {}",
            if too_much { "error" } else { "warning" },
            counts.opens,
            counts.changes,
            counts.milliseconds,
            if too_much {
                "A test without a mark may make 4000 and 2000. Give it the state it needs in place of the steps that lead there, or test the logic in larch-core, or mark it in crates/larch-validate/test-sets.tsv."
            } else {
                "That is much for a test that runs on every Mac."
            }
        ));
    }
    Ok((lines, fails))
}

fn main() -> ExitCode {
    let files: Vec<String> = env::args().skip(1).collect();
    let [tests, counts, sets] = &files[..] else {
        eprintln!("usage: heavy-tests <tests> <counts> <sets>");
        return ExitCode::from(2);
    };
    let read = |file: &String| fs::read_to_string(file).map_err(|error| format!("{file}: {error}"));
    let judged = read(tests).and_then(|tests| judge(&tests, &read(counts)?, &read(sets)?));
    match judged {
        Ok((lines, fails)) => {
            for line in lines {
                println!("{line}");
            }
            ExitCode::from(u8::from(fails))
        }
        Err(error) => {
            println!("::error title=Heavy unit tests::{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::judge;

    const SETS: &str = "larch-cli/larch\ta::marked\tpr\tslow\nother/other\ta::plain\tpr\tslow\n";

    fn of(tests: &str, counts: &str) -> (Vec<String>, bool) {
        judge(tests, counts, SETS).expect("counts")
    }

    #[test]
    fn a_light_or_marked_test_is_not_named() {
        let counts = "a::plain\t3000\t1500\t2200\na::marked\t90000\t9000\t9000\n";
        assert_eq!(of("a::plain\na::marked\n", counts), (vec![], false));
    }

    #[test]
    fn a_heavy_test_without_a_mark_is_named_and_from_the_limit_on_fails() {
        for (counts, fails) in [
            ("3001\t1\t1", false),
            ("1\t1501\t1", false),
            ("4000\t2000\t1", false),
            ("4001\t1\t1", true),
            ("1\t2001\t1", true),
            ("1\t1\t99999", false),
        ] {
            let (lines, failed) = of("a::plain\n", &format!("a::plain\t{counts}\n"));
            assert_eq!((lines.len(), failed), (1, fails), "{counts}");
            assert!(lines[0].starts_with(if fails { "::error" } else { "::warning" }));
            assert!(lines[0].contains("a::plain makes "), "{}", lines[0]);
        }
    }

    #[test]
    fn the_processes_of_a_test_count_together() {
        let counts = "a::plain\t2500\t1\t1\na::plain\t2500\t1\t1\n";
        assert!(of("a::plain\n", counts).1);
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
}
