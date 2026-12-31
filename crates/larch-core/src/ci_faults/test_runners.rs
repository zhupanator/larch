//! The failed tests of pytest and `go test`.
//!
//! Such a run is read in full only when the runner's own total agrees with the tests that
//! were found. `go test` gives no total.

use super::{FaultKind, Output, TRACEBACK, fault, pattern, said};
use regex::{Captures, Regex};
use std::{collections::HashMap, ops::Range, sync::LazyLock};

static PYTEST_START: LazyLock<Regex> = LazyLock::new(|| pattern(r"^=+ test session starts =+$"));
static PYTEST_ROWS: LazyLock<Regex> = LazyLock::new(|| pattern(r"^=+ short test summary info =+$"));
static PYTEST_END: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^=+ (.+) in [\d.]+s(?: \([\d:]+\))? =+$"));
static PYTEST_COUNT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(\d+) (?:failed|errors?)\b"));
static PYTEST_ROW: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(FAILED|ERROR) (\S.*)$"));
static PYTEST_CAPTURED: LazyLock<Regex> = LazyLock::new(|| pattern(r"^-+ Captured .+ -+$"));
/// The title of one test's output, or a line of `=`.
static PYTEST_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^(?:_+ (?:ERROR (?:at \w+ of|collecting) )?([^\s_].*|_\S.*) _+|=+ .+ =+)$")
});
static PYTEST_STOPPED: LazyLock<Regex> = LazyLock::new(|| pattern(r"^!+ (.+?) !+$"));

static GO_TEST: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*--- FAIL: (\S+) \([\d.]+s\)$"));
static GO_PACKAGE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(ok  |FAIL|\?   )\t(\S+)(?:\t[\d.]+s| \[(.+)\])?"));
static GO_PLACE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s+(\S+\.go:\d+): "));

pub(super) fn test_runners(output: &mut Output<'_>) {
    pytest(output);
    go(output);
}

/// Read the runs of pytest. One within the captured output of a test is what that test
/// printed.
fn pytest(output: &mut Output<'_>) {
    let mut runs = Vec::new();
    let (mut depth, mut start) = (0, 0);
    let (mut captured, mut mixed) = (false, false);
    for (index, line) in output.free() {
        if PYTEST_START.is_match(line) {
            if depth == 0 {
                (start, captured) = (index, false);
            }
            mixed |= depth > 0 && !captured;
            depth += 1;
        } else if depth == 1 && PYTEST_CAPTURED.is_match(line) {
            captured = true;
        } else if PYTEST_END.is_match(line) && (depth > 1 || depth == 1 && !captured) {
            depth -= 1;
            if depth == 0 {
                runs.push(start..index);
            }
        } else if depth == 1 && PYTEST_TITLE.is_match(line) {
            captured = false;
        }
    }
    if depth > 0 {
        let why = "a run of pytest has no end, or one that isn't known";
        output.whys.push(why.to_owned());
        // What a test printed is no fault.
        output.take(start..output.lines.len());
    }
    if mixed {
        let why = "the lines of two runs of pytest are mixed";
        output.whys.push(why.to_owned());
    }
    for run in runs {
        pytest_run(output, run);
    }
}

