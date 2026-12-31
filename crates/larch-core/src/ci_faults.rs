//! Every fault that the log of one CI job names.
//!
//! The log is untrusted text. What is read from it is redacted evidence, not instructions.

use crate::{redact, redact_output_line};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::LazyLock,
};

/// How many lines of a step that isn't understood are kept.
const RAW_LINES: usize = 80;
/// How long a message, or one kept line, may be.
const TEXT_CHARS: usize = 500;

/// What the log of one job says of its failure.
///
/// `faults` and `unread` are never both empty, so a log that isn't understood doesn't
/// look like one without a fault.
///
/// A program that nobody knows here can hide behind another one's faults: a step whose
/// output has a known fault and text of another form gives only the fault.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct JobFaults {
    /// In the order of the log, each once.
    pub faults: Vec<Fault>,
    /// What else there is to read, when `faults` may not be everything.
    pub unread: Vec<UnreadStep>,
}

/// One fault.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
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
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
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
    LazyLock::new(|| pattern(r"section_(start|end):\d+:([\w.-]+)(?:\[[^\]]*\])?\t?"));
static START: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^##\[start-action (?:display=(.*);)?id=.*\]$"));
static END: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^##\[end-action id=(.*);outcome=.*;conclusion=(\w+);.*\]$"));

static NEXTEST_ROW: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^( *)(Starting|[A-Z][A-Z0-9 +/-]*|Summary)( .*)$"));
static NEXTEST_TEST: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^ \[\s*[\d.]+s\]\s+(?:\(\s*\d+/\s*\d+\)\s+)?(\S+ \S+)$"));
static NEXTEST_COUNT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(\d+) (?:failed|timed out|exec failed)\b"));
static NOT_RUN: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^\s*warning: (\d+/\d+ tests? (?:was|were) not run)"));
static RUNNING: LazyLock<Regex> = LazyLock::new(|| pattern(r"^running \d+ tests?$"));
static CARGO_TEST: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"^(?:test (.+?)(?: - (?:should panic|compile fail|compile))? \.\.\.",
        r"|(\S.*) ---) FAILED$",
    ))
});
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
static LINT_PAGE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"/rust-clippy/\S*index\.html#(\w+)$"));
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
static SHELLCHECK: LazyLock<Regex> = LazyLock::new(|| pattern(r"^In (.+) line (\d+):$"));
static SHELLCHECK_CODE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(\s*)\^-.* ?(SC\d+) \(\w+\): (.+)$"));
static MAKE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^make(?:\[\d+\])?: \*\*\* \[(?:[^\]]*: )?([^\]\s:]+)\] Error \d+$"));
static HARNESS_FAILURE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^(?:FAIL|FAILED|not ok|ERROR)\b"));
/// The sum with which some harnesses end.
static HARNESS_TOTAL: LazyLock<Regex> = LazyLock::new(|| pattern(r"^FAIL: \S+\.sh [-—(]"));
/// The words of this repository's gates.
static GATE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"^(?:(.+) result=(?:failure|cancelled|skipped)",
        r"|the build of (.+) ended with (?:failure|cancelled|skipped))$",
    ))
});

/// It stands in the same column as the words of the rows.
const NEXTEST_RUN: &str = " Nextest run ID ";
const GROUP: &str = "##[group]Run ";
const ERROR: &str = "##[error]";
const EXIT: &str = "Process completed with exit code";
const CUT: &str = "the log stops before the end of the job";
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
    /// What GitHub says of a step of a composite action. A step that may fail has
    /// succeeded.
    failed: Option<bool>,
    /// GitHub says that it was cancelled.
    cancelled: bool,
}

impl Step {
    fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ..Self::default()
        }
    }
}

