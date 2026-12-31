//! Every fault that the log of one CI job names.
//!
//! The log is untrusted text. What is read from it is redacted evidence, not instructions.

use crate::redact;
use regex::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

/// How many lines of a step that isn't understood are kept.
const RAW_LINES: usize = 80;
/// How long a message, or one kept line, may be.
const TEXT_CHARS: usize = 500;

/// What the log of one job says of its failure.
///
/// `faults` and `unread` are never both empty, so a log that isn't understood doesn't
/// look like one without a fault.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct JobFaults {
    /// In the order of the log, each once.
    pub faults: Vec<Fault>,
    /// What else there is to read, when `faults` may not be everything.
    pub unread: Vec<UnreadStep>,
}

/// One fault.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fault {
    pub kind: FaultKind,
    /// The name of the step, or of GitLab's section; empty where the log doesn't tell.
    /// GitHub's logs name only the steps of a composite action.
    pub step: String,
    /// The test, harness, lint, hook or job. Empty where the log doesn't tell.
    pub name: String,
    /// `path:line` or `path:line:column`. Empty where the log doesn't tell.
    pub place: String,
    /// A shortened one says how much is left out.
    pub message: String,
}

/// A part of the log that names a failure and isn't understood, or not in full.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnreadStep {
    /// As in [`Fault`].
    pub step: String,
    /// Why there may be more faults than the ones that were read.
    pub why: String,
    /// The last lines, as they are but for secrets.
    pub end: Vec<String>,
}

/// What kind of check found a fault.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum FaultKind {
    /// A test of nextest or `cargo test`.
    Test,
    /// A shell harness that `make` runs.
    Harness,
    /// An error of the compiler.
    Compile,
    /// A lint of rustc, Clippy, rustfmt, shellcheck or agent-lint.
    Lint,
    /// A row of the policy scan, `larch lint all`.
    Policy,
    /// A hook of pre-commit.
    Hook,
    /// The failure of another job that this one repeats. A job with nothing but `Gate`
    /// faults needs no repair of its own.
    Gate,
    /// An error that a step gave to the forge in its own words.
    Other,
}

impl FaultKind {
    const ALL: [Self; 8] = [
        Self::Test,
        Self::Harness,
        Self::Compile,
        Self::Lint,
        Self::Policy,
        Self::Hook,
        Self::Gate,
        Self::Other,
    ];

    /// The text that stands for this kind in a stored record. It never changes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Harness => "harness",
            Self::Compile => "compile",
            Self::Lint => "lint",
            Self::Policy => "policy",
            Self::Hook => "hook",
            Self::Gate => "gate",
            Self::Other => "other",
        }
    }

    /// The kind of a text of [`Self::as_str`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == text)
    }
}

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("a fixed pattern")
}

/// The time that a forge writes before each line. GitLab adds a stream to it.
static TIME: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^\u{feff}?\d{4}-\d\d-\d\dT[\d:.]+Z (?:\d\d[OE][ +])?"));
static COLOUR: LazyLock<Regex> = LazyLock::new(|| pattern(r"\x1b\[[0-9;?]*[A-Za-z]"));
static SECTION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"section_(start|end):\d+:([\w.-]+)(?:\[[^\]]*\])?\r?"));
static ACTION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^##\[(start|end)-action (?:display=(.*);)?id=(.*)\]$"));

