//! Reading a check's output line by line: what it proves and where its
//! diagnostics are. A line no rule knows is counted as unknown, and an unknown
//! line makes any proof of success impossible.

use super::{CheckCommand, CheckKind, UNREAD, Verdict};
use crate::env_file::{ParseOptions, parse_single_kv_row};
use serde::{Deserialize, Serialize};

/// Most blocks whose place is kept, beside the first and the latest failure.
/// The others are still counted.
const BLOCKS: usize = 2_000;

/// Which stream of the check a line came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockClass {
    Failure,
    Warning,
    /// A summary or note that is no failure of its own.
    Note,
}

/// One diagnostic: its lines in the redacted view.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Block {
    pub class: BlockClass,
    pub first: u64,
    pub last: u64,
    pub bytes: usize,
}

/// Tests over every suite of a run.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct TestCounts {
    pub suites: u64,
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    pub filtered_out: u64,
}

/// Hooks of a `pre-commit run`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct HookCounts {
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}

/// What a whole output says.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    /// The first line no rule knows.
    pub unknown: Option<u64>,
    /// In order: the first [`BLOCKS`], and past them the first and the latest
    /// failure.
    pub blocks: Vec<Block>,
    /// Lines of output that the view leaves out, since they may be a private
    /// key's.
    pub left_out: u64,
    /// Failures counted, exact only without an unknown line.
    failures: u64,
    pub warnings: u64,
    pub tests: Option<TestCounts>,
    pub hooks: Option<HookCounts>,
    verdict: Option<(Verdict, String)>,
    vouchable: bool,
}

impl Reading {
    /// How many failures the output reports, where that is known.
    #[must_use]
    pub const fn failures(&self) -> Option<u64> {
        if self.unknown.is_some() || self.failures == 0 {
            None
        } else {
            Some(self.failures)
        }
    }

    /// Whether the owner may say what the output of a check that exited 0 shows.
    /// What larch knows of it must hold nothing bad, nothing hidden and no sign
    /// that nothing ran.
    #[must_use]
    pub const fn may_be_vouched(&self) -> bool {
        self.vouchable
    }

    /// What the output proves of a check that exited 0.
    pub(super) fn proof(&self) -> (Verdict, String) {
        self.verdict.clone().unwrap_or_else(|| {
            (
                Verdict::Unverified,
                "the check printed no result that larch knows".to_owned(),
            )
        })
    }
}

/// A line of the redacted view: a long line of output takes several.
#[derive(Clone, Copy)]
struct Place {
    first: u64,
    last: u64,
    bytes: usize,
}

struct Suite {
    announced: u64,
    counts: TestCounts,
    failing: bool,
}

#[derive(Default)]
struct Hooks {
    counts: HookCounts,
    /// The lines under a hook's own line may be its details.
    details: bool,
    /// The hook now read failed, so its lines are its diagnostic.
    failing: bool,
    /// The line before said that a hook was skipped. One line may follow it, with
    /// the hook's id; a hook that didn't run has nothing else to say.
    skipped: bool,
}

/// Reads the output of one check. Give it all of stdout, then all of stderr.
pub struct Reader {
    kind: CheckKind,
    rust_check: bool,
    reading: Reading,
    open: Option<Block>,
    /// Whether a kept block is a failure.
    failure_kept: bool,
    /// The first failure, if no kept block is one, and the latest, both past
    /// the bound of the kept blocks.
    late: [Option<Block>; 2],
    /// A stream ended inside a private key.
    key_open: bool,
    stream: Stream,
    lines: u64,
    suite: Option<Suite>,
    tests: TestCounts,
    finished: u64,
    test_programs: u64,
    doc_tests: u64,
    error_summaries: u64,
    /// The individual warnings that Cargo's summaries count as printed.
    summed_warnings: u64,
    /// The records of changed paths, packages and targets.
    clippy_selection: [u64; 3],
    clippy_commands: u64,
    clippy_ran: u64,
    clippy_no_changes: u64,
    clean_lines: u64,
    hooks: Hooks,
    contradiction: Option<String>,
}