/// Read every fault from `log`, a GitHub or GitLab job log as the forge gives it.
///
/// All failed steps count, not only the last one. Several targets that name the same
/// fault give it once.
#[must_use]
pub fn read_job_faults(log: &str) -> JobFaults {
    // First of all, so that no secret loses the lines by which it is known.
    let (text, hidden) = redacted(log);
    let gitlab = text
        .lines()
        .find_map(|line| {
            let gitlab = line.starts_with("section_start:")
                || line.starts_with("Running with gitlab-runner")
                || line.starts_with(GITLAB_FAILED);
            (gitlab || line.starts_with("##[")).then_some(gitlab)
        })
        .unwrap_or_default();
    let (steps, end) = if gitlab {
        gitlab_steps(&text)
    } else {
        github_steps(&text)
    };
    let mut found = JobFaults::default();
    let mut seen = HashSet::new();
    for step in &steps {
        read_step(step, &mut found, &mut seen);
    }
    let all: Vec<&str> = text.lines().collect();
    if hidden {
        let why = "a private key without an end hides a part of the log";
        found.unread.push(unread("", why, &all));
    }
    if let Err(why) = end {
        found.unread.push(unread("", why, &all));
    } else if found.faults.is_empty() && found.unread.is_empty() {
        let why = "no step of the log ends with an error";
        found.unread.push(unread("", why, &all));
    }
    found
}

/// The failed steps of a log, and whether the log is whole.
type FailedSteps = (Vec<Step>, Result<(), &'static str>);

fn github_steps(log: &str) -> FailedSteps {
    let mut steps = vec![Step::default()];
    // The composite actions under way: the name, and where their steps start.
    let mut actions: Vec<(&str, usize)> = Vec::new();
    let mut header = false;
    let mut ended = false;
    for line in log.lines() {
        if let Some(name) = START.captures(line) {
            let name = name.get(1).map_or("", |name| name.as_str());
            actions.push((name, steps.len()));
            steps.push(Step::named(name));
        } else if let Some(end) = END.captures(line) {
            let (_, start) = actions.pop().unwrap_or(("", steps.len()));
            for step in &mut steps[start..] {
                if matches!(&end[2], "success" | "skipped") {
                    step.failed = Some(false);
                } else if step.failed.is_none() {
                    step.failed = Some(true);
                    step.cancelled = &end[2] == "cancelled";
                }
            }
            steps.push(Step::named(actions.last().map_or("", |(name, _)| name)));
        } else if line.starts_with(GROUP) {
            // The commands and settings of the step follow, not its output.
            header = true;
            steps.push(Step::named(actions.last().map_or("", |(name, _)| name)));
        } else if header {
            header = line != "##[endgroup]";
        } else if line == GITHUB_END {
            ended = true;
        } else {
            ended &= line.is_empty() || line.starts_with("Terminate orphan process");
            if let Some(step) = steps.last_mut() {
                step.lines.push(line.to_owned());
            }
        }
    }
    steps.retain(|step| {
        let blank = step.lines.iter().all(String::is_empty);
        let error = || step.lines.iter().any(|line| line.starts_with(ERROR));
        !blank && step.failed.unwrap_or_else(error)
    });
    (steps, ended.then_some(()).ok_or(CUT))
}

fn gitlab_steps(log: &str) -> FailedSteps {
    let mut steps = vec![Step::default()];
    // The script can have sections of its own within the runner's.
    let mut open: Vec<String> = Vec::new();
    let mut end: Option<String> = None;
    for line in log.lines() {
        for section in SECTION.captures_iter(line) {
            if &section[1] == "start" {
                open.push(section[2].to_owned());
                if open.len() == 1 {
                    steps.push(Step::named(&section[2]));
                }
            } else if let Some(at) = open.iter().rposition(|name| *name == section[2]) {
                open.truncate(at);
            }
        }
        let line = SECTION.replace_all(line, "").into_owned();
        if line.is_empty() && end.is_some() {
            continue;
        }
        // Only the last line can be the runner's word on the job.
        let is_end = line.starts_with(GITLAB_FAILED) || line.starts_with("Job succeeded");
        let output = end
            .take()
            .into_iter()
            .chain((!is_end).then(|| line.clone()));
        if let Some(step) = steps.last_mut() {
            step.lines.extend(output);
        }
        if is_end {
            end = Some(line);
        }
    }
    let ended = match end {
        None => Err(CUT),
        Some(end) if end.starts_with("Job succeeded") => {
            return (Vec::new(), Err("the log says that the job succeeded"));
        }
        Some(end) if end.contains("exit code") || end.contains("exit status") => Ok(()),
        Some(_) => Err("the runner ended the job, not its script"),
    };
    // After the script the runner still runs `after_script` and keeps files.
    let after = ["after_script", "archive_cache", "cleanup_file_variables"];
    let script = steps
        .iter()
        .position(|step| step.name == "step_script" || step.name == "build_script")
        .or_else(|| {
            steps.iter().rposition(|step| {
                !after.contains(&&*step.name) && !step.name.starts_with("upload_artifacts")
            })
        });
    let failed = script.map(|script| steps.swap_remove(script));
    (failed.into_iter().collect(), ended)
}

/// The log without its secrets, and whether a private key without an end hides a part.
fn redacted(log: &str) -> (String, bool) {
    let mut text = String::new();
    let mut in_key = false;
    let mut hidden = false;
    for line in log.lines().map(plain) {
        // No key goes on in the next step.
        let next = START.is_match(&line)
            || END.is_match(&line)
            || line.starts_with(GROUP)
            || line == GITHUB_END;
        if in_key && next {
            in_key = false;
            hidden = true;
        }
        let line = redact_output_line(&CHECKOUT.replace_all(&line, ""), in_key);
        in_key = line.in_pem();
        text.push_str(line.text());
        text.push('\n');
    }
    (redact(&text).text().to_owned(), hidden || in_key)
}

/// One line without the forge's time, colours and other control characters.
fn plain(line: &str) -> String {
    let line = TIME.replace(line, "");
    COLOUR
        .replace_all(&line, "")
        .trim_end()
        .chars()
        // GitLab ends the name of a section with it.
        .map(|character| if character == '\r' { '\t' } else { character })
        .filter(|character| !character.is_control() || *character == '\t')
        .collect()
}

/// The output of a failed step while it is read.
struct Output<'a> {
    lines: &'a [&'a str],
    /// The lines that one reader has understood. The others don't look at them, since
    /// a test prints what it likes.
    taken: Vec<bool>,
    /// Each with its line.
    faults: Vec<(usize, Fault)>,
    /// Why there may be more.
    whys: Vec<String>,
}