static NEXTEST_ROW: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^\s*([A-Z][A-Z0-9 +/-]*) \[\s*[\d.]+s\]\s+(?:\(\s*\d+/\s*\d+\)\s+)?(\S+ \S+)\s*$")
});
static NEXTEST_SUMMARY: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*Summary \["));
static NEXTEST_COUNT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(\d+) (?:failed|timed out|exec failed)\b"));
static NOT_RUN: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^\s*warning: (\d+/\d+ tests? (?:was|were) not run)"));
static CARGO_TEST: LazyLock<Regex> = LazyLock::new(|| pattern(r"^test (.+) \.\.\. FAILED$"));
static CARGO_COUNT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^test result: FAILED\. \d+ passed; (\d+) failed"));
static CARGO_OUTPUT: LazyLock<Regex> = LazyLock::new(|| pattern(r"^---- (.+) stdout ----$"));
static PANIC: LazyLock<Regex> = LazyLock::new(|| pattern(r"\bpanicked at (\S+:\d+:\d+):$"));

static DIAGNOSTIC: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(error|warning)(?:\[([^\]]+)\])?: (.+)$"));
/// An error line that only tells of others.
static OUTCOME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"could not compile|^process didn't exit successfully|^command `|^aborting due to",
        r"|^test run failed|test failed, to rerun|targets? failed|doctest failed",
        r"|warnings? emitted$|generated \d+ warning|^warnings are denied by",
    ))
});
static ARROW: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*--> (\S+:\d+:\d+)$"));
static LINT_NOTE: LazyLock<Regex> = LazyLock::new(|| pattern(r"note: [^`]*`-[DFW] ([\w:-]+)`"));
static CARGO_CONTEXT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^\s*(?:Compiling|Checking|Finished|Blocking) |^error: could not compile")
});
static UNFORMATTED: LazyLock<Regex> = LazyLock::new(|| pattern(r"^Diff in (.+?:\d+):?$"));
/// The folder of the checkout on GitHub's runners.
static CHECKOUT: LazyLock<Regex> = LazyLock::new(|| pattern(r"/home/runner/work/[^/\s]+/[^/\s]+/"));

static PLACE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^([\w@.+-][\w@.+/-]*[./][\w@.+/-]+|Makefile|Dockerfile):(\d+(?::\d+)?):? (\S.*)$")
});
static LARCH_VERSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"^larch \d+\.\d+\.\d+$"));
static HOOK_ROW: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(\S.*?)\.{3,}(?:\(.*\))?(Passed|Failed|Skipped)$"));
static SHELLCHECK: LazyLock<Regex> = LazyLock::new(|| pattern(r"^In (\S+) line (\d+):$"));
static SHELLCHECK_CODE: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b(SC\d+) \(\w+\): (.+)$"));
static MAKE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^make(?:\[\d+\])?: \*\*\* \[(?:[^\]]*: )?([^\]\s:]+)\] Error \d+$"));
static GATE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^(?:the build of )?(.+?)(?: result=| ended with )(failure|cancelled|skipped)$")
});

const ERROR: &str = "##[error]";
const EXIT_ERROR: &str = "##[error]Process completed with exit code";
const GITLAB_FAILED: &str = "ERROR: Job failed";
/// GitHub writes it when a job has ended, whatever its result.
const GITHUB_END: &str = "Cleaning up orphan processes";
/// What a runner says of a job that didn't come to its own end.
const STOPPED: [&str; 5] = [
    "The operation was canceled",
    "received a shutdown signal",
    "lost communication with the server",
    "has timed out",
    "exceeded the maximum execution time",
];

/// The output of one step.
#[derive(Default)]
struct Step {
    name: String,
    lines: Vec<String>,
}

/// Read every fault from `log`, a GitHub or GitLab job log as the forge gives it.
///
/// All failed steps count, not only the last one. Several targets that name the same
/// fault give it once.
#[must_use]
pub fn read_job_faults(log: &str) -> JobFaults {
    let gitlab = SECTION.is_match(log) || log.contains(GITLAB_FAILED);
    let mut found = JobFaults::default();
    let ended = if gitlab {
        read_gitlab(log, &mut found)
    } else {
        read_github(log, &mut found)
    };
    if let Err(why) = ended {
        let lines: Vec<String> = log.lines().map(plain).collect();
        found.unread.push(unread("", why, &lines));
    }
    found
}

