use std::{
    collections::BTreeMap,
    fmt,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    repository::Repository,
    syntax::{forget_spans, parse_each_file_once},
};

/// Stable process outcomes for the lint command.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
pub enum ExitCode {
    /// No rule reported a violation.
    Clean = 0,
    /// At least one rule reported a violation.
    Findings = 1,
    /// The command could not establish a trustworthy result.
    Error = 2,
}

impl ExitCode {
    /// Return this outcome as a process status for [`std::process::ExitCode`].
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Return this outcome as a process status.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        self as i32
    }
}

/// One stable, human-readable rule violation.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Finding {
    path: String,
    line: u32,
    message: String,
}

/// Diagnostics for one completed rule that do not fail the command.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RuleOutput {
    findings: Vec<Finding>,
    warnings: Vec<String>,
    contract_lines: Vec<String>,
}

impl RuleOutput {
    /// Construct a completed rule output.
    #[must_use]
    pub const fn new(findings: Vec<Finding>, warnings: Vec<String>) -> Self {
        Self {
            findings,
            warnings,
            contract_lines: Vec::new(),
        }
    }

    /// Construct an output with machine-readable lines for direct invocation.
    #[must_use]
    pub const fn with_contract(
        findings: Vec<Finding>,
        warnings: Vec<String>,
        contract_lines: Vec<String>,
    ) -> Self {
        Self {
            findings,
            warnings,
            contract_lines,
        }
    }

    /// Construct an output containing only findings.
    #[must_use]
    pub const fn from_findings(findings: Vec<Finding>) -> Self {
        Self::new(findings, Vec::new())
    }

    /// Construct a clean output.
    #[must_use]
    pub const fn clean() -> Self {
        Self {
            findings: Vec::new(),
            warnings: Vec::new(),
            contract_lines: Vec::new(),
        }
    }

    /// Return the rule violations.
    #[must_use]
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }
}

/// The combined report emitted by one or more rules.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LintReport {
    findings: Vec<Finding>,
    warnings: Vec<String>,
    contract_lines: Vec<String>,
    rule_timings: Vec<RuleTiming>,
}

impl LintReport {
    /// Return sorted rule violations.
    #[must_use]
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Return sorted non-failing diagnostics.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Return direct-invocation machine-readable lines.
    #[must_use]
    pub fn contract_lines(&self) -> &[String] {
        &self.contract_lines
    }

    /// Return per-rule elapsed times in deterministic rule-name order.
    #[must_use]
    pub fn rule_timings(&self) -> &[RuleTiming] {
        &self.rule_timings
    }
}

/// One completed rule's elapsed time. For a rule that ran on parts of the
/// repository side by side, it is the sum over the parts.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RuleTiming {
    name: String,
    milliseconds: u128,
}

impl RuleTiming {
    fn new(name: impl Into<String>, milliseconds: u128) -> Self {
        Self {
            name: name.into(),
            milliseconds,
        }
    }

    /// Return the registered rule name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Return the elapsed time in milliseconds.
    #[must_use]
    pub const fn milliseconds(&self) -> u128 {
        self.milliseconds
    }
}

impl Finding {
    /// Construct a finding for a repository-relative path and one-based line.
    #[must_use]
    pub fn new(path: impl Into<String>, line: u32, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}: {}", self.path, self.line, self.message)
    }
}

/// A deterministic failure that prevents a rule result from being trusted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LintError(String);

impl LintError {
    /// Construct a diagnostic-safe error message.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for LintError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for LintError {}

/// Dispatch preference for work inside the fixed repository-policy pool.
///
/// This affects only when a rule starts. Findings, warnings, rule timings, and
/// direct rule selection retain their stable name-indexed order.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RuleDispatchPriority {
    /// Preserve ordinary stable dispatch order.
    Normal,
    /// Start a measured whole-repository scan before ordinary work.
    Early,
}

/// Reads the facts of a rule from the files of one part of the repository.
pub type Preparation = fn(&Repository);

/// A larch policy rule.
pub trait Rule: Sync {
    /// Return the unique command-line rule name.
    fn name(&self) -> &'static str;

    /// Return a concise user-facing description.
    fn description(&self) -> &'static str;