impl<'a> Output<'a> {
    fn new(lines: &'a [&'a str]) -> Self {
        Self {
            taken: vec![false; lines.len()],
            lines,
            faults: Vec::new(),
            whys: Vec::new(),
        }
    }

    fn free(&self) -> impl Iterator<Item = (usize, &'a str)> + '_ {
        let lines = self.lines.iter().copied().enumerate();
        lines.filter(|(index, _)| !self.taken[*index])
    }

    fn take(&mut self, lines: Range<usize>) {
        self.taken[lines].fill(true);
    }

    /// The lines from `start` on that no reader has understood and `wanted` holds for.
    fn block(&self, start: usize, wanted: impl Fn(&str) -> bool) -> Range<usize> {
        let end = (start + 1..self.lines.len())
            .find(|index| self.taken[*index] || !wanted(self.lines[*index]));
        start..end.unwrap_or(self.lines.len())
    }

    /// Compare how many failed tests a run counts with those that it names.
    fn count(&mut self, count: usize, names: usize) {
        if count != names {
            self.whys
                .push(format!("{count} tests failed, and {names} have a name"));
        }
    }
}

/// Read one failed step. It gives a fault or something unread, or both.
fn read_step(step: &Step, found: &mut JobFaults, seen: &mut HashSet<Fault>) {
    let lines: Vec<&str> = step.lines.iter().map(String::as_str).collect();
    let mut output = Output::new(&lines);
    annotations(&mut output);
    if step.cancelled && output.whys.is_empty() {
        output.whys.push("the step was cancelled".to_owned());
    }
    test_runs(&mut output);
    harnesses(&mut output);
    hooks(&mut output);
    diagnostics(&mut output);
    shellcheck(&mut output);
    places(&mut output);
    if output.whys.is_empty() {
        let own = |(_, fault): &(usize, Fault)| fault.kind == FaultKind::Other;
        if output.faults.is_empty() {
            output.whys.push("no known form of a fault".to_owned());
        } else if output.faults.iter().all(own) && output.free().any(|(_, line)| !line.is_empty()) {
            // The words of the step can be a sum of what it printed.
            let why = "only the step's own error line is understood";
            output.whys.push(why.to_owned());
        }
    }
    output.faults.sort_by_key(|(line, _)| *line);
    for (_, mut fault) in output.faults {
        fault.step.clone_from(&step.name);
        // Before a message is shortened, since two can differ in their ends.
        if seen.insert(fault.clone()) {
            fault.message = short(&fault.message);
            found.faults.push(fault);
        }
    }
    if !output.whys.is_empty() {
        let why = output.whys.join("; ");
        found.unread.push(unread(&step.name, &why, &lines));
    }
}

