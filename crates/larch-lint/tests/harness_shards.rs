//! Every shell harness of the Makefile runs in exactly one `test-harnesses-N`
//! shard. The shard lines are read literally, one line each.
//!
//! The Rust checks of repository text run in a shard too: CI builds no Rust
//! tests for a pull request that changes only skills or documents.

use std::collections::{BTreeMap, BTreeSet};

use super::prompt_text::{assert_none, read, regex};

/// The one Cargo target of the shards.
const TEXT_CHECKS: &str = "test-prompt-text";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Recipe {
    /// Only prerequisites.
    Aggregate,
    Bash,
    Pytest,
    Cargo,
}

fn recipe_kind(line: &str) -> Recipe {
    if regex(r"(^|\s)[@+-]*(\S*/)?cargo(\s|$)|\$\$?[({]?CARGO").is_match(line) {
        Recipe::Cargo
    } else if regex(r"pytest|\$\$?[({]?PYTEST").is_match(line) {
        Recipe::Pytest
    } else {
        Recipe::Bash
    }
}

fn is_harness(target: &str) -> bool {
    target.starts_with("test") || target.ends_with("-bash-harness")
}

/// Return each target and what its whole recipe runs. A blank line ends a rule.
fn targets(makefile: &str) -> BTreeMap<&str, Recipe> {
    let mut targets = BTreeMap::new();
    let mut current = None;
    for line in makefile.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with('\t') {
            if let Some(recipe) = current.and_then(|name| targets.get_mut(name)) {
                *recipe = recipe_kind(line).max(*recipe);
            }
            continue;
        }
        current = line
            .split_once(':')
            .map(|(name, _)| name)
            .filter(|name| !name.is_empty() && !name.starts_with(char::is_whitespace));
        if let Some(name) = current {
            targets.entry(name).or_insert(Recipe::Aggregate);
        }
    }
    targets
}

fn phony(makefile: &str) -> BTreeSet<String> {
    makefile
        .replace("\\\n", " ")
        .lines()
        .filter_map(|line| line.strip_prefix(".PHONY:"))
        .flat_map(str::split_whitespace)
        .map(ToOwned::to_owned)
        .collect()
}

fn problems(makefile: &str) -> Vec<String> {
    let mut problems = Vec::new();
    let targets = targets(makefile);
    let phony = phony(makefile);
    let shard = regex(r"^test-harnesses-[0-9]+$");
    let mut shards = BTreeSet::new();
    let mut members = BTreeSet::new();
    let mut aggregate = Vec::new();
    for line in makefile.lines() {
        let Some((name, prerequisites)) = line.split_once(':') else {
            continue;
        };
        if name == "test-harnesses" {
            aggregate.push(prerequisites.split_whitespace().collect::<BTreeSet<_>>());
        }
        if !shard.is_match(name) {
            continue;
        }
        if !shards.insert(name) {
            problems.push(format!("{name} is declared twice"));
        }
        if line.contains('\\') {
            problems.push(format!("{name} is not on one physical line"));
        }
        for member in prerequisites.split_whitespace() {
            if !members.insert(member) {
                problems.push(format!("{member} is in the shards twice"));
            }
            match targets.get(member) {
                Some(Recipe::Bash) if is_harness(member) => {}
                Some(Recipe::Cargo) if member == TEXT_CHECKS => {}
                kind => problems.push(format!("{member} in {name} is no shell harness: {kind:?}")),
            }
        }
    }
    if shards.is_empty() {
        problems.push("no shard is declared".to_owned());
    }
    if aggregate != [shards] {
        problems.push("test-harnesses must be declared once, with exactly the shards".to_owned());
    }
    if !members.contains(TEXT_CHECKS) {
        problems.push(format!("{TEXT_CHECKS} is in no shard"));
    }
    // A file of its name would else keep Make from running these checks.
    if !phony.contains(TEXT_CHECKS) {
        problems.push(format!("{TEXT_CHECKS} is not in .PHONY"));
    }
    let standard = regex(r"^test-[a-z0-9-]+$");
    for (&name, &recipe) in &targets {
        if name.starts_with("test") && !standard.is_match(name) {
            problems.push(format!("{name} is no lower-case name with hyphens"));
        }
        if recipe != Recipe::Bash || !is_harness(name) {
            continue;
        }
        if !members.contains(name) {
            problems.push(format!("{name} is in no shard"));
        }
        if !phony.contains(name) {
            problems.push(format!("{name} is not in .PHONY"));
        }
    }
    problems
}