    /// Return the fixed-pool dispatch preference for this rule.
    fn dispatch_priority(&self) -> RuleDispatchPriority {
        RuleDispatchPriority::Normal
    }

    /// Whether the rule judges each file that [`Repository::paths`] lists without
    /// a look at any other file of that list.
    ///
    /// The runner then calls [`Self::check`] once for each part of the repository
    /// and joins what it says, so that a Rust file is parsed once for all such
    /// rules. In a part `paths()`, also through a helper such as `PathSelector`,
    /// lists only the part's files, while a file named by its path can still be
    /// read. So the findings, warnings and contract lines of the parts must
    /// together be those of the whole: a line about the repository, a count over
    /// files or a missing file that is reported once rules this out.
    fn checks_each_file_alone(&self) -> bool {
        false
    }

    /// For a rule that compares files: what reads its facts from each file that a
    /// part of the repository lists, into `Repository::file_fact`.
    ///
    /// The runner calls it for the parts, beside the rules that check each file
    /// alone, so that they share one parse. [`Self::check`] asks for the same facts
    /// and reads those that are missing, so its result doesn't depend on this.
    fn preparation(&self) -> Option<Preparation> {
        None
    }

    /// Check one validated repository snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error when the rule cannot produce a trustworthy result.
    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError>;
}

/// An immutable, name-indexed set of rules.
pub struct RuleRegistry<'rule> {
    rules: BTreeMap<&'static str, &'rule dyn Rule>,
}

impl<'rule> RuleRegistry<'rule> {
    /// Build a registry and reject duplicate or malformed rule names.
    ///
    /// # Errors
    ///
    /// Returns an error when a rule name is malformed or duplicated.
    pub fn new(rules: &'rule [&'rule dyn Rule]) -> Result<Self, LintError> {
        Self::from_rules(rules.iter().copied())
    }

    fn from_rules(rules: impl IntoIterator<Item = &'rule dyn Rule>) -> Result<Self, LintError> {
        let mut registered = BTreeMap::new();
        for rule in rules {
            let name = rule.name();
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            {
                return Err(LintError::new(format!("invalid rule name: {name:?}")));
            }
            if registered.insert(name, rule).is_some() {
                return Err(LintError::new(format!("duplicate rule name: {name}")));
            }
        }
        Ok(Self { rules: registered })
    }

    /// Return the named rule, if it is registered.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&dyn Rule> {
        self.rules.get(name).copied()
    }

    /// Iterate rules in stable name order.
    pub fn iter(&self) -> impl Iterator<Item = &dyn Rule> {
        self.rules.values().copied()
    }
}

impl RuleRegistry<'static> {
    /// Build a registry from distributed static registrations.
    ///
    /// # Errors
    ///
    /// Returns an error when a rule name is malformed or duplicated.
    pub fn from_static(
        rules: impl IntoIterator<Item = &'static dyn Rule>,
    ) -> Result<Self, LintError> {
        Self::from_rules(rules)
    }
}

const MAX_PARALLEL_RULES: usize = 4;

/// The source in one part of the repository, for the rules that check each file
/// alone: small enough to share out evenly and to hold the trees of.
const PART_BYTES: usize = 1 << 20;

struct CompletedRule {
    name: &'static str,
    elapsed_milliseconds: u128,
    result: Result<RuleOutput, LintError>,
}

/// Run rules against a discovered repository and return sorted findings.
///
/// # Errors
///
/// Returns an error when any rule cannot produce a trustworthy result.
pub fn run<'rule>(
    repository: &Repository,
    rules: impl IntoIterator<Item = &'rule dyn Rule>,
) -> Result<LintReport, LintError> {
    let rules: Vec<&dyn Rule> = rules.into_iter().collect();
    let completed = run_rules(repository, &rules);
    let mut report = LintReport::default();
    for (rule, completed_rule) in rules.iter().zip(completed) {
        let output = match completed_rule.result {
            // Of several errors the rule reports the one that it finds first in
            // the whole repository, which a part can't tell.
            Err(_) if rule.checks_each_file_alone() => rule.check(repository)?,
            result => result?,
        };
        report.findings.extend(output.findings);
        report.warnings.extend(output.warnings);
        report.contract_lines.extend(output.contract_lines);
        report.rule_timings.push(RuleTiming::new(
            completed_rule.name,
            completed_rule.elapsed_milliseconds,
        ));
    }
    report.findings.sort();
    report.findings.dedup();
    report.warnings.sort();
    report.warnings.dedup();
    report
        .rule_timings
        .sort_by(|left, right| left.name.cmp(&right.name));
    Ok(report)
}