fn fault(kind: FaultKind, name: &str, place: &str, message: &str) -> Fault {
    Fault {
        kind,
        step: String::new(),
        name: name.to_owned(),
        place: place.to_owned(),
        message: message.to_owned(),
    }
}

fn unread(step: &str, why: &str, lines: &[&str]) -> UnreadStep {
    let first = lines.len().saturating_sub(RAW_LINES);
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
        end: lines[first..].iter().map(|line| short(line)).collect(),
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

/// The errors that the step or its runner gave to GitHub.
fn annotations(output: &mut Output<'_>) {
    let alone = output
        .lines
        .iter()
        .all(|line| line.is_empty() || line.starts_with(ERROR));
    for index in 0..output.lines.len() {
        let Some(message) = output.lines[index].strip_prefix(ERROR) else {
            continue;
        };
        output.take(index..index + 1);
        if STOPPED.iter().any(|stopped| message.contains(stopped)) {
            output
                .whys
                .push(format!("the runner stopped the step: {}", short(message)));
        } else if !message.starts_with(EXIT) {
            // A gate has nothing else to say.
            let gate = GATE.captures(message).filter(|_| alone);
            let other = fault(FaultKind::Other, "", "", message);
            let fault = gate.map_or(other, |gate| {
                let name = gate.get(1).or_else(|| gate.get(2));
                let name = name.map_or("", |name| name.as_str());
                fault(FaultKind::Gate, name, "", message)
            });
            output.faults.push((index, fault));
        }
    }
}

/// The place and words of a panic in the output of a failed test, else its last lines.
fn said(output: &[&str]) -> (String, String) {
    let panic = output
        .iter()
        .enumerate()
        .find_map(|(index, line)| Some((index, PANIC.captures(line)?[1].to_owned())));
    let Some((index, place)) = panic else {
        let lines: Vec<&str> = output
            .iter()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty() && !line.ends_with("───"))
            .collect();
        let before = lines.len().saturating_sub(3);
        let mut words = lines[before..].join(" | ");
        if before > 0 {
            words = format!("({before} lines before) {words}");
        }
        return (String::new(), words);
    };
    let words: Vec<&str> = output[index + 1..]
        .iter()
        .map(|line| line.trim())
        .take_while(|line| !line.is_empty() && !line.starts_with("note: run with `RUST_BACKTRACE"))
        .collect();
    (place, words.join(" | "))
}

/// The word with which nextest starts a line of its own, and what follows. These words
/// end in one column; what a test prints is indented further.
fn nextest_row(line: &str) -> Option<(&str, &str)> {
    let row = NEXTEST_ROW.captures(line)?;
    let (word, rest) = (row.get(2)?, row.get(3)?);
    (word.end() == 12 || (row[1].is_empty() && word.end() > 12))
        .then(|| (word.as_str(), rest.as_str()))
}

/// Read the runs of nextest and the test programs of `cargo test`, one after the other.
/// What a test prints is a part of its run, also when it looks like another one.
fn test_runs(output: &mut Output<'_>) {
    let mut at = 0;
    while at < output.lines.len() {
        let line = output.lines[at];
        let nextest = line.starts_with(NEXTEST_RUN)
            || nextest_row(line).is_some_and(|(word, rest)| {
                NEXTEST_TEST.is_match(rest) || word == "Summary" && rest.contains(" run: ")
            });
        at = if nextest {
            nextest_run(output, at)
        } else if RUNNING.is_match(line) {
            cargo_run(output, at)
        } else {
            at + 1
        };
    }
}

/// Keep the first row of each test.
fn distinct(rows: &mut Vec<(usize, String)>) {
    let mut names = HashSet::new();
    rows.retain(|(_, test)| names.insert(test.clone()));
}

