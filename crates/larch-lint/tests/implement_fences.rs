//! The Bash fences of `/implement` are thin calls of one script each, and its
//! Step 8 branches keep their order.

use super::prompt_text::{IMPLEMENT_SKILL, assert_none, read, regex};

const LAUNCHER: &str = r#""$HOME/.cache/larch/sessions/implement-run-$PPID.sh" "#;
/// Fences that run before the launcher exists, and those that go through it.
const EXPECTED_BEFORE_LAUNCHER: usize = 3;
const EXPECTED_LAUNCHER: usize = 32;
const BEST_EFFORT_TIMING: &str = r#""$HOME/.cache/larch/sessions/implement-run-$PPID.sh" scripts/larch.sh timing telemetry-mark --implement-tmpdir "$IMPLEMENT_TMPDIR" --label "Step 5 — code review" || true"#;
const TELEMETRY_MARK: &str = "scripts/larch.sh timing telemetry-mark";
const PRE_FIX_REBASE: &str = r#"ship pre-fix-rebase --implement-tmpdir "$IMPLEMENT_TMPDIR""#;
const NORMALIZE: &str = r#"scripts/larch.sh ship normalize-assessment-handoff --implement-tmpdir "$IMPLEMENT_TMPDIR""#;

struct Fence<'a> {
    /// The one-based line of the opening marker.
    line: usize,
    body: Vec<&'a str>,
    /// Only blank lines are between this fence and the one before it.
    after_blanks: bool,
}

fn fences(source: &str) -> Vec<Fence<'_>> {
    let mut fences: Vec<Fence<'_>> = Vec::new();
    let mut open = false;
    let mut only_blank = false;
    for (index, line) in source.lines().enumerate() {
        let text = line.trim_start();
        if open {
            if text == "```" {
                open = false;
                only_blank = true;
            } else if let Some(fence) = fences.last_mut() {
                fence.body.push(line);
            }
        } else if text.starts_with("```bash") {
            fences.push(Fence {
                line: index + 1,
                body: Vec::new(),
                after_blanks: only_blank,
            });
            open = true;
        } else if !text.is_empty() {
            only_blank = false;
        }
    }
    fences
}

/// Join continued lines and drop comments and blank lines.
fn logical_commands(body: &[&str]) -> Vec<String> {
    let mut commands = Vec::new();
    let mut parts: Vec<&str> = Vec::new();
    for line in body.iter().map(|line| line.trim()) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(start) = line.strip_suffix('\\') {
            parts.push(start.trim());
        } else {
            parts.push(line);
            commands.push(parts.join(" "));
            parts.clear();
        }
    }
    if !parts.is_empty() {
        commands.push(parts.join(" "));
    }
    commands
}

fn has_control_logic(command: &str) -> bool {
    regex(r"(^|[ \t;])(\|\||&&|;|(if|while|until|case)[ \t])").is_match(command)
}

/// Return what is wrong with a fence that runs before the launcher exists, or
/// nothing for any other fence.
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "the text is a shell expansion"
)]
fn before_launcher_problems(commands: &[String]) -> Option<Vec<String>> {
    let command = commands.join(" ");
    let start = if command.contains("red-main enter") {
        r#"LARCH_CLAUDE_PID="$PPID" "${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" red-main enter --skill implement"#
    } else if command.contains("larch.sh") && command.contains("implement preflight") {
        r#""${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" implement preflight "#
    } else if command.contains("skills/implement/scripts/step-0-bootstrap.sh")
        && command.contains("--mode initial")
    {
        r#"LARCH_CLAUDE_PID="$PPID" "${CLAUDE_PLUGIN_ROOT}/skills/implement/scripts/step-0-bootstrap.sh" --mode initial "#
    } else {
        return None;
    };
    let mut problems = Vec::new();
    if commands.len() != 1 {
        problems.push(format!("holds {} commands, not one", commands.len()));
    }
    if has_control_logic(&command) {
        problems.push("holds shell control logic".to_owned());
    }
    if !command.starts_with(start) {
        problems.push(format!("must start with {start}"));
    }
    if command.contains("implement preflight") {
        if command.matches("larch.sh").count() != 1 {
            problems.push("must call scripts/larch.sh once".to_owned());
        }
        for argument in [
            r#"--issue "$TARGET_ISSUE_NUMBER""#,
            r#"--preflight-tmpdir "$PREFLIGHT_TMPDIR""#,
            r#"--repo "${UPSTREAM_REPO:-}""#,
            r#"--force-requested "${force_requested:-false}""#,
        ] {
            if !command.contains(argument) {
                problems.push(format!("lacks {argument}"));
            }
        }
    }
    Some(problems)
}