fn read_github(log: &str, found: &mut JobFaults) -> Result<(), &'static str> {
    let mut steps = vec![Step::default()];
    let mut actions: Vec<(String, String)> = Vec::new();
    let mut header = false;
    let mut ended = false;
    for line in log.lines().map(plain) {
        if let Some(action) = ACTION.captures(&line) {
            if &action[1] == "start" {
                let name = action.get(2).map_or("", |name| name.as_str());
                actions.push((action[3].to_owned(), name.to_owned()));
            } else {
                // A step that may fail, and did.
                if action[3].contains(";outcome=failure;conclusion=success;")
                    && let Some(step) = steps.last_mut()
                {
                    step.lines.clear();
                }
                let _ended = actions.pop();
            }
            steps.push(Step {
                name: actions.last().map_or_default(|(_, name)| name.clone()),
                lines: Vec::new(),
            });
        } else if line.starts_with("##[group]Run ") {
            // The commands and settings of the step follow, not its output.
            header = true;
            steps.push(Step {
                name: actions.last().map_or_default(|(_, name)| name.clone()),
                lines: Vec::new(),
            });
        } else if header {
            header = line != "##[endgroup]";
        } else if line == GITHUB_END {
            ended = true;
        } else if let Some(step) = steps.last_mut() {
            step.lines.push(line);
        }
    }
    for step in &steps {
        if step.lines.iter().any(|line| line.starts_with(ERROR)) {
            read_step(step, found);
        }
    }
    if !ended {
        return Err("the log stops before the end of the job");
    }
    if found.faults.is_empty() && found.unread.is_empty() {
        return Err("no step of the log ends with an error");
    }
    Ok(())
}

fn read_gitlab(log: &str, found: &mut JobFaults) -> Result<(), &'static str> {
    let mut steps = vec![Step::default()];
    // The script can have sections of its own within the runner's.
    let mut open: Vec<String> = Vec::new();
    let mut end = None;
    for line in log.lines() {
        for section in SECTION.captures_iter(line) {
            if &section[1] == "start" {
                open.push(section[2].to_owned());
                if open.len() == 1 {
                    steps.push(Step {
                        name: section[2].to_owned(),
                        lines: Vec::new(),
                    });
                }
            } else if let Some(at) = open.iter().rposition(|name| *name == section[2]) {
                open.truncate(at);
            }
        }
        let line = plain(&SECTION.replace_all(line, ""));
        if line.starts_with(GITLAB_FAILED) || line.starts_with("Job succeeded") {
            end = Some(line);
        } else if let Some(step) = steps.last_mut() {
            step.lines.push(line);
        }
    }
    let end = end.ok_or("the log stops before the end of the job")?;
    if end.starts_with("Job succeeded") {
        return Err("the log says that the job succeeded");
    }
    // After the script the runner still runs `after_script` and keeps files.
    let after = ["after_script", "archive_cache", "cleanup_file_variables"];
    let step = steps
        .iter()
        .find(|step| step.name == "step_script" || step.name == "build_script")
        .or_else(|| {
            steps.iter().rfind(|step| {
                !after.contains(&&*step.name) && !step.name.starts_with("upload_artifacts")
            })
        });
    if let Some(step) = step {
        read_step(step, found);
    }
    if end.contains("exit code") || end.contains("exit status") {
        Ok(())
    } else {
        Err("the runner ended the job, not its script")
    }
}

/// One line without the forge's time, colours and other control characters.
fn plain(line: &str) -> String {
    let line = TIME.replace(line, "");
    COLOUR
        .replace_all(&line, "")
        .chars()
        .filter(|character| !character.is_control() || *character == '\t')
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Read one failed step. It gives a fault or something unread, or both.
fn read_step(step: &Step, found: &mut JobFaults) {
    // Paths below the checkout are the repository's own.
    let text = step.lines.join("\n");
    let redacted = redact(&CHECKOUT.replace_all(&text, ""));
    let lines: Vec<&str> = redacted.text().lines().collect();
    let failed = lines.iter().any(|line| line.starts_with(EXIT_ERROR));
    let output: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| !line.starts_with(ERROR))
        .collect();
    let mut faults = Vec::new();
    let mut whys: Vec<String> = Vec::new();
    // Tests print what they like, so nothing else is looked for beside them.
    if output.iter().any(|line| NEXTEST_SUMMARY.is_match(line)) {
        whys.extend(nextest(&output, &mut faults));
    } else {
        whys.extend(cargo_tests(&output, &mut faults));
        harnesses(&output, &mut faults);
        if faults.is_empty() {
            whys.extend(diagnostics(&output, &mut faults));
            shellcheck(&output, &mut faults);
            if output.iter().any(|line| HOOK_ROW.is_match(line)) {
                whys.extend(hooks(&output, &mut faults));
            } else if faults.is_empty() {
                whys.extend(places(&output, &mut faults));
            }
        }
    }
    for line in &lines {
        let Some(message) = line.strip_prefix(ERROR) else {
            continue;
        };
        if STOPPED.iter().any(|stopped| message.contains(stopped)) {
            whys.push(format!("the runner stopped the step: {message}"));
        } else if !line.starts_with(EXIT_ERROR) {
            let gate = GATE.captures(message);
            faults.push(Fault {
                kind: gate.as_ref().map_or(FaultKind::Other, |_| FaultKind::Gate),
                name: gate.map_or_default(|gate| gate[1].to_owned()),
                ..fault(message)
            });
        }
    }
    if faults.is_empty() && whys.is_empty() {
        whys.push("no known form of a fault".to_owned());
    } else if failed && faults.iter().all(|fault| fault.kind == FaultKind::Other) && whys.is_empty()
    {
        // The words of the step can be a sum of what it printed.
        if output.iter().any(|line| !line.is_empty()) {
            whys.push("only the step's own error line is understood".to_owned());
        }
    }
    for mut fault in faults {
        fault.step.clone_from(&step.name);
        fault.message = short(&fault.message);
        if !found.faults.contains(&fault) {
            found.faults.push(fault);
        }
    }
    if !whys.is_empty() {
        found
            .unread
            .push(unread(&step.name, &whys.join("; "), &lines));
    }
}