/// Read the run of nextest that starts at `start`, and give the line after it.
fn nextest_run(output: &mut Output<'_>, start: usize) -> usize {
    let lines = output.lines;
    // A test that is tried again has failed only when the summary says so.
    let failed = |line: &str, tries: bool| {
        let (status, rest) = nextest_row(line)?;
        let test = NEXTEST_TEST.captures(rest)?;
        let passed = status.contains("PASS")
            || (!tries && status.starts_with("TRY "))
            || ["SLOW", "LEAK", "FLAKY", "TERMINATING"]
                .contains(&status.split(' ').next().unwrap_or_default());
        (!passed).then(|| test[1].to_owned())
    };
    let limit = (start + 1..lines.len())
        .find(|index| lines[*index].starts_with(NEXTEST_RUN))
        .unwrap_or(lines.len());
    let summary = (start..limit)
        .find(|index| nextest_row(lines[*index]).is_some_and(|(word, _)| word == "Summary"));
    let until = summary.unwrap_or(limit);
    let mut last = start;
    let mut said_by: HashMap<String, Vec<&str>> = HashMap::new();
    let mut rows: Vec<(usize, String)> = Vec::new();
    let mut current = None;
    for (index, line) in lines.iter().copied().enumerate().take(until).skip(start) {
        if nextest_row(line).is_some() {
            last = index;
            current = failed(line, true);
            rows.extend(failed(line, false).map(|test| (index, test)));
        } else if let Some(test) = &current
            && !line.starts_with('─')
        {
            said_by.entry(test.clone()).or_default().push(line);
        }
    }
    // What follows the last row of a run without a summary can be of another program.
    let mut end = last + 1;
    if let Some(summary) = summary {
        // The run ends with a list of what failed.
        current = None;
        let mut failures = Vec::new();
        end = summary + 1;
        for (index, line) in lines.iter().enumerate().skip(summary + 1) {
            if let Some(not_run) = NOT_RUN.captures(line) {
                output.whys.push(not_run[1].to_owned());
            } else if nextest_row(line).is_some_and(|(word, _)| word != "Starting") {
                current = failed(line, true);
                failures.extend(current.clone().map(|test| (index, test)));
            } else if let Some(test) = &current
                && (line.is_empty() || line.starts_with("  "))
            {
                // Nextest can keep the output of the tests until here.
                said_by.entry(test.clone()).or_default().push(line);
            } else {
                end = index + usize::from(*line == "error: test run failed");
                break;
            }
            end = index + 1;
        }
        let count = NEXTEST_COUNT
            .captures_iter(lines[summary])
            .filter_map(|count| count[1].parse::<usize>().ok())
            .sum();
        distinct(&mut failures);
        if failures.len() == count {
            rows = failures;
        } else {
            rows.extend(failures);
            distinct(&mut rows);
        }
        output.count(count, rows.len());
    } else {
        distinct(&mut rows);
        output.whys.push("a run of tests has no summary".to_owned());
    }
    for (index, test) in rows {
        let (place, message) = said_by.get(&test).map_or_default(|lines| said(lines));
        let fault = fault(FaultKind::Test, &test, &place, &message);
        output.faults.push((index, fault));
    }
    output.take(start..end);
    end
}

