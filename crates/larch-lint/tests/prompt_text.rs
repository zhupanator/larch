//! Contracts of this repository's own prompts and shell harnesses that need
//! more than a pin of `config/skill-structure-pins.jsonl`.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind::{NotADirectory, NotFound};
use std::path::{Path, PathBuf};

use regex::Regex;

pub const IMPLEMENT_SKILL: &str = "skills/implement/SKILL.md";
const SUBSKILL_INVOCATION: &str = "skills/shared/subskill-invocation.md";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn is_file(relative: &str) -> bool {
    root().join(relative).is_file()
}

pub fn read(relative: &str) -> String {
    // Opening a named pipe would wait for a writer.
    assert!(is_file(relative), "{relative}: not a regular file");
    fs::read_to_string(root().join(relative)).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

pub fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("test regex")
}

/// Return the names in a directory, sorted, with the directory before each.
/// A directory that isn't there has none; one that can't be read fails.
fn list(relative: &str) -> Vec<String> {
    let entries = match fs::read_dir(root().join(relative)) {
        Ok(entries) => entries,
        Err(error) if matches!(error.kind(), NotFound | NotADirectory) => return Vec::new(),
        Err(error) => panic!("{relative}: {error}"),
    };
    let mut names: Vec<_> = entries
        .map(|entry| {
            let name = entry.expect("directory entry").file_name();
            format!("{relative}/{}", name.to_str().expect("UTF-8 name"))
        })
        .collect();
    names.sort();
    names
}

/// Return what is at a path itself, not what a link there names.
fn kind(path: &str) -> fs::FileType {
    let found = fs::symlink_metadata(root().join(path));
    found.expect("listed path").file_type()
}

/// Return the files of every directory below `relative` that is named `scripts`.
fn list_scripts_below(relative: &str) -> Vec<String> {
    let mut found = Vec::new();
    for path in list(relative) {
        if !kind(&path).is_dir() {
            continue;
        }
        if path.ends_with("/scripts") {
            found.extend(list(&path));
        }
        found.extend(list_scripts_below(&path));
    }
    found
}

/// Return the files of `skills/<skill>/<directory>` for every skill.
fn list_in_skills(directory: &str) -> Vec<String> {
    list("skills")
        .iter()
        .flat_map(|skill| list(&format!("{skill}/{directory}")))
        .collect()
}

fn has_extension(path: &str, extension: &str) -> bool {
    Path::new(path).extension().is_some_and(|kind| kind == extension)
}

fn is_harness(path: &str) -> bool {
    has_extension(path, "sh") && path.contains("/test-")
}

pub fn assert_none(violations: &[String], rule: &str) {
    assert!(violations.is_empty(), "{rule}:\n{}", violations.join("\n"));
}

#[test]
fn references_have_their_three_headers_and_no_line_range() {
    let references: Vec<_> = list_in_skills("references")
        .into_iter()
        .filter(|path| has_extension(path, "md"))
        .collect();
    assert!(!references.is_empty(), "no reference file found");
    let mut violations = Vec::new();
    for path in references {
        let source = read(&path);
        for header in ["**Consumer**:", "**Contract**:", "**When to load**:"] {
            if !source.lines().any(|line| line.starts_with(header)) {
                violations.push(format!("{path}: lacks {header}"));
            }
        }
        violations.extend(
            stale_line_ranges(&source)
                .iter()
                .map(|line| format!("{path}: the contract cites a line range: {line}")),
        );
    }
    assert_none(&violations, "reference headers");
}

/// Return the lines of the `**Contract**:` paragraph that cite lines, as
/// `L10-20`. Such a citation goes stale when the cited file changes (#322).
fn stale_line_ranges(source: &str) -> Vec<&str> {
    let range = regex(r"(^|[^[:alnum:]_])L[0-9]+(-|–|—)[0-9]+");
    source
        .lines()
        .skip_while(|line| !line.starts_with("**Contract**:"))
        .take_while(|line| {
            !line.trim().is_empty()
                && !line.starts_with("**Consumer**:")
                && !line.starts_with("**When to load**:")
        })
        .filter(|line| range.is_match(line))
        .collect()
}