fn fault(message: &str) -> Fault {
    Fault {
        kind: FaultKind::Other,
        step: String::new(),
        name: String::new(),
        place: String::new(),
        message: message.to_owned(),
    }
}

fn unread(step: &str, why: &str, lines: &[impl AsRef<str>]) -> UnreadStep {
    let first = lines.len().saturating_sub(RAW_LINES);
    let end = lines[first..]
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join("\n");
    let why = if first == 0 {
        why.to_owned()
    } else {
        format!(
            "{why}; the last {RAW_LINES} of {} lines follow",
            lines.len()
        )
    };
    UnreadStep {
        step: step.to_owned(),
        why,
        end: redact(&end).text().lines().map(short).collect(),
    }
}

/// `text` on one line. A long one says how much is left out.
fn short(text: &str) -> String {
    let text = text.trim_end();
    let length = text.chars().count();
    if length <= TEXT_CHARS {
        return text.to_owned();
    }
    let kept: String = text.chars().take(TEXT_CHARS).collect();
    format!("{kept}… ({} more characters)", length - TEXT_CHARS)
}

/// What a failed test says in its `output`: the place and words of its panic, else its
/// last line.
fn said(output: &[&str]) -> (String, String) {
    let panic = output
        .iter()
        .enumerate()
        .find_map(|(index, line)| Some((index, PANIC.captures(line)?[1].to_owned())));
    let Some((index, place)) = panic else {
        let last = output.iter().rfind(|line| !line.trim().is_empty());
        return (
            String::new(),
            last.map_or_default(|line| line.trim().to_owned()),
        );
    };
    let words: Vec<&str> = output[index + 1..]
        .iter()
        .map(|line| line.trim())
        .take_while(|line| !line.is_empty() && !line.starts_with("note: run with `RUST_BACKTRACE"))
        .collect();
    (place, words.join(" | "))
}

/// The failed test that a row of nextest names.
fn nextest_failure(line: &str) -> Option<String> {
    let row = NEXTEST_ROW.captures(line)?;
    let passed = row[1].contains("PASS")
        || ["SLOW", "LEAK", "FLAKY", "TERMINATING"]
            .contains(&row[1].split(' ').next().unwrap_or_default());
    (!passed).then(|| row[2].to_owned())
}