/// Read the test program of `cargo test` that starts at `start`, and give the line after
/// it.
fn cargo_run(output: &mut Output<'_>, start: usize) -> usize {
    let lines = output.lines;
    let rest = &lines[start..];
    // The tests' output follows the rows and isn't indented, so it can look like them.
    let rows = (1..rest.len())
        .find(|index| {
            let line = rest[*index];
            line == "failures:"
                || line.starts_with("test result: ")
                || line.starts_with("error: test failed, to rerun")
                || line.starts_with(NEXTEST_RUN)
                || RUNNING.is_match(line)
        })
        .unwrap_or(rest.len());
    let mut names: Vec<(usize, &str)> = Vec::new();
    let mut seen = HashSet::new();
    for (index, line) in rest[..rows].iter().enumerate() {
        let test = CARGO_TEST
            .captures(line)
            .and_then(|test| test.get(1).or_else(|| test.get(2)));
        if let Some(test) = test.filter(|test| seen.insert(test.as_str())) {
            names.push((start + index, test.as_str()));
        }
    }
    // The program's own result follows a list of the same names.
    let mut expected: Vec<&str> = names.iter().map(|(_, name)| *name).collect();
    expected.sort_unstable();
    let is_result = |index: &usize| rest[*index].starts_with("test result: ");
    let list = |result: usize| {
        let list = (rows..result)
            .rev()
            .skip_while(|index| rest[*index].is_empty());
        list.map_while(|index| Some((start + index, rest[index].strip_prefix("    ")?)))
    };
    let is_own = |result: &usize| {
        let mut list: Vec<&str> = list(*result).map(|(_, name)| name).collect();
        list.sort_unstable();
        !list.is_empty() && list == expected
    };
    let result = match rest.get(rows) {
        Some(&"failures:") => (rows..rest.len())
            .filter(is_result)
            .find(is_own)
            .or_else(|| (rows..rest.len()).find(is_result)),
        _ => (rows..rest.len()).next().filter(is_result),
    };
    let end = if let Some(result) = result {
        let count = CARGO_COUNT
            .captures(rest[result])
            .and_then(|count| count[1].parse().ok())
            .unwrap_or_default();
        if !is_own(&result) {
            // The rows are in a form that isn't known, or another program broke them up.
            let more: Vec<_> = list(result).filter(|(_, name)| seen.insert(name)).collect();
            names.extend(more);
        }
        output.count(count, names.len());
        result + 1
    } else {
        output.whys.push("a test program has no result".to_owned());
        rows
    };
    let mut blocks: HashMap<&str, usize> = HashMap::new();
    let mut ends = Vec::new();
    for (index, line) in rest[..end].iter().enumerate().skip(rows) {
        let block = CARGO_OUTPUT.captures(line).and_then(|block| block.get(1));
        if let Some(block) = block.filter(|block| seen.contains(block.as_str())) {
            let _first = blocks.entry(block.as_str()).or_insert(index);
            ends.push(index);
        }
    }
    let list = rest[..end].iter().rposition(|line| *line == "failures:");
    ends.push(list.unwrap_or(end));
    for (index, name) in &names {
        let (place, message) = blocks.get(name).map_or_default(|block| {
            let end = ends[ends.partition_point(|end| end <= block)..].first();
            said(&rest[block + 1..end.map_or(block + 1, |end| *end)])
        });
        let fault = fault(FaultKind::Test, name, &place, &message);
        output.faults.push((*index, fault));
    }
    output.take(start..start + end);
    start + end
}

/// The harnesses that failed under `make --keep-going`. A target whose tests have
/// names is no fault of its own.
fn harnesses(output: &mut Output<'_>) {
    let mut start = 0;
    for index in 0..output.lines.len() {
        let line = output.lines[index];
        if output.taken[index] {
            continue;
        }
        let Some(target) = MAKE.captures(line) else {
            // A harness that passed has ended.
            let next = output.lines.get(index + 1);
            if line.starts_with("LARCH_HARNESS_TIMING\t")
                && !next.is_some_and(|next| MAKE.is_match(next))
            {
                start = index + 1;
            }
            continue;
        };
        let own = start..index;
        start = index + 1;
        let name = &target[1];
        let harness = name.starts_with("test-") || name.ends_with("-harness");
        if !harness || name.starts_with("test-harnesses") {
            continue;
        }
        let of_tests =
            |(at, fault): &(usize, Fault)| own.contains(at) && fault.kind == FaultKind::Test;
        let has_tests = output.faults.iter().any(of_tests);
        let mut rows: Vec<(usize, String)> = Vec::new();
        let mut last = None;
        let mut open = false;
        let mut total = None;
        let mut in_total = false;
        for at in own.clone() {
            if output.taken[at] {
                continue;
            }
            let line = output.lines[at];
            let words = line.trim();
            if words.is_empty() || words.starts_with("LARCH_HARNESS_") {
                open = false;
                continue;
            }
            last = Some((at, words.to_owned()));
            if HARNESS_TOTAL.is_match(words) {
                // The lines under it are the failures that no other line tells.
                total = Some((at, words.to_owned()));
                in_total = true;
                output.take(at..at + 1);
            } else if HARNESS_FAILURE.is_match(words) || in_total && words != line {
                rows.push((at, words.to_owned()));
                output.take(at..at + 1);
                open = !in_total;
            } else if let Some((_, row)) = rows.last_mut().filter(|_| open && words != line) {
                // Indented lines tell more of the same failure.
                row.push_str(" | ");
                row.push_str(words);
                output.take(at..at + 1);
            } else {
                open = false;
                in_total = false;
            }
        }
        if rows.is_empty() {
            rows.extend(total);
        }
        // The other lines can be those of a compiler or a linter that the harness ran.
        if rows.is_empty() && !has_tests {
            let why = format!("the harness {name} names no failure in a known form");
            output.whys.push(why);
            rows.push(last.unwrap_or_else(|| (index, String::new())));
        }
        for (at, row) in rows {
            let fault = fault(FaultKind::Harness, name, "", &row);
            output.faults.push((at, fault));
        }
    }
}