#[test]
fn stale_line_ranges_are_found_only_in_the_contract_paragraph() {
    assert_eq!(
        stale_line_ranges("L1-2\n**Contract**: see L10–20\n**Note**: L3-4\n**When to load**: L5-6\n"),
        ["**Contract**: see L10–20", "**Note**: L3-4"]
    );
    assert_eq!(
        stale_line_ranges("**Contract**: modelL5-10\n \nL7-8\n"),
        [] as [&str; 0]
    );
}

#[test]
fn every_checks_launch_of_implement_says_how_to_continue() {
    let source = read(IMPLEMENT_SKILL);
    let lines: Vec<_> = source.lines().collect();
    let launcher = r#""$HOME/.cache/larch/sessions/implement-run-$PPID.sh" skills/implement/scripts/"#;
    let mut sites = 0;
    let mut violations = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        // The Step 5 launch with --record-only is a timing fence.
        let runs = |script: &str| line.contains(&format!("{launcher}{script}"));
        if !(runs("run-step-checks.sh")
            || runs("step-6-entry.sh")
            || (runs("step-5-resume.sh") && !line.contains("--record-only")))
        {
            continue;
        }
        sites += 1;
        let before = lines[index.saturating_sub(5)..index].join("\n");
        for (what, needles) in [
            ("continuation opener", &["> **Continue after"][..]),
            ("failure macro", &["Checks Failure Entry Macro"]),
            (
                "way on after success",
                &[
                    "RELEVANT_CHECKS_SKIPPED=true",
                    "NEXT_ACTION=continue",
                    "NEXT_ACTION=skip-to-7a",
                    "checks pass",
                ],
            ),
        ] {
            if !needles.iter().any(|needle| before.contains(needle)) {
                violations.push(format!("line {}: no {what} in the 5 lines above", index + 1));
            }
        }
        if line.contains("checks-step5-resume")
            && !before.contains("On checks pass, apply the composite stdout parsing slice and full resume envelope contract below.")
        {
            violations.push(format!("line {}: no Step 5 success line above", index + 1));
        }
    }
    for retired in [
        "Invoke `/relevant-checks` via the Skill tool",
        "re-invoke `/relevant-checks` via the Skill tool",
        "`/relevant-checks`; commit via",
    ] {
        if source.contains(retired) {
            violations.push(format!("retired call of the checks skill: {retired}"));
        }
    }
    assert_none(&violations, IMPLEMENT_SKILL);
    assert_eq!(sites, 3, "launches of the checks in {IMPLEMENT_SKILL}");
}

const BANNER: &str = "The banner MUST appear in these orchestrator SKILL.md files:";
const NO_BANNER: &str = "The banner MUST NOT appear in pure-delegator SKILL.md files:";