/// What one worker does at a time.
enum Task {
    /// One rule for the whole repository.
    Rule(usize),
    /// Every rule that checks each file alone, and every preparation, for one part
    /// of the repository.
    Part(usize),
}

struct CompletedTask {
    index: usize,
    part: usize,
    elapsed: Duration,
    result: Result<RuleOutput, LintError>,
}

fn run_rules(repository: &Repository, rules: &[&dyn Rule]) -> Vec<CompletedRule> {
    if rules.is_empty() {
        return Vec::new();
    }
    let alone: Vec<usize> = (0..rules.len())
        .filter(|index| rules[*index].checks_each_file_alone())
        .collect();
    let prepared: Vec<(usize, Preparation)> = rules
        .iter()
        .enumerate()
        .filter_map(|(index, rule)| Some((index, rule.preparation()?)))
        .collect();
    let is_prepared = |index: &usize| prepared.iter().any(|(rule, _)| rule == index);
    let parts = if alone.is_empty() && prepared.is_empty() {
        Vec::new()
    } else {
        repository.parts(PART_BYTES)
    };
    let (last, first): (Vec<usize>, Vec<usize>) = schedule_rule_indices(rules)
        .into_iter()
        .filter(|index| !alone.contains(index))
        .partition(is_prepared);
    let schedule: Vec<Task> = first
        .into_iter()
        .map(Task::Rule)
        .chain((0..parts.len()).map(Task::Part))
        .chain(last.into_iter().map(Task::Rule))
        .collect();
    let next = AtomicUsize::new(0);
    let completed = Mutex::new(Vec::new());
    let timed = |index: usize, part: usize, work: &dyn Fn() -> Result<RuleOutput, LintError>| {
        let started = Instant::now();
        let result = work();
        completed
            .lock()
            .expect("rule completion lock is not poisoned")
            .push(CompletedTask {
                index,
                part,
                elapsed: started.elapsed(),
                result,
            });
    };
    std::thread::scope(|scope| {
        for _ in 0..schedule.len().min(MAX_PARALLEL_RULES) {
            scope.spawn(|| {
                while let Some(task) = schedule.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match task {
                        Task::Rule(index) => {
                            timed(*index, 0, &|| rules[*index].check(repository));
                            forget_spans();
                        }
                        Task::Part(part) => parse_each_file_once(|| {
                            for index in &alone {
                                timed(*index, *part, &|| rules[*index].check(&parts[*part]));
                            }
                            for (index, prepare) in &prepared {
                                timed(*index, *part, &|| {
                                    prepare(&parts[*part]);
                                    Ok(RuleOutput::clean())
                                });
                            }
                        }),
                    }
                }
            });
        }
    });
    let mut completed = completed
        .into_inner()
        .expect("rule completion lock is not poisoned");
    completed.sort_by_key(|task| (task.index, task.part));
    join_parts(rules, completed)
}

/// Join what a rule said about each part, in the order of the parts. A rule that
/// failed on a part has failed.
fn join_parts(rules: &[&dyn Rule], tasks: Vec<CompletedTask>) -> Vec<CompletedRule> {
    let mut joined: Vec<(usize, Duration, Result<RuleOutput, LintError>)> = Vec::new();
    for task in tasks {
        match joined.last_mut() {
            Some((index, elapsed, result)) if *index == task.index => {
                *elapsed += task.elapsed;
                match (result, task.result) {
                    (Ok(output), Ok(more)) => {
                        output.findings.extend(more.findings);
                        output.warnings.extend(more.warnings);
                        output.contract_lines.extend(more.contract_lines);
                    }
                    (result @ Ok(_), error @ Err(_)) => *result = error,
                    (Err(_), _) => {}
                }
            }
            _ => joined.push((task.index, task.elapsed, task.result)),
        }
    }
    joined
        .into_iter()
        .map(|(index, elapsed, result)| CompletedRule {
            name: rules[index].name(),
            elapsed_milliseconds: elapsed.as_millis(),
            result,
        })
        .collect()
}