/// The verbs Cargo right-aligns in its first twelve columns.
const CARGO_VERBS: [&str; 15] = [
    "Compiling",
    "Checking",
    "Finished",
    "Running",
    "Doc-tests",
    "Downloading",
    "Downloaded",
    "Updating",
    "Locking",
    "Adding",
    "Blocking",
    "Fresh",
    "Building",
    "Installing",
    "Dirty",
];

fn cargo_verb(line: &str) -> Option<&'static str> {
    let (column, rest) = line.split_at_checked(12)?;
    let verb = column.trim_start_matches(' ');
    let what = rest.strip_prefix(' ')?;
    // The one line that proves a build has to be whole.
    let complete = verb != "Finished"
        || (what.starts_with('`')
            && what.contains("` profile [")
            && what
                .split_once("] target(s) in ")
                .is_some_and(|(_, time)| time.ends_with('s') && time.starts_with(digit)));
    (complete && !what.trim().is_empty())
        .then(|| CARGO_VERBS.into_iter().find(|known| *known == verb))
        .flatten()
}

const fn digit(c: char) -> bool {
    c.is_ascii_digit()
}

/// How many warnings Cargo's summary says were printed: those the crate
/// generated without the duplicates. None for any other line.
fn summed_warnings(line: &str) -> Option<u64> {
    let (_, rest) = line.strip_prefix("warning: `")?.split_once(" generated ")?;
    let (count, rest) = rest.split_once(" warning")?;
    let duplicates = rest
        .split_once('(')
        .and_then(|(_, more)| more.split_once(" duplicate"))
        .map_or(Some(0), |(count, _)| count.parse().ok())?;
    count.parse::<u64>().ok()?.checked_sub(duplicates)
}

/// Whether `line` has the form of a diagnostic's further lines: indented, a
/// numbered source line or a mark of one.
fn goes_on(line: &str) -> bool {
    line.starts_with([' ', '\t', '|', '.']) || line.starts_with(digit)
}

fn headed(line: &str, word: &str) -> bool {
    line.strip_prefix(word).is_some_and(|rest| {
        rest.starts_with(": ") || (rest.starts_with('[') && rest.contains("]: "))
    })
}

/// Cargo's and rustc's own closing errors, which count failures already told.
fn sums_up(line: &str) -> bool {
    line.contains("could not compile `")
        || line.contains("aborting due to ")
        || line.starts_with("error: test failed, to rerun pass")
        || line.starts_with("error: doctest failed, to rerun pass")
        || (line.starts_with("error: ") && line.ends_with(" failed:") && line.contains(" target"))
}

/// The number before `label` in one part of a `test result:` line.
fn counted(part: Option<&str>, label: &str) -> Option<u64> {
    part?.trim().strip_suffix(label)?.trim_end().parse().ok()
}

impl Reader {
    #[must_use]
    pub fn new(command: &CheckCommand) -> Self {
        Self {
            kind: command.kind(),
            rust_check: command.is_rust_check(),
            reading: Reading::default(),
            open: None,
            failure_kept: false,
            late: [None; 2],
            key_open: false,
            stream: Stream::Stdout,
            lines: 0,
            suite: None,
            tests: TestCounts::default(),
            finished: 0,
            test_programs: 0,
            doc_tests: 0,
            error_summaries: 0,
            summed_warnings: 0,
            clippy_selection: [0; 3],
            clippy_commands: 0,
            clippy_ran: 0,
            clippy_no_changes: 0,
            clean_lines: 0,
            hooks: Hooks::default(),
            contradiction: None,
        }
    }

    /// Read one line, which the view holds as lines `first` to `last`.
    pub fn line(&mut self, stream: Stream, line: &str, first: u64, last: u64, bytes: usize) {
        if stream != self.stream {
            self.close();
            self.stream = stream;
            self.hooks.skipped = false;
        }
        if !line.trim().is_empty() {
            self.lines += 1;
        }
        let at = Place { first, last, bytes };
        let known = match (self.kind, stream) {
            (CheckKind::CargoTest, Stream::Stdout) => self.test_line(line, at),
            (CheckKind::CargoFmt, Stream::Stdout) => self.fmt_line(line, at),
            (
                CheckKind::CargoTest
                | CheckKind::CargoClippy
                | CheckKind::CargoCheck
                | CheckKind::CargoBuild
                | CheckKind::CargoFmt,
                _,
            ) => self.cargo_line(line, at),
            (CheckKind::PreCommit, _) => self.hook_line(line, at),
            (CheckKind::AgentLint, _) => self.agent_lint_line(line),
            (CheckKind::Make, _) => self.rust_check && self.rust_check_line(line, at),
            (CheckKind::Demanded, _) => false,
        };
        if !known {
            self.reading.unknown.get_or_insert(first);
        }
    }