/// The scope list tells an author which skills carry the banner. The pins
/// enforce it. A skill added to one of them only is a defect.
#[test]
fn the_banner_scope_list_names_the_skills_that_the_pins_check() {
    let document = read(SUBSKILL_INVOCATION);
    let scope = document
        .split_once("\n### Scope list\n")
        .expect("scope list")
        .1;
    let scope = scope.split("\n## ").next().unwrap_or(scope);
    let entry = regex(r"^- `(skills/[^`]+/SKILL\.md)`\s*$");
    // The last introduction line above an entry tells its list.
    let listed = |heading: &str| -> BTreeSet<String> {
        let mut current = "";
        let mut listed = BTreeSet::new();
        for line in scope.lines() {
            if [BANNER, NO_BANNER].contains(&line) {
                current = line;
            } else if let Some(found) = entry.captures(line)
                && current == heading
            {
                listed.insert(found[1].to_owned());
            }
        }
        listed
    };
    let manifest = read("crates/larch-lint/config/skill-structure-pins.jsonl");
    let pinned = |id: &str| -> BTreeSet<String> {
        manifest
            .lines()
            .filter(|line| line.starts_with('{'))
            .filter_map(|line| {
                let pin: serde_json::Value = serde_json::from_str(line).expect("pin");
                let path = pin["id"].as_str()?.strip_prefix(id)?;
                assert_eq!(pin["path"], path, "the pin's id names its path");
                Some(path.to_owned())
            })
            .collect()
    };
    for (heading, id) in [
        (BANNER, "anti-halt reminder: "),
        (NO_BANNER, "anti-halt banner: a pure delegator has none: "),
    ] {
        let listed = listed(heading);
        assert!(!listed.is_empty(), "empty list: {heading}");
        assert_eq!(listed, pinned(id), "{SUBSKILL_INVOCATION}: {heading}");
    }
    // `/review` and `/triage` have their banner pins among those of their skill.
    for path in listed(BANNER) {
        let banner = manifest.lines().any(|line| {
            serde_json::from_str::<serde_json::Value>(line).is_ok_and(|pin| {
                pin["path"] == path.as_str()
                    && pin["kind"] == "contains"
                    && pin["needle"] == "**Anti-halt continuation reminder.**"
            })
        });
        assert!(banner, "no pin of the banner in {path}");
    }
}

/// Return the one-based lines that match and lack the annotation in the three
/// lines above. Changing text in a prompt defeats the vendor's prompt cache.
fn unannotated(source: &str, matches: impl Fn(&str) -> bool) -> Vec<usize> {
    let lines: Vec<_> = source.lines().collect();
    (0..lines.len())
        .filter(|&index| {
            matches(lines[index])
                && !lines[index.saturating_sub(3)..index]
                    .iter()
                    .any(|line| line.contains("intentionally non-stable:"))
        })
        .map(|index| index + 1)
        .collect()
}

fn unstable(line: &str) -> bool {
    ["$(date", "$(uuidgen", "$(openssl rand", "$$"]
        .iter()
        .any(|token| line.contains(token))
        || regex(r"(^|[^A-Za-z0-9_])\$RANDOM([^A-Za-z0-9_]|$)").is_match(line)
}

#[test]
fn changing_text_in_a_prompt_is_annotated() {
    let mut surfaces = vec![
        IMPLEMENT_SKILL.to_owned(),
        "crates/larch-core/src/implement/checks_lint_fix.rs".to_owned(),
        "crates/larch-cli/src/review_dispatch_panel_prompt.md".to_owned(),
    ];
    surfaces.extend(
        list("agents")
            .into_iter()
            .filter(|path| has_extension(path, "md") && is_file(path)),
    );
    let mut violations = Vec::new();
    let mut check = |path: &str, matches: &dyn Fn(&str) -> bool| {
        violations.extend(
            unannotated(&read(path), matches)
                .iter()
                .map(|line| format!("{path}:{line}")),
        );
    };
    for path in &surfaces {
        check(path, &unstable);
    }
    check(IMPLEMENT_SKILL, &|line| {
        line.contains("--prompt \"Review all code changes") && line.contains("$DIFF_FILE")
    });
    check("crates/larch-cli/src/rendering_commands.rs", &|line| {
        line.contains("Review all code changes") || line.contains("canonical file list")
    });
    assert_none(
        &violations,
        "changing prompt text without `intentionally non-stable:` in the 3 lines above",
    );
}

#[test]
fn an_annotation_covers_the_three_lines_below_it() {
    let source = "<!-- intentionally non-stable: id -->\na\nb\n$(date)\n$(date)\n$RANDOM_SEED $RANDOM\n";
    assert_eq!(unannotated(source, unstable), [5, 6]);
    assert!(!unstable("$RANDOM_SEED"));
}