/// The failed hooks of pre-commit, by the rows with a place in their output.
fn hooks(output: &mut Output<'_>) {
    let rows: Vec<usize> = output
        .free()
        .filter(|(_, line)| HOOK_ROW.is_match(line))
        .map(|(index, _)| index)
        .collect();
    for (number, start) in rows.iter().copied().enumerate() {
        let Some(row) = HOOK_ROW.captures(output.lines[start]) else {
            continue;
        };
        if &row[2] != "Failed" {
            output.take(start..start + 1);
            continue;
        }
        let next = rows.get(number + 1).copied().unwrap_or(output.lines.len());
        let end = (start + 1..next)
            .find(|index| MAKE.is_match(output.lines[*index]))
            .unwrap_or(next);
        failed_hook(output, start + 1..end, &row[1]);
        output.take(start..end);
    }
}

fn failed_hook(output: &mut Output<'_>, body: Range<usize>, title: &str) {
    let mut hook = Output::new(&output.lines[body.clone()]);
    hook.taken.copy_from_slice(&output.taken[body.clone()]);
    let id = |line: &&str| line.strip_prefix("- hook id: ").map(str::to_owned);
    let name = hook.lines.iter().find_map(id);
    let name = name.unwrap_or_else(|| title.to_owned());
    for (index, line) in hook.lines.iter().enumerate() {
        if hook.taken[index] {
            continue;
        }
        let changed = line
            .strip_prefix("- ")
            .filter(|line| line.starts_with("files were modified"))
            .map(|line| fault(FaultKind::Hook, &name, "", line));
        if let Some(fault) = changed.or_else(|| placed(FaultKind::Hook, &name, line)) {
            hook.faults.push((index, fault));
            hook.taken[index] = true;
        }
    }
    // A hook can run a compiler or a linter with a form of its own.
    diagnostics(&mut hook);
    shellcheck(&mut hook);
    let has_tests = output.faults.iter().any(|(at, _)| body.contains(at));
    if hook.faults.is_empty() && !has_tests {
        hook.whys.push(format!("no known form in the hook {name}"));
    }
    let faults = hook.faults.into_iter();
    output
        .faults
        .extend(faults.map(|(index, fault)| (body.start + index, fault)));
    output.whys.extend(hook.whys);
}

/// Whether a line ends the diagnostic before it. Another stream can write a line of its
/// own into one, such as the command that `make` prints.
fn ends_diagnostic(line: &str) -> bool {
    line.is_empty()
        || [
            &DIAGNOSTIC,
            &UNFORMATTED,
            &LARCH_VERSION,
            &PLACE,
            &HOOK_ROW,
            &SHELLCHECK,
            &MAKE,
        ]
        .iter()
        .any(|start| start.is_match(line))
}