    fn close(&mut self) {
        let Some(block) = self.open.take() else {
            return;
        };
        let failure = block.class == BlockClass::Failure;
        if self.reading.blocks.len() < BLOCKS {
            self.failure_kept |= failure;
            self.reading.blocks.push(block);
        } else if failure {
            let latest = self.failure_kept || self.late[0].is_some();
            self.late[usize::from(latest)] = Some(block);
        }
    }

    /// Take note of `lines` lines that the view leaves out for a private key,
    /// told by its line `marker` of `bytes` bytes. `open` when the stream ended
    /// before the key did. What those lines said is unknown.
    pub fn left_out(&mut self, lines: u64, marker: u64, bytes: usize, open: bool) {
        self.reading.left_out += lines;
        self.key_open |= open;
        self.reading.unknown.get_or_insert(marker);
        self.extend(Place {
            first: marker,
            last: marker,
            bytes,
        });
    }

    fn start(&mut self, class: BlockClass, at: Place) {
        self.close();
        self.open = Some(Block {
            class,
            first: at.first,
            last: at.last,
            bytes: at.bytes,
        });
    }

    /// Add the line to the open diagnostic, if there is one.
    const fn extend(&mut self, at: Place) -> bool {
        if let Some(block) = &mut self.open {
            block.last = at.last;
            block.bytes += at.bytes;
            true
        } else {
            false
        }
    }

    fn contradict(&mut self, why: String) {
        self.contradiction.get_or_insert(why);
    }

    fn cargo_line(&mut self, line: &str, at: Place) -> bool {
        if let Some(verb) = cargo_verb(line) {
            self.close();
            match verb {
                "Finished" => self.finished += 1,
                "Running" => self.test_programs += 1,
                "Doc-tests" => self.doc_tests += 1,
                _ => {}
            }
        } else if headed(line, "error") {
            if sums_up(line) {
                self.error_summaries += 1;
                self.start(BlockClass::Note, at);
            } else {
                self.reading.failures += 1;
                self.start(BlockClass::Failure, at);
            }
        } else if headed(line, "warning") {
            if let Some(printed) = summed_warnings(line) {
                self.summed_warnings += printed;
                self.start(BlockClass::Note, at);
            } else {
                self.reading.warnings += 1;
                self.start(BlockClass::Warning, at);
            }
        } else if line.is_empty() {
            self.close();
        } else if line == "Caused by:" || headed(line, "note") || headed(line, "help") {
            if !self.extend(at) {
                self.start(BlockClass::Note, at);
            }
        } else {
            // A failure is no pass whatever follows it. After a warning or a
            // note, a line of another form is one that larch doesn't know.
            let failing = self
                .open
                .is_some_and(|block| block.class == BlockClass::Failure);
            return ((failing || goes_on(line)) && self.extend(at))
                || line.starts_with("For more information about ")
                || line.starts_with("Some errors have detailed explanations: ");
        }
        true
    }