#[test]
fn every_shell_harness_is_in_one_shard() {
    assert_none(&problems(&read("Makefile")), "Makefile");
}

const GOOD: &str = "\
.PHONY: test-harnesses test-harnesses-1 test-harnesses-2 test-alpha \\
  test-beta report-bash-harness test-prompt-text
test-harnesses: test-harnesses-1 test-harnesses-2
test-harnesses-1: test-alpha report-bash-harness
test-harnesses-2: test-beta test-prompt-text
test-prompt-text:
	cargo test text
test-alpha:
	bash scripts/test-alpha.sh
test-beta:
	# A comment between.
	bash scripts/test-beta.sh
report-bash-harness:
	bash scripts/test-report.sh
test-in-rust:
	$(MARK) --label $@ -- cargo test alpha
eval-research:
	scripts/larch.sh eval research
";

#[test]
fn a_broken_partition_is_found() {
    assert_eq!(problems(GOOD), [] as [&str; 0]);
    let shard = "test-harnesses-2: test-beta test-prompt-text";
    let with = |member: &str, rule: &str| {
        format!("{}{rule}", GOOD.replace(shard, &format!("{shard} {member}")))
    };
    for (makefile, problem) in [
        (format!("{GOOD}test-new:\n\tbash x.sh\n"), "test-new is in no shard"),
        (
            GOOD.replace(" report-bash-harness\ntest-harnesses-2", "\ntest-harnesses-2"),
            "report-bash-harness is in no shard",
        ),
        (with("test-new", ""), "test-new in test-harnesses-2 is no shell harness: None"),
        (with("eval-research", ""), "eval-research in test-harnesses-2 is no shell harness"),
        (with("test-alpha", ""), "test-alpha is in the shards twice"),
        (with("\\", ""), "not on one physical line"),
        (format!("{GOOD}test-harnesses-2: test-beta\n"), "declared twice"),
        (format!("{GOOD}test_foo:\n\tbash x.sh\n"), "test_foo is no lower-case name"),
        (format!("{GOOD}test-foo_bar:\n\tbash x.sh\n"), "test-foo_bar is no lower-case name"),
        (
            GOOD.replace("test-harnesses: test-harnesses-1 ", "test-harnesses: "),
            "with exactly the shards",
        ),
        (
            GOOD.replace("test-harnesses: ", "test-harnesses: test-harnesses-3 "),
            "with exactly the shards",
        ),
        (GOOD.replace("  test-beta ", "  "), "test-beta is not in .PHONY"),
        (
            GOOD.replace("harness test-prompt-text\n", "harness\n"),
            "test-prompt-text is not in .PHONY",
        ),
        (with("test-all", "test-all: test-alpha test-in-rust\n"), "Some(Aggregate)"),
        (with("test-x", "test-x:\n\tpytest -q x.py\n"), "Some(Pytest)"),
        (with("test-x", "test-x:\n\t$(PYTEST) -q x.py\n"), "Some(Pytest)"),
        (with("test-x", "test-x:\n\tpytest x.py\n\tbash x.sh\n"), "Some(Pytest)"),
        (with("test-x", "test-x:\n\t@cargo test\n"), "Some(Cargo)"),
        (with("test-x", "test-x:\n\t/usr/bin/cargo test\n"), "Some(Cargo)"),
        (with("test-x", "test-x:\n\t$(CARGO) test\n"), "Some(Cargo)"),
        (
            GOOD.replace("test-beta test-prompt-text", "test-beta"),
            "test-prompt-text is in no shard",
        ),
        (String::new(), "no shard is declared"),
    ] {
        let found = self::problems(&makefile);
        assert!(
            found.iter().any(|found| found.contains(problem)),
            "{problem}: {found:?}"
        );
    }
}