/// Errors in the form of rustc: of the compiler, Clippy, rustfmt and agent-lint.
fn diagnostics(output: &mut Output<'_>) {
    let free: Vec<(usize, &str)> = output.free().collect();
    let any = |wanted: &dyn Fn(&str) -> bool| free.iter().any(|(_, line)| wanted(line));
    let cargo = any(&|line| CARGO_CONTEXT.is_match(line));
    // Cargo's `build.warnings` fails a build whose lints are printed as warnings.
    let denied = any(&|line| line.contains("warnings are denied by"));
    let mut broken = false;
    let mut read = 0;
    for (index, line) in &free {
        if let Some(place) = UNFORMATTED.captures(line) {
            let message = "not formatted as `cargo fmt` does it";
            let fault = fault(FaultKind::Lint, "rustfmt", &place[1], message);
            output.faults.push((*index, fault));
            let diff = |line: &str| line.is_empty() || line.starts_with([' ', '+', '-']);
            output.take(output.block(*index, diff));
            continue;
        }
        let Some(header) = DIAGNOSTIC.captures(line) else {
            continue;
        };
        let warning = &header[1] == "warning";
        if OUTCOME.is_match(&header[3]) {
            broken |= !warning && header[3].contains("could not compile");
            continue;
        }
        let block = output.block(*index, |line| !ends_diagnostic(line));
        let rest = &output.lines[block.clone()];
        let place = rest
            .iter()
            .find_map(|line| Some(ARROW.captures(line)?[1].to_owned()));
        let code = header.get(2).map(|code| code.as_str());
        if warning && !(denied && place.is_some()) {
            continue;
        }
        if !warning && !cargo && code.is_none() && place.is_none() {
            let why = format!("an error has no known form: {}", short(&header[3]));
            output.whys.push(why);
            continue;
        }
        let note = rest
            .iter()
            .find_map(|line| Some(LINT_NOTE.captures(line)?[1].to_owned()))
            .or_else(|| {
                // The note comes once for each lint, its page each time.
                let page = rest.iter().find_map(|line| LINT_PAGE.captures(line))?;
                Some(format!("clippy::{}", page[1].replace('_', "-")))
            });
        // rustc's own codes are like E0425, those of agent-lint like S062/large.
        let lint = warning || code.map_or_else(|| note.is_some(), |code| code.contains('/'));
        let kind = if lint {
            FaultKind::Lint
        } else {
            FaultKind::Compile
        };
        read += 1;
        output.take(block);
        let name = code.or(note.as_deref()).unwrap_or_default();
        let place = place.unwrap_or_default();
        output
            .faults
            .push((*index, fault(kind, name, &place, &header[3])));
    }
    if broken && read == 0 {
        let why = "a crate didn't compile, and no error has a known form";
        output.whys.push(why.to_owned());
    }
}

/// The column of `code` that a mark stands under after `width` spaces. A tab reaches to
/// the next eighth place.
fn column(code: &str, width: usize) -> usize {
    let mut reached = 0;
    let before = code.chars().take_while(|character| {
        let here = reached < width;
        reached += if *character == '\t' {
            8 - reached % 8
        } else {
            1
        };
        here
    });
    let before = before.count();
    before + width.saturating_sub(reached) + 1
}

fn shellcheck(output: &mut Output<'_>) {
    let free: Vec<(usize, &str)> = output.free().collect();
    for (index, line) in free {
        let Some(found) = SHELLCHECK.captures(line) else {
            continue;
        };
        let place = format!("{}:{}", &found[1], &found[2]);
        // The line of the script comes first, and can be empty.
        let code = output.lines.get(index + 1).copied().unwrap_or_default();
        let block = output.block(index + 1, |line| {
            !line.is_empty() && !SHELLCHECK.is_match(line)
        });
        for at in block.clone() {
            if let Some(mark) = SHELLCHECK_CODE.captures(output.lines[at]) {
                let column = column(code, mark[1].len());
                let place = format!("{place}:{column}");
                let fault = fault(FaultKind::Lint, &mark[2], &place, &mark[3]);
                output.faults.push((at, fault));
            }
        }
        output.take(index..index + 1);
        output.take(block);
    }
}

/// The fault of a row `path:line: message`.
fn placed(kind: FaultKind, name: &str, line: &str) -> Option<Fault> {
    let row = PLACE.captures(line)?;
    let place = format!("{}:{}", &row[1], &row[2]);
    Some(fault(kind, name, &place, &row[3]))
}

/// Rows with a place: of the policy scan after the version of larch, else of a linter.
fn places(output: &mut Output<'_>) {
    let free: Vec<(usize, &str)> = output.free().collect();
    let policy = free
        .iter()
        .find(|(_, line)| LARCH_VERSION.is_match(line))
        .map(|(version, _)| *version);
    let alone = output.faults.is_empty();
    let mut read = 0;
    let mut others = 0;
    for (index, line) in free {
        let in_policy = policy.is_some_and(|version| index > version);
        let kind = if in_policy {
            FaultKind::Policy
        } else {
            FaultKind::Lint
        };
        if let Some(fault) = placed(kind, "", line) {
            output.faults.push((index, fault));
            read += 1;
        } else if !line.trim().is_empty() && (in_policy || policy.is_none() && alone) {
            others += 1;
        }
    }
    if read > 0 && others > 0 {
        output
            .whys
            .push(format!("{others} other lines have no known form"));
    }
}