    fn test_line(&mut self, line: &str, at: Place) -> bool {
        if let Some(result) = line.strip_prefix("test result: ") {
            self.close();
            return self.suite_end(result);
        }
        let Some(suite) = &mut self.suite else {
            if let Some(count) = line
                .strip_prefix("running ")
                .and_then(|rest| {
                    rest.strip_suffix(" tests")
                        .or_else(|| rest.strip_suffix(" test"))
                })
                .and_then(|count| count.parse().ok())
            {
                self.suite = Some(Suite {
                    announced: count,
                    counts: TestCounts::default(),
                    failing: false,
                });
                return true;
            }
            return line.is_empty() || line.starts_with("all doctests ran in ");
        };
        if line == "failures:" {
            suite.failing = true;
            self.close();
            return true;
        }
        if suite.failing {
            if line.starts_with("---- ") && line.ends_with(" ----") {
                self.start(BlockClass::Failure, at);
                return true;
            }
            // The list of the failed tests' names follows their output.
            return self.extend(at) || line.is_empty() || line.starts_with("    ");
        }
        if line.is_empty() {
            return true;
        }
        let Some((_, end)) = line
            .strip_prefix("test ")
            .and_then(|rest| rest.split_once(" ... "))
        else {
            return line.starts_with("test ") && line.contains(" has been running for over ");
        };
        match end {
            "ok" => suite.counts.passed += 1,
            "FAILED" => suite.counts.failed += 1,
            _ if end == "ignored" || end.starts_with("ignored, ") => suite.counts.ignored += 1,
            _ => return false,
        }
        true
    }

    /// The end of a suite, its numbers held against the lines before it.
    fn suite_end(&mut self, result: &str) -> bool {
        let Some((status, numbers)) = result.split_once(". ") else {
            return false;
        };
        let mut parts = numbers.split(';');
        let (Some(passed), Some(failed), Some(ignored), Some(measured), Some(filtered_out)) = (
            counted(parts.next(), "passed"),
            counted(parts.next(), "failed"),
            counted(parts.next(), "ignored"),
            counted(parts.next(), "measured"),
            counted(parts.next(), "filtered out"),
        ) else {
            return false;
        };
        let rest = parts.next().map(str::trim);
        if rest.is_some_and(|rest| !rest.starts_with("finished in ")) || parts.next().is_some() {
            return false;
        }
        if !matches!(status, "ok" | "FAILED") || measured != 0 {
            return false;
        }
        let Some(suite) = self.suite.take() else {
            self.contradict("a test result has no suite before it".to_owned());
            return true;
        };
        let seen = suite.counts;
        if (seen.passed, seen.failed, seen.ignored) != (passed, failed, ignored)
            || suite.announced != passed + failed + ignored
            || (status == "ok") != (failed == 0)
            || (suite.failing && failed == 0)
        {
            self.contradict(format!(
                "suite {} says {passed} passed, {failed} failed, {ignored} ignored of {} announced, and its lines show {} passed, {} failed, {} ignored",
                self.tests.suites + 1,
                suite.announced,
                seen.passed,
                seen.failed,
                seen.ignored,
            ));
        }
        self.tests.suites += 1;
        self.tests.passed += passed;
        self.tests.failed += failed;
        self.tests.ignored += ignored;
        self.tests.filtered_out += filtered_out;
        self.reading.failures += failed;
        true
    }

    fn fmt_line(&mut self, line: &str, at: Place) -> bool {
        if line.starts_with("Diff in ") {
            self.reading.failures += 1;
            self.start(BlockClass::Failure, at);
            return true;
        }
        self.extend(at)
    }

    /// `make rust-check`: larch's own marks around Cargo's output.
    fn rust_check_line(&mut self, line: &str, at: Place) -> bool {
        let mark = parse_single_kv_row(line, ParseOptions::legacy());
        match mark.as_ref().map(|row| (row.key(), row.value())) {
            Some((
                key @ ("RUST_CLIPPY_CHANGED_PATHS"
                | "RUST_CLIPPY_SELECTED_PACKAGES"
                | "RUST_CLIPPY_SELECTED_TARGETS"),
                _,
            )) => {
                self.close();
                self.clippy_selection[match key {
                    "RUST_CLIPPY_CHANGED_PATHS" => 0,
                    "RUST_CLIPPY_SELECTED_PACKAGES" => 1,
                    _ => 2,
                }] += 1;
            }
            Some(("RUST_CLIPPY_COMMAND", command)) if command.starts_with("cargo clippy ") => {
                self.close();
                self.clippy_commands += 1;
            }
            Some(("RUST_CLIPPY_HOOK_RAN", "true")) => {
                self.close();
                self.clippy_ran += 1;
            }
            Some(("RUST_CLIPPY_HOOK_RAN", "false REASON=no-rust-changes")) => {
                self.close();
                self.clippy_no_changes += 1;
            }
            Some(("RUST_CLIPPY_HOOK_RAN", _)) => {
                self.close();
                self.error_summaries += 1;
            }
            _ if line.starts_with("make: *** ") => {
                self.error_summaries += 1;
                self.start(BlockClass::Note, at);
            }
            _ if line.starts_with("ERROR: ") => {
                self.reading.failures += 1;
                self.start(BlockClass::Failure, at);
            }
            _ => return self.cargo_line(line, at),
        }
        true
    }