#[test]
fn every_cited_skill_section_exists() {
    let source = read(SUBSKILL_INVOCATION);
    let span = regex(r"`([^`]+SKILL\.md[^`]+)`");
    let mut fenced = false;
    let mut citations = 0;
    let mut violations = Vec::new();
    for (index, line) in source.lines().enumerate() {
        if line.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        for found in span.captures_iter(line) {
            let Some((path, heading)) = found[1].split_once(" § ") else {
                continue;
            };
            citations += 1;
            // A path from the root would name a file of another checkout.
            let source = if Path::new(path).is_relative() && is_file(path) {
                read(path)
            } else {
                String::new()
            };
            let exists = source.lines().map(str::trim_end).any(|line| {
                line.strip_prefix("## ").or_else(|| line.strip_prefix("### ")) == Some(heading)
            });
            if !exists {
                violations.push(format!("line {}: {path} § {heading}", index + 1));
            }
        }
    }
    assert_none(&violations, SUBSKILL_INVOCATION);
    assert!(citations >= 10, "only {citations} citations found");
}

#[test]
fn shell_harnesses_start_no_python() {
    let probe = regex(r"(grep|assert_not_contains).*python3");
    let mut violations = Vec::new();
    let harnesses: Vec<_> = list("scripts")
        .into_iter()
        .chain(list_scripts_below("skills"))
        .filter(|path| is_harness(path) && kind(path).is_file())
        .collect();
    assert!(!harnesses.is_empty(), "no shell harness found");
    for path in harnesses {
        for (index, line) in read(&path).lines().enumerate() {
            if line.contains("python3")
                && !line.trim_start().starts_with('#')
                && !probe.is_match(line)
            {
                violations.push(format!("{path}:{}: {line}", index + 1));
            }
        }
    }
    assert_none(&violations, "a shell harness names python3");
}

/// Under `pipefail` a consumer that stops early, such as `head`, can end its
/// producer by SIGPIPE and so fail the script.
fn sigpipe_risk(line: &str) -> bool {
    let has = |pattern: &str| regex(pattern).is_match(line);
    if has(r"\|\|\s*true") {
        return false;
    }
    let head = has(r"\|\s*head(\s|$)")
        && !has(r"^\s*[#|]")
        && !has(r"^\s*(echo|printf)\s")
        && !has(r"\$\((echo|printf)\s")
        && !has("<<<")
        && !has(r"'[^']*\|\s*head");
    head || (has(r#"bash\s+-c\s+""#) && has(r#""\s*\|\s*grep\s+-[a-zA-Z]*q"#))
}

#[test]
fn shell_harnesses_are_safe_under_pipefail() {
    let pipefail = regex(r"(?m)^\s*(set\s+-[a-zA-Z]*o\s+pipefail|set\s+-[a-zA-Z]*eu?o)");
    let mut checked = 0;
    let mut violations = Vec::new();
    for path in &list("scripts") {
        if !is_harness(path) || !kind(path).is_file() {
            continue;
        }
        let source = read(path);
        if !pipefail.is_match(&source) {
            continue;
        }
        checked += 1;
        for (index, line) in source.lines().enumerate() {
            if sigpipe_risk(line) {
                violations.push(format!("{path}:{}: {line}", index + 1));
            }
        }
    }
    assert!(checked > 0, "no harness with pipefail found");
    assert_none(&violations, "a pipe that can end by SIGPIPE; use `grep -m N`");
}

#[test]
fn sigpipe_risks_are_told_from_safe_pipes() {
    for risk in [
        "first=$(grep x file | head -1)",
        r#"bash -c "run it" | grep -q done"#,
    ] {
        assert!(sigpipe_risk(risk), "{risk}");
    }
    for safe in [
        "first=$(grep x file | head -1 || true)",
        "# grep x file | head -1",
        "  | head -1",
        "printf '%s' \"$x\" | head -1",
        "y=$(echo \"$x\" | head -1)",
        "head -1 <<<\"$x\" | head -1",
        "awk '{ print | head }'",
        r#"bash -c "run it" | grep -q done || true"#,
    ] {
        assert!(!sigpipe_risk(safe), "{safe}");
    }
}