fn schedule_rule_indices(rules: &[&dyn Rule]) -> Vec<usize> {
    // Start measured whole-repository scans early, without creating workers or
    // changing the original rule index used for report rendering.
    let mut schedule: Vec<usize> = (0..rules.len()).collect();
    schedule.sort_by_key(|index| std::cmp::Reverse(rules[*index].dispatch_priority()));
    schedule
}

/// Return the process outcome associated with a completed rule run.
#[must_use]
pub const fn finding_exit_code(findings: &[Finding]) -> ExitCode {
    if findings.is_empty() {
        ExitCode::Clean
    } else {
        ExitCode::Findings
    }
}

/// Print findings in the command's stable format.
pub fn render_findings(
    findings: &[Finding],
    output: &mut impl std::io::Write,
) -> Result<(), LintError> {
    for finding in findings {
        writeln!(output, "{finding}")
            .map_err(|error| LintError::new(format!("cannot write finding: {error}")))?;
    }
    Ok(())
}

/// Print non-failing diagnostics in a stable format.
pub fn render_warnings(
    warnings: &[String],
    output: &mut impl std::io::Write,
) -> Result<(), LintError> {
    for warning in warnings {
        writeln!(output, "warning: {warning}")
            .map_err(|error| LintError::new(format!("cannot write warning: {error}")))?;
    }
    Ok(())
}

/// Print machine-readable direct-invocation contract lines.
///
/// # Errors
///
/// Returns an error when the output stream cannot be written.
pub fn render_contract_lines(
    contract_lines: &[String],
    output: &mut impl std::io::Write,
) -> Result<(), LintError> {
    for line in contract_lines {
        writeln!(output, "{line}")
            .map_err(|error| LintError::new(format!("cannot write contract line: {error}")))?;
    }
    Ok(())
}

/// Print a deterministic rule list.
pub fn render_rule_list(
    registry: &RuleRegistry<'_>,
    output: &mut impl std::io::Write,
) -> Result<(), LintError> {
    for rule in registry.iter() {
        writeln!(output, "{}\t{}", rule.name(), rule.description())
            .map_err(|error| LintError::new(format!("cannot write rule list: {error}")))?;
    }
    Ok(())
}