    fn hook_line(&mut self, line: &str, at: Place) -> bool {
        let status = ["Passed", "Failed", "Skipped"].into_iter().find(|status| {
            line.strip_suffix(status).is_some_and(|name| {
                name.ends_with("...")
                    || (*status == "Skipped" && name.ends_with(')') && name.contains("...("))
            })
        });
        if let Some(status) = status {
            self.close();
            self.hooks.skipped = status == "Skipped";
            self.hooks.details = !self.hooks.skipped;
            self.hooks.failing = status == "Failed";
            match status {
                "Passed" => self.hooks.counts.passed += 1,
                "Skipped" => self.hooks.counts.skipped += 1,
                _ => {
                    self.hooks.counts.failed += 1;
                    self.reading.failures += 1;
                    self.start(BlockClass::Failure, at);
                }
            }
            return true;
        }
        if std::mem::take(&mut self.hooks.skipped)
            && line
                .strip_prefix("- hook id: ")
                .is_some_and(|id| !id.trim().is_empty())
        {
            return true;
        }
        if self.hooks.failing {
            return self.extend(at);
        }
        if self.hooks.details {
            if ["- hook id: ", "- duration: "]
                .iter()
                .any(|detail| line.starts_with(detail))
            {
                self.rust_check = line == "- hook id: cargo-clippy"
                    || (self.rust_check && line.starts_with("- duration: "));
                return true;
            }
            if self.rust_check && !line.is_empty() && self.rust_check_line(line, at) {
                return true;
            }
        }
        if line.starts_with("[WARNING] ") {
            self.reading.warnings += 1;
            self.start(BlockClass::Warning, at);
            self.close();
            return true;
        }
        if line.is_empty() {
            self.close();
            return true;
        }
        line.starts_with("[INFO] ")
    }

    fn agent_lint_line(&mut self, line: &str) -> bool {
        if line == "Plugin structure OK" {
            self.clean_lines += 1;
            return true;
        }
        line.is_empty()
            || line
                .strip_prefix('(')
                .and_then(|rest| rest.strip_suffix(" suppressed)"))
                .is_some_and(|count| count.bytes().all(|byte| byte.is_ascii_digit()))
    }

    /// End the reading.
    #[must_use]
    pub fn finish(mut self) -> Reading {
        self.close();
        self.reading.blocks.extend(self.late.iter().flatten());
        if self.kind == CheckKind::CargoTest && self.tests.suites > 0 {
            self.reading.tests = Some(self.tests);
        }
        if self.kind == CheckKind::PreCommit && self.hooks.counts != HookCounts::default() {
            self.reading.hooks = Some(self.hooks.counts);
        }
        if self.reading.failures == 0 {
            self.reading.failures = self.error_summaries;
        }
        self.reading.verdict = Some(self.verdict());
        self.reading.vouchable = self.vouchable();
        self.reading
    }

    fn vouchable(&self) -> bool {
        if self.key_open {
            return false;
        }
        // Of any other target or program larch knows no line, so none counts.
        if self.kind == CheckKind::Demanded || (self.kind == CheckKind::Make && !self.rust_check) {
            return true;
        }
        // The failures of a suite count at its end, which this one never came to.
        let failed = self.reading.failures > 0
            || (self.suite.as_ref()).is_some_and(|suite| suite.failing || suite.counts.failed > 0);
        let nothing_ran = self.reading.tests.is_some_and(|tests| tests.passed == 0)
            || self.reading.hooks.is_some_and(|hooks| hooks.passed == 0);
        self.reading.unknown.is_some() && self.contradiction.is_none() && !failed && !nothing_ran
    }