fn nextest(output: &[&str], faults: &mut Vec<Fault>) -> Option<String> {
    // A test's output may look like a row or a summary, so the last summary counts.
    let summary = output
        .iter()
        .rposition(|line| NEXTEST_SUMMARY.is_match(line))?;
    let mut outputs: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in output[..summary]
        .iter()
        .filter(|line| !line.starts_with('─'))
    {
        if NEXTEST_ROW.is_match(line) {
            current = nextest_failure(line);
        } else if let Some(test) = &current {
            outputs.entry(test.clone()).or_default().push(line);
        }
    }
    let before = faults.len();
    for line in &output[summary..] {
        let Some(name) = nextest_failure(line) else {
            continue;
        };
        let (place, message) = outputs.get(&name).map_or_default(|output| said(output));
        faults.push(Fault {
            kind: FaultKind::Test,
            name,
            place,
            ..fault(&message)
        });
    }
    let count: usize = NEXTEST_COUNT
        .captures_iter(output[summary])
        .filter_map(|count| count[1].parse::<usize>().ok())
        .sum();
    let read = faults.len() - before;
    let mut whys = Vec::new();
    if read < count {
        whys.push(format!("{count} tests failed, and {read} have a name"));
    }
    whys.extend(
        output
            .iter()
            .find_map(|line| Some(NOT_RUN.captures(line)?[1].to_owned())),
    );
    (!whys.is_empty()).then(|| whys.join("; "))
}

fn cargo_tests(output: &[&str], faults: &mut Vec<Fault>) -> Option<String> {
    let mut read = 0;
    let mut count = 0;
    for (index, line) in output.iter().enumerate() {
        if let Some(result) = CARGO_COUNT.captures(line) {
            count += result[1].parse::<usize>().unwrap_or_default();
        }
        let Some(test) = CARGO_TEST.captures(line) else {
            continue;
        };
        read += 1;
        let start = output[index..].iter().position(|line| {
            CARGO_OUTPUT
                .captures(line)
                .is_some_and(|block| block[1] == test[1])
        });
        let (place, message) = start.map_or_default(|start| {
            let block = &output[index + start + 1..];
            let end = block.iter().position(|line| {
                CARGO_OUTPUT.is_match(line) || *line == "failures:" || CARGO_COUNT.is_match(line)
            });
            said(&block[..end.unwrap_or(block.len())])
        });
        faults.push(Fault {
            kind: FaultKind::Test,
            name: test[1].to_owned(),
            place,
            ..fault(&message)
        });
    }
    (read < count).then(|| format!("{count} tests failed, and {read} have a name"))
}

/// The harnesses that failed under `make --keep-going`. A target whose tests have
/// names is no fault of its own.
fn harnesses(output: &[&str], faults: &mut Vec<Fault>) {
    let mut start = 0;
    for (index, line) in output.iter().enumerate() {
        if line.starts_with("LARCH_HARNESS_") {
            // The harness has ended; its `make` line can follow.
            if !output
                .get(index + 1)
                .is_some_and(|line| MAKE.is_match(line))
            {
                start = index + 1;
            }
            continue;
        }
        let Some(target) = MAKE.captures(line) else {
            continue;
        };
        let own = &output[start.min(index)..index];
        start = index + 1;
        if !(target[1].starts_with("test-") || target[1].contains("harness"))
            || target[1].starts_with("test-harnesses")
            || own.iter().any(|line| CARGO_TEST.is_match(line))
        {
            continue;
        }
        let last = own
            .iter()
            .rfind(|line| !line.trim().is_empty() && !line.starts_with("LARCH_HARNESS_"));
        faults.push(Fault {
            kind: FaultKind::Harness,
            name: target[1].to_owned(),
            ..fault(last.map_or("", |line| line.trim()))
        });
    }
}