/// Render an error to the command's diagnostic stream.
pub fn render_error(error: &LintError, output: &mut impl std::io::Write) -> ExitCode {
    let _ = writeln!(output, "larch-lint: error: {error}");
    ExitCode::Error
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::{Finding, LintError, Rule, RuleDispatchPriority, RuleOutput, RuleRegistry};
    use crate::repository::{Git, Repository};
    use crate::syntax::RustSyntax;

    #[derive(Debug)]
    struct FixtureRule;

    impl Rule for FixtureRule {
        fn name(&self) -> &'static str {
            "fixture"
        }

        fn description(&self) -> &'static str {
            "fixture rule"
        }

        fn check(&self, _repository: &Repository) -> Result<RuleOutput, LintError> {
            Ok(RuleOutput::from_findings(vec![
                Finding::new("z.md", 1, "later"),
                Finding::new("a.md", 2, "first"),
            ]))
        }
    }

    #[derive(Debug)]
    struct NamedFixtureRule {
        name: &'static str,
        priority: RuleDispatchPriority,
    }

    impl Rule for NamedFixtureRule {
        fn name(&self) -> &'static str {
            self.name
        }

        fn description(&self) -> &'static str {
            "named fixture rule"
        }

        fn dispatch_priority(&self) -> RuleDispatchPriority {
            self.priority
        }

        fn check(&self, _repository: &Repository) -> Result<RuleOutput, LintError> {
            Ok(RuleOutput::from_findings(vec![Finding::new(
                format!("{}.md", self.name),
                1,
                self.name,
            )]))
        }
    }

    #[derive(Debug)]
    struct FakeGit {
        root: PathBuf,
    }

    impl Git for FakeGit {
        fn repository_root(&self, _cwd: &Path) -> Result<PathBuf, LintError> {
            Ok(self.root.clone())
        }

        fn listed_paths(&self, _root: &Path) -> Result<Vec<u8>, LintError> {
            Ok(b"H fixture.md\0".to_vec())
        }
    }

    fn fixture_repository() -> Repository {
        let temporary = tempfile::tempdir().expect("tempdir");
        std::fs::write(temporary.path().join("fixture.md"), "fixture\n").expect("write fixture");
        Repository::discover(
            &FakeGit {
                root: temporary.path().to_path_buf(),
            },
            temporary.path(),
        )
        .expect("discover fixture repository")
    }

    /// Finds each path that the repository lists, and how many it lists.
    struct ListedPaths {
        alone: bool,
        /// The files that fail, the first one first.
        fails_on: &'static [&'static str],
    }

    impl Rule for ListedPaths {
        fn name(&self) -> &'static str {
            "listed-paths"
        }

        fn description(&self) -> &'static str {
            "fixture rule that lists paths"
        }

        fn checks_each_file_alone(&self) -> bool {
            self.alone
        }

        fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
            let listed = repository.paths().len();
            let mut findings = Vec::new();
            for fails in self.fails_on {
                if repository
                    .paths()
                    .iter()
                    .any(|path| path.as_str() == *fails)
                {
                    return Err(LintError::new(format!("{fails} fails")));
                }
            }
            for path in repository.paths() {
                let read = RustSyntax::parse(path.as_str(), &repository.read_utf8(path)?)?;
                let line = u32::try_from(read.file().items.len()).expect("line");
                findings.push(Finding::new(
                    path.as_str(),
                    line,
                    format!("one of {listed}"),
                ));
            }
            assert_eq!(repository.all_paths().count(), 3);
            Ok(RuleOutput::from_findings(findings))
        }
    }

    #[test]
    fn a_rule_that_checks_each_file_alone_sees_every_file_in_some_part() {
        let temporary = tempfile::tempdir().expect("tempdir");
        for (name, items) in [("a.rs", 1), ("b.rs", 2), ("c.rs", 3)] {
            // Each file fills a part.
            let source = format!(
                "{}//{}\n",
                "mod m;\n".repeat(items),
                "x".repeat(super::PART_BYTES)
            );
            std::fs::write(temporary.path().join(name), source).expect("write fixture");
        }
        let git = ThreeFiles(temporary.path().to_path_buf());
        let repository = Repository::discover(&git, temporary.path()).expect("discover");
        let run = |alone, fails_on| {
            let rule = ListedPaths { alone, fails_on };
            super::run(&repository, [&rule as &dyn Rule]).map(|report| {
                assert_eq!(report.rule_timings().len(), 1);
                let findings = report.findings().iter().map(ToString::to_string);
                findings.collect::<Vec<_>>()
            })
        };

        let whole = run(false, &[]).expect("whole");
        assert_eq!(
            whole,
            ["a.rs:1: one of 3", "b.rs:2: one of 3", "c.rs:3: one of 3"]
        );
        let parts = run(true, &[]).expect("parts");
        assert_eq!(
            parts,
            ["a.rs:1: one of 1", "b.rs:2: one of 1", "c.rs:3: one of 1"]
        );
        // The rule names the same error of two as it does for the whole.
        let errors = &["c.rs", "a.rs"];
        assert_eq!(run(true, errors), Err(LintError::new("c.rs fails")));
        assert_eq!(run(true, errors), run(false, errors));
    }

    /// Counts the items of all files, and how often it read a file for that.
    struct CountedItems;

    static ITEM_READS: AtomicUsize = AtomicUsize::new(0);
    static PREPARED_PARTS: AtomicUsize = AtomicUsize::new(0);

    fn items(repository: &Repository) -> Result<usize, LintError> {
        let mut count = 0;
        for path in repository.paths() {
            count += *repository.file_fact(path, || {
                ITEM_READS.fetch_add(1, Ordering::Relaxed);
                let read = RustSyntax::parse(path.as_str(), &repository.read_utf8(path)?)?;
                Ok(read.file().items.len())
            })?;
        }
        Ok(count)
    }

    impl Rule for CountedItems {
        fn name(&self) -> &'static str {
            "counted-items"
        }

        fn description(&self) -> &'static str {
            "fixture rule that compares files"
        }

        fn preparation(&self) -> Option<fn(&Repository)> {
            Some(|part| {
                assert_eq!(part.paths().len(), 1);
                let _ = items(part);
                PREPARED_PARTS.fetch_add(1, Ordering::Relaxed);
            })
        }

        fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
            let message = format!("{} items", items(repository)?);
            Ok(RuleOutput::from_findings(vec![Finding::new(
                "all", 1, message,
            )]))
        }
    }

    #[test]
    fn a_prepared_rule_sees_the_whole_repository_and_reads_each_file_once() {
        let temporary = tempfile::tempdir().expect("tempdir");
        let write = |name: &str, start: &str| {
            let source = format!("{start}//{}\n", "x".repeat(super::PART_BYTES));
            std::fs::write(temporary.path().join(name), source).expect("write fixture");
        };
        write("a.rs", "mod m;\n");
        write("b.rs", "mod m;\nmod n;\n");
        write("c.rs", "mod m;\n");
        let git = ThreeFiles(temporary.path().to_path_buf());
        let run = || {
            let repository = Repository::discover(&git, temporary.path()).expect("discover");
            super::run(&repository, [&CountedItems as &dyn Rule])
        };

        let report = run().expect("report");
        assert_eq!(report.findings(), [Finding::new("all", 1, "4 items")]);
        assert_eq!(report.rule_timings().len(), 1);
        assert_eq!(ITEM_READS.load(Ordering::Relaxed), 3);
        assert_eq!(PREPARED_PARTS.load(Ordering::Relaxed), 3);

        // A file that fails fails the rule, and the first one names the error.
        write("b.rs", "mod {\n");
        write("c.rs", "mod {\n");
        let error = run().expect_err("broken files").to_string();
        assert!(error.starts_with("b.rs: "), "{error}");
    }

    struct ThreeFiles(PathBuf);

    impl Git for ThreeFiles {
        fn repository_root(&self, _cwd: &Path) -> Result<PathBuf, LintError> {
            Ok(self.0.clone())
        }

        fn listed_paths(&self, _root: &Path) -> Result<Vec<u8>, LintError> {
            Ok(b"H a.rs\0H b.rs\0H c.rs\0".to_vec())
        }
    }

    #[test]
    fn registry_rejects_duplicate_names() {
        let rule = FixtureRule;
        assert!(RuleRegistry::new(&[&rule, &rule]).is_err());
    }

    #[test]
    fn findings_have_the_nonzero_exit_code() {
        assert_eq!(
            super::finding_exit_code(&[Finding::new("a.md", 1, "fixture")]),
            super::ExitCode::Findings
        );
    }

    #[test]
    fn early_dispatch_keeps_report_order_deterministic() {
        let repository = fixture_repository();
        let zulu = NamedFixtureRule {
            name: "zulu",
            priority: RuleDispatchPriority::Normal,
        };
        let alpha = NamedFixtureRule {
            name: "alpha",
            priority: RuleDispatchPriority::Normal,
        };
        let middle = NamedFixtureRule {
            name: "middle",
            priority: RuleDispatchPriority::Early,
        };
        let rules: [&dyn Rule; 3] = [&zulu, &alpha, &middle];
        assert_eq!(super::schedule_rule_indices(&rules), [2, 0, 1]);

        let report = super::run(&repository, rules).expect("run fixture rules");
        let findings: Vec<String> = report.findings().iter().map(ToString::to_string).collect();
        assert_eq!(
            findings,
            [
                "alpha.md:1: alpha",
                "middle.md:1: middle",
                "zulu.md:1: zulu"
            ]
        );
        let timing_names: Vec<&str> = report
            .rule_timings()
            .iter()
            .map(super::RuleTiming::name)
            .collect();
        assert_eq!(timing_names, ["alpha", "middle", "zulu"]);
    }
}