    fn verdict(&self) -> (Verdict, String) {
        if self.key_open {
            return (
                Verdict::Unverified,
                "a private key that never ends hides the rest of its output".to_owned(),
            );
        }
        if let Some(line) = self.reading.unknown
            && self.kind != CheckKind::Demanded
        {
            return (
                Verdict::Unverified,
                format!("larch doesn't know its output from line {line} on"),
            );
        }
        if let Some(why) = &self.contradiction {
            return (Verdict::Contradictory, why.clone());
        }
        if self.reading.failures > 0 {
            return (
                Verdict::Contradictory,
                format!("its output reports {} failures", self.reading.failures),
            );
        }
        if self.summed_warnings > self.reading.warnings {
            return (
                Verdict::Contradictory,
                format!(
                    "Cargo counts {} warnings and its output holds {}",
                    self.summed_warnings, self.reading.warnings
                ),
            );
        }
        let unverified = |why: &str| (Verdict::Unverified, why.to_owned());
        let proven = if self.reading.warnings > 0 {
            (
                Verdict::PassedWithWarnings,
                format!("{} warnings", self.reading.warnings),
            )
        } else {
            (Verdict::Passed, String::new())
        };
        match self.kind {
            CheckKind::CargoTest => {
                let programs = self.test_programs + self.doc_tests;
                if self.finished != 1 {
                    unverified("Cargo reported no finished build")
                } else if self.suite.is_some()
                    || self.tests.suites < programs
                    || (self.doc_tests == 0 && self.tests.suites != programs)
                {
                    (
                        Verdict::Contradictory,
                        format!(
                            "Cargo started {programs} test programs and {} reported a result",
                            self.tests.suites
                        ),
                    )
                } else if self.tests.passed == 0 {
                    (
                        Verdict::NothingRan,
                        format!(
                            "no test was executed; {} ignored, {} filtered out",
                            self.tests.ignored, self.tests.filtered_out
                        ),
                    )
                } else {
                    proven
                }
            }
            CheckKind::CargoClippy | CheckKind::CargoCheck | CheckKind::CargoBuild => {
                if self.finished == 1 {
                    proven
                } else {
                    unverified("Cargo reported no finished build")
                }
            }
            // `cargo fmt --check` says nothing when every file is formatted.
            CheckKind::CargoFmt => proven,
            CheckKind::PreCommit => {
                if self.hooks.counts.passed > 0 {
                    proven
                } else if self.hooks.counts.skipped > 0 {
                    (
                        Verdict::NothingRan,
                        format!(
                            "each of its {} hooks was skipped",
                            self.hooks.counts.skipped
                        ),
                    )
                } else {
                    unverified("pre-commit reported no hook")
                }
            }
            CheckKind::AgentLint if self.clean_lines == 1 => proven,
            CheckKind::AgentLint => unverified("agent-lint didn't say that the structure is OK"),
            CheckKind::Make if !self.rust_check => {
                unverified("larch knows no complete result of this make target")
            }
            CheckKind::Make => self.rust_check_verdict(proven),
            CheckKind::Demanded => (Verdict::Unread, UNREAD.to_owned()),
        }
    }

    fn rust_check_verdict(&self, proven: (Verdict, String)) -> (Verdict, String) {
        match (self.clippy_ran, self.clippy_no_changes) {
            (0, 1)
                if self.clippy_commands + self.finished == 0
                    && self.clippy_selection == [0; 3]
                    && self.reading.warnings == 0 =>
            {
                (
                    Verdict::NotApplicable,
                    "no Rust file changed, so Clippy didn't run".to_owned(),
                )
            }
            (1, 0) if self.clippy_selection != [1; 3] => (
                Verdict::Unverified,
                "it didn't say once each which paths, packages and targets it chose".to_owned(),
            ),
            (1, 0) if self.clippy_commands > 0 && self.finished == self.clippy_commands => proven,
            (0, 0) => (
                Verdict::Unverified,
                "it gave no evidence that Clippy completed".to_owned(),
            ),
            _ => (
                Verdict::Contradictory,
                format!(
                    "{} Clippy commands, {} finished builds, {} completions and {} reports of no Rust changes don't fit",
                    self.clippy_commands, self.finished, self.clippy_ran, self.clippy_no_changes
                ),
            ),
        }
    }
}