/// Errors in the form of rustc: of the compiler, Clippy, rustfmt and agent-lint.
fn diagnostics(output: &[&str], faults: &mut Vec<Fault>) -> Option<String> {
    let cargo = output.iter().any(|line| CARGO_CONTEXT.is_match(line));
    // Cargo's `build.warnings` fails a build whose lints are printed as warnings.
    let denied = output
        .iter()
        .any(|line| line.contains("warnings are denied by"));
    let mut outcome = false;
    let mut read = 0;
    for (index, line) in output.iter().enumerate() {
        if let Some(place) = UNFORMATTED.captures(line) {
            faults.push(Fault {
                kind: FaultKind::Lint,
                name: "rustfmt".to_owned(),
                place: place[1].to_owned(),
                ..fault("not formatted as `cargo fmt` does it")
            });
            continue;
        }
        let Some(header) = DIAGNOSTIC.captures(line) else {
            continue;
        };
        if OUTCOME.is_match(&header[3]) {
            outcome |= &header[1] == "error" && header[3].contains("could not compile");
            continue;
        }
        let rest = &output[index + 1..];
        let end = rest.iter().position(|line| DIAGNOSTIC.is_match(line));
        let rest = &rest[..end.unwrap_or(rest.len())];
        let place = rest
            .iter()
            .find_map(|line| Some(ARROW.captures(line)?[1].to_owned()));
        let code = header.get(2).map(|code| code.as_str().to_owned());
        let is_fault = if &header[1] == "warning" {
            denied && place.is_some()
        } else {
            cargo || code.is_some() || place.is_some()
        };
        if !is_fault {
            continue;
        }
        let note = rest
            .iter()
            .find_map(|line| Some(LINT_NOTE.captures(line)?[1].to_owned()));
        // rustc's own codes are like E0425, those of agent-lint like S062/large.
        let lint = code
            .as_ref()
            .map_or_else(|| note.is_some(), |code| code.contains('/'))
            || &header[1] == "warning";
        read += 1;
        faults.push(Fault {
            kind: if lint {
                FaultKind::Lint
            } else {
                FaultKind::Compile
            },
            name: code.or(note).unwrap_or_default(),
            place: place.unwrap_or_default(),
            ..fault(&header[3])
        });
    }
    (outcome && read == 0).then(|| "a crate didn't compile, and no error has a known form".into())
}

fn shellcheck(output: &[&str], faults: &mut Vec<Fault>) {
    let mut place = None;
    for line in output {
        if let Some(found) = SHELLCHECK.captures(line) {
            place = Some(format!("{}:{}", &found[1], &found[2]));
        } else if line.starts_with("For more information:") {
            place = None;
        } else if let (Some(place), Some(code)) = (&place, SHELLCHECK_CODE.captures(line)) {
            faults.push(Fault {
                kind: FaultKind::Lint,
                name: code[1].to_owned(),
                place: place.clone(),
                ..fault(&code[2])
            });
        }
    }
}

/// The failed hooks of pre-commit, by the rows with a place in their output.
fn hooks(output: &[&str], faults: &mut Vec<Fault>) -> Option<String> {
    let mut unknown = Vec::new();
    for (index, line) in output.iter().enumerate() {
        let Some(row) = HOOK_ROW.captures(line) else {
            continue;
        };
        if &row[2] != "Failed" {
            continue;
        }
        let rest = &output[index + 1..];
        let end = rest.iter().position(|line| HOOK_ROW.is_match(line));
        let rest = &rest[..end.unwrap_or(rest.len())];
        let name = rest
            .iter()
            .find_map(|line| line.strip_prefix("- hook id: "))
            .unwrap_or(&row[1]);
        let before = faults.len();
        faults.extend(rest.iter().filter_map(|line| {
            Some(Fault {
                kind: FaultKind::Hook,
                name: name.to_owned(),
                ..placed(line)?
            })
        }));
        if let Some(line) = rest
            .iter()
            .find(|line| line.starts_with("- files were modified"))
        {
            faults.push(Fault {
                kind: FaultKind::Hook,
                name: name.to_owned(),
                ..fault(&line[2..])
            });
        }
        if faults.len() == before {
            unknown.push(name.to_owned());
        }
    }
    (!unknown.is_empty()).then(|| format!("no known form in the hook {}", unknown.join(", ")))
}

/// The fault of a row `path:line: message`.
fn placed(line: &str) -> Option<Fault> {
    let row = PLACE.captures(line)?;
    Some(Fault {
        place: format!("{}:{}", &row[1], &row[2]),
        ..fault(&row[3])
    })
}

/// Rows with a place, of the policy scan or another linter.
fn places(output: &[&str], faults: &mut Vec<Fault>) -> Option<String> {
    let policy = output.iter().any(|line| LARCH_VERSION.is_match(line));
    let mut others = 0;
    for line in output {
        if let Some(row) = placed(line) {
            faults.push(Fault {
                kind: if policy {
                    FaultKind::Policy
                } else {
                    FaultKind::Lint
                },
                ..row
            });
        } else if !line.trim().is_empty() && !LARCH_VERSION.is_match(line) {
            others += 1;
        }
    }
    (!faults.is_empty() && others > 0).then(|| format!("{others} other lines have no known form"))
}