fn launcher_problems(body: &[&str]) -> Vec<String> {
    let lines: Vec<_> = body
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect();
    let [line] = lines[..] else {
        return vec![format!("holds {} lines, not one", lines.len())];
    };
    let Some(call) = line.strip_prefix(LAUNCHER) else {
        return vec![format!("must start with {LAUNCHER}")];
    };
    let mut problems = Vec::new();
    if line.ends_with('\\') {
        problems.push("continues its line".to_owned());
    }
    let target = call.split_whitespace().next().unwrap_or_default();
    if !regex(r"^[A-Za-z0-9_][A-Za-z0-9_./-]*\.sh$").is_match(target) || target.contains("..") {
        problems.push(format!("target is no .sh path below the repository: {target}"));
    }
    if has_control_logic(line) {
        problems.push("holds shell control logic".to_owned());
    }
    if regex(r"/(token|timing)-(ledger|report)\.sh([^a-zA-Z0-9_]|$)").is_match(line) {
        problems.push("only writes telemetry".to_owned());
    }
    problems
}

/// Return the problems of all fences, and how many run before the launcher
/// exists and through it.
fn fence_problems(source: &str) -> (Vec<String>, usize, usize) {
    let mut problems = Vec::new();
    let (mut before, mut through) = (0, 0);
    for fence in fences(source) {
        let body = fence.body.join("\n");
        let mut found = Vec::new();
        if fence.after_blanks {
            found.push("only blank lines are between it and the fence before".to_owned());
        }
        for (forbidden, applies) in [
            ("8-pre-ship", !body.contains("step-8-ship.sh")),
            ("ship seed-initial-state", true),
            ("session read-key", true),
            ("scripts/larch.sh timing report", true),
            (TELEMETRY_MARK, true),
            ("plan-block read", body.contains("larch.sh")),
            ("gh issue view", true),
        ] {
            if applies && body.contains(forbidden) {
                found.push(format!("must not call `{forbidden}`"));
            }
        }
        if let Some(more) = before_launcher_problems(&logical_commands(&fence.body)) {
            before += 1;
            found.extend(more);
        } else {
            through += 1;
            found.extend(launcher_problems(&fence.body));
        }
        problems.extend(
            found
                .iter()
                .map(|problem| format!("fence at line {}: {problem}", fence.line)),
        );
    }
    (problems, before, through)
}

#[test]
fn every_fence_of_implement_is_one_script_call() {
    let (problems, before, through) = fence_problems(&read(IMPLEMENT_SKILL));
    assert_none(&problems, IMPLEMENT_SKILL);
    assert_eq!(
        (before, through),
        (EXPECTED_BEFORE_LAUNCHER, EXPECTED_LAUNCHER),
        "fences before the launcher and through it"
    );
}

#[test]
fn the_resume_fence_is_one_exact_line() {
    let source = read("skills/implement/references/bootstrap-recovery.md");
    let bodies: Vec<_> = fences(&source)
        .into_iter()
        .map(|fence| fence.body)
        .collect();
    assert_eq!(
        bodies,
        [[
            r#"LARCH_CLAUDE_PID="$PPID" "$IMPLEMENT_TMPDIR/larch-run.sh" skills/implement/scripts/step-0-bootstrap.sh --mode resume"#
        ]]
    );
}