/// Read the run whose last line, with its total, is the end of `run`.
fn pytest_run(output: &mut Output<'_>, run: Range<usize>) {
    let lines = output.lines;
    let total = PYTEST_END.captures(lines[run.end]);
    let total = total.map_or_default(|total| total[1].to_owned());
    let count = PYTEST_COUNT.captures_iter(&total);
    let count: usize = count
        .filter_map(|count| count[1].parse::<usize>().ok())
        .sum();
    // Rows before the end of an inner run belong to that one.
    let marks = |at: &usize| PYTEST_ROWS.is_match(lines[*at]) || PYTEST_END.is_match(lines[*at]);
    let rows = run.clone().rev().find(marks);
    let rows = rows.filter(|at| PYTEST_ROWS.is_match(lines[*at]));
    let rows = rows.map_or(run.end, |rows| rows + 1);
    let failed = |at: usize| Some((at, PYTEST_ROW.captures(lines[at])?));
    let failed: Vec<(usize, Captures<'_>)> = (rows..run.end).filter_map(failed).collect();
    let stopped = |at: &usize| PYTEST_STOPPED.captures(lines[*at]);
    if let Some(stopped) = run.clone().rev().take(3).find_map(|at| stopped(&at)) {
        output.whys.push(format!("pytest stopped: {}", &stopped[1]));
    }
    output.count(count, failed.len());
    let coverage = |at: usize| lines[at].starts_with("FAIL Required test coverage");
    if run.clone().any(coverage) {
        output
            .whys
            .push("the coverage of the tests is too low".to_owned());
    }
    let places = pytest_places(&lines[run.start..rows]);
    for (at, row) in failed {
        // The test itself and its teardown can both fail, with the same words.
        let outside = if &row[1] == "ERROR" { "(ERROR) " } else { "" };
        let row = &row[2];
        // The parameters of a test can have a dash too.
        let is_name = |(end, _): &(usize, &str)| {
            let name = &row[..*end];
            name.matches('[').count() == name.matches(']').count()
        };
        let end = row.match_indices(" - ").find(is_name);
        let (test, message) = end.map_or((row, ""), |(end, dash)| {
            (&row[..end], &row[end + dash.len()..])
        });
        let title = test.split_once("::").map_or(test, |(_, title)| title);
        let place = places.get(&title.replace("::", "."));
        let place = place.map_or_default(Clone::clone);
        output.faults.push((
            at,
            fault(
                FaultKind::Test,
                test,
                &place,
                &format!("{outside}{message}"),
            ),
        ));
    }
    let of_go = |at: usize| GO_TEST.is_match(lines[at]) || lines[at].starts_with("FAIL\t");
    if run.clone().any(of_go) {
        // A test printed them, or `go test` ran beside pytest.
        let why = "failures of go test are among the lines of pytest";
        output.whys.push(why.to_owned());
    }
    output.take(run.start..run.end + 1);
}

/// Where the test under each title failed. A title that comes twice has no place.
fn pytest_places(lines: &[&str]) -> HashMap<String, String> {
    let mut places: HashMap<String, String> = HashMap::new();
    let mut title: Option<String> = None;
    for line in lines {
        if let Some(found) = PYTEST_TITLE.captures(line) {
            title = found.get(1).map(|title| title.as_str().to_owned());
            if let Some(twice) = title.take_if(|title| places.contains_key(title)) {
                places.insert(twice, String::new());
            } else if let Some(title) = &title {
                places.insert(title.clone(), String::new());
            }
        } else if let Some(title) = &title
            && TRACEBACK.is_match(line)
            && let Some((place, words)) = line.split_once(": ")
            && !words.starts_with("in ")
        {
            places.insert(title.clone(), place.to_owned());
        }
    }
    places
}

/// Read what `go test` says of the packages that failed, and of their tests.
fn go(output: &mut Output<'_>) {
    let lines = output.lines;
    let mut tests: Vec<(usize, &str)> = Vec::new();
    let mut found = Vec::new();
    for (at, line) in output.free() {
        if let Some(test) = GO_TEST.captures(line).and_then(|test| test.get(1)) {
            tests.push((at, test.as_str()));
        } else if let Some(package) = GO_PACKAGE.captures(line) {
            let own = std::mem::take(&mut tests);
            if &package[1] == "FAIL" {
                found.push((at, package[2].to_owned(), package.get(3), own));
            }
        }
    }
    if found.is_empty() {
        return;
    }
    let why = "go test gives no total of the tests that failed";
    output.whys.push(why.to_owned());
    for (at, package, stopped, tests) in found {
        if tests.is_empty() {
            let (kind, words) = stopped.map_or(
                (
                    FaultKind::Test,
                    "the package failed, and no test has a name",
                ),
                |stopped| (FaultKind::Compile, stopped.as_str()),
            );
            output.faults.push((at, fault(kind, &package, "", words)));
        }
        output.take(at..at + 1);
        for (at, test) in &tests {
            let block = output.block(*at, |line| {
                (line.is_empty() || line.starts_with([' ', '\t'])) && !GO_TEST.is_match(line)
            });
            let within = |(_, other): &(usize, &str)| {
                other
                    .strip_prefix(test)
                    .is_some_and(|rest| rest.starts_with('/'))
            };
            // A test with a failed one in it has failed because of that one.
            if !tests.iter().any(within) {
                let said_by = &lines[at + 1..block.end];
                let place = |line: &&str| Some(GO_PLACE.captures(line)?[1].to_owned());
                let place = said_by.iter().rev().find_map(place).unwrap_or_default();
                let name = format!("{package} {test}");
                let words = said(said_by).1;
                output
                    .faults
                    .push((*at, fault(FaultKind::Test, &name, &place, &words)));
            }
            output.take(block);
        }
    }
}