#[test]
fn a_bad_fence_is_found() {
    let fence = |body: &str| fence_problems(&format!("text\n```bash\n{body}\n```\n")).0;
    let call = format!("{LAUNCHER}scripts/larch.sh bgjob wait");
    assert_eq!(fence(&call), [] as [&str; 0]);
    for (body, problem) in [
        (format!("{call}\n{call}"), "holds 2 lines"),
        (format!("# why\n{call}"), "holds 2 lines"),
        (format!("{call} \\"), "continues its line"),
        ("scripts/larch.sh bgjob wait".to_owned(), "must start with"),
        (format!("{LAUNCHER}/tmp/x.sh"), "no .sh path"),
        (format!("{LAUNCHER}scripts/../x.sh"), "no .sh path"),
        (format!("{LAUNCHER}scripts/x.py"), "no .sh path"),
        (format!("{call} || true"), "control logic"),
        (format!("{call} && if x"), "control logic"),
        (format!("{LAUNCHER}scripts/timing-ledger.sh a"), "telemetry"),
        (format!("{LAUNCHER}scripts/larch.sh session read-key"), "must not call"),
        (format!("{LAUNCHER}scripts/larch.sh plan-block read"), "must not call"),
        (format!("{LAUNCHER}scripts/larch.sh timing report"), "must not call"),
        (format!("{LAUNCHER}{TELEMETRY_MARK} --label x"), "must not call"),
        (BEST_EFFORT_TIMING.to_owned(), "must not call"),
        (format!("{LAUNCHER}scripts/x.sh 8-pre-ship"), "must not call"),
        (
            r#""${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" implement preflight --issue 1"#.to_owned(),
            "lacks --issue",
        ),
        (
            r#""${CLAUDE_PLUGIN_ROOT}/skills/implement/scripts/step-0-bootstrap.sh" --mode initial x"#.to_owned(),
            "must start with LARCH_CLAUDE_PID",
        ),
    ] {
        let found = fence(&body);
        assert!(
            found.iter().any(|found| found.contains(problem)),
            "{body}: {found:?}"
        );
    }
    let two = format!("```bash\n{call}\n```\n\n```bash\n{call}\n```\n");
    assert!(fence_problems(&two).0[0].contains("only blank lines"));
}

/// Return the text of a list branch, up to the branch after it.
fn branch<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let after = source.split_once(start).unwrap_or_else(|| panic!("{start}")).1;
    after.split_once(end).unwrap_or_else(|| panic!("{end}")).0
}

fn assert_ordered(text: &str, needles: &[&str]) {
    let positions: Vec<_> = needles
        .iter()
        .map(|needle| text.find(needle).unwrap_or_else(|| panic!("lacks {needle}")))
        .collect();
    assert!(positions.is_sorted(), "{needles:?} at {positions:?}");
}

#[test]
fn step_8_branches_keep_their_order() {
    let source = read(IMPLEMENT_SKILL);
    assert_ordered(
        branch(&source, "- **`reship`**:", "- **`oos-pipeline`**:"),
        &[
            PRE_FIX_REBASE,
            "`NEXT_ACTION=continue` proceeds to the Step 8 bgjob `step-8-ship.sh` relaunch",
        ],
    );
    assert_ordered(
        branch(&source, "- **`ci-fix`**:", "- **`conflict-fix`**"),
        &[PRE_FIX_REBASE, "`larch:ci-fixer`"],
    );
    let assessments = branch(
        &source,
        "- **`assessments`**, **`invariants-assessment`**, or **`guidelines-assessment`**:",
        "- **`reship`**:",
    );
    assert_ordered(
        assessments,
        &[
            NORMALIZE,
            "scripts/larch.sh architectural-assessment materialize",
            "`larch:arch-assessor`",
            "scripts/larch.sh architectural-assessment submit",
            "return to the Step 8 ship launcher above exactly once",
        ],
    );
    assert_eq!(assessments.matches(NORMALIZE).count(), 1);
    assert!(assessments.contains(
        "For clean state, use the canonical one-sentence note with no G-* or I-* identifier."
    ));
    for retired in [
        "scripts/larch.sh bgjob wait --step implement-step8-assessment",
        "step-architectural-invariants-write-compose.sh",
        "step-architectural-guidelines-write-compose.sh",
        "architectural-invariant-assessment-draft.md",
        "architectural-guideline-assessment-draft.md",
    ] {
        assert!(!assessments.contains(retired), "{retired}");
    }
}
