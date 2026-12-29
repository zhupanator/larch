//! Whole steps of `/research` that its skill files used to spell out in shell.

use crate::child_credentials::{Needs, without_credentials};
use crate::{
    agent_commands::{run_external_agent_poll_interval, run_external_agent_sentinel_suffix},
    external_agent::{
        ExternalAgentLaunch, ExternalAgentRouting, cursor_preflight_verdict,
        run_external_agent_launch,
    },
    research_commands::{
        read_text_lossy, render_findings_batch, run_planner_core, write_text_atomic,
    },
    session_lifecycle_commands::remove_named_session_tmpdir,
    token_commands::report_lane,
    write_hook_commands::{WriteHookSkill, turn_off},
};
use clap::Args;
use larch_core::{
    ChildEnvironment, CodexModelRole, CommentPolicy, DuplicatePolicy, KvDocument, ModelTool,
    ParseOptions, VendorProgram, emit_kv, resolve_model_args,
};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, BufRead, IsTerminal},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const REPORT: &str = "research-report-final.md";
const VALIDATION_PREFIX: &str = "VALIDATION_";
const SUBQUESTIONS: &str = "subquestions.txt";
/// How long the Cursor validation lane may run.
const CURSOR_VALIDATION_SECONDS: u64 = 1800;
/// What each reviewer lane says about a finding in scope.
const IN_SCOPE_INSTRUCTION: &str =
    "What the concern is (inaccuracy, omission, or unsupported claim).
Suggested correction or addition.
Do NOT modify files.
";

/// Arguments of `research finish-report`.
#[derive(Args)]
pub struct FinishReportArguments {
    /// The research session's directory.
    #[arg(long, value_name = "DIR")]
    tmpdir: PathBuf,
    /// The branch the research read.
    #[arg(long)]
    branch: OsString,
    /// The commit the research read.
    #[arg(long)]
    commit: OsString,
}

/// Arguments of `research replace-report`.
#[derive(Args)]
pub struct ReplaceReportArguments {
    /// The research session's directory.
    #[arg(long, value_name = "DIR")]
    tmpdir: PathBuf,
}

/// Arguments of `research set-validation-status`.
#[derive(Args)]
pub struct SetValidationStatusArguments {
    /// The research session's directory.
    #[arg(long, value_name = "DIR")]
    tmpdir: PathBuf,
    /// The Cursor lane's status token.
    #[arg(long)]
    cursor_status: String,
    /// The Codex lane's status token.
    #[arg(long)]
    codex_status: String,
}

/// Arguments of `research compose-issue-body`.
#[derive(Args)]
pub struct ComposeIssueBodyArguments {
    /// The research session's directory.
    #[arg(long, value_name = "DIR")]
    tmpdir: PathBuf,
    /// The question the research answers.
    #[arg(long)]
    question: String,
    /// The branch the research read.
    #[arg(long)]
    branch: String,
    /// The commit the research read.
    #[arg(long)]
    commit: String,
}

/// Arguments of `research write-reviewer-inputs`.
#[derive(Args)]
pub struct WriteReviewerInputsArguments {
    /// The research session's directory.
    #[arg(long, value_name = "DIR")]
    tmpdir: PathBuf,
}

/// Arguments of `research review-subquestions`.
#[derive(Args)]
pub struct ReviewSubquestionsArguments {
    /// The research session's directory, removed when the operator aborts.
    #[arg(long, value_name = "DIR")]
    tmpdir: PathBuf,
    /// The Write hook's sentinel, removed when the operator aborts.
    #[arg(long, value_name = "PATH")]
    sentinel: PathBuf,
}

/// Arguments of `research run-cursor-validation`.
#[derive(Args)]
pub struct RunCursorValidationArguments {
    /// The research session's directory, which holds the rendered prompt.
    #[arg(long, value_name = "DIR")]
    tmpdir: PathBuf,
    /// The repository Cursor reads.
    #[arg(long, value_name = "DIR")]
    workspace: PathBuf,
}

fn finish(verb: &str, outcome: Result<(), String>) -> ExitCode {
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("research {verb}: {reason}");
            ExitCode::FAILURE
        }
    }
}

/// Append the citation check to the written report, render the findings batch
/// from it, and print it. A batch that can't be rendered is a warning, since an
/// issue without findings has none.
pub fn finish_report(arguments: &FinishReportArguments) -> ExitCode {
    let report = arguments.tmpdir.join(REPORT);
    let text = match splice_citations(&report, &arguments.tmpdir.join("citation-validation.md")) {
        Ok(text) => text,
        Err(reason) => return finish("finish-report", Err(reason)),
    };
    let batch = render_findings_batch(&[
        "--report".into(),
        report.into_os_string(),
        "--output".into(),
        arguments.tmpdir.join("research-findings-batch.md").into(),
        "--research-question-file".into(),
        arguments.tmpdir.join("research-question.txt").into(),
        "--branch".into(),
        arguments.branch.clone(),
        "--commit".into(),
        arguments.commit.clone(),
    ]);
    if batch != ExitCode::SUCCESS {
        println!(
            "**⚠ 3: report: render-findings-batch helper exited non-zero (likely empty findings: see warning above). Continuing.**"
        );
    }
    print!("{text}");
    ExitCode::SUCCESS
}

/// Append the sidecar after a blank line, once, and return the whole report.
fn splice_citations(report: &Path, sidecar: &Path) -> Result<String, String> {
    let failed = |path: &Path, error: io::Error| format!("{}: {error}", path.display());
    let mut text = read_text_lossy(report).map_err(|error| failed(report, error))?;
    if text.is_empty() {
        return Err(format!("{}: the report is empty", report.display()));
    }
    let citations = match read_text_lossy(sidecar) {
        Ok(citations) => citations,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(failed(sidecar, error)),
    };
    let section = format!("\n{citations}");
    if !citations.is_empty() && !text.ends_with(&section) {
        text.push_str(&section);
        write_text_atomic(report, &text).map_err(|error| failed(report, error))?;
    }
    Ok(text)
}

/// Replace `research-report.txt` with the revised report on standard input.
pub fn replace_report(arguments: &ReplaceReportArguments) -> ExitCode {
    finish(
        "replace-report",
        replace_report_with(&arguments.tmpdir, io::stdin().lock()),
    )
}

fn replace_report_with(tmpdir: &Path, mut body: impl io::Read) -> Result<(), String> {
    let mut text = String::new();
    let _read = body
        .read_to_string(&mut text)
        .map_err(|error| format!("standard input: {error}"))?;
    if text.trim().is_empty() {
        return Err("standard input has no report".to_owned());
    }
    let report = tmpdir.join("research-report.txt");
    if !tmpdir.is_dir() {
        return Err(format!("{}: no such directory", tmpdir.display()));
    }
    write_text_atomic(&report, &text).map_err(|error| format!("{}: {error}", report.display()))
}

/// Rewrite the `VALIDATION_*` rows of `lane-status.txt` and keep every other.
/// Why a lane fell back is vendor text, so it comes on standard input.
pub fn set_validation_status(arguments: &SetValidationStatusArguments) -> ExitCode {
    finish(
        "set-validation-status",
        replace_validation_rows(arguments, io::stdin().lock()),
    )
}

/// The Cursor and Codex reasons, from one row each. A reason may be empty.
fn lane_reasons(mut input: impl io::Read) -> Result<[String; 2], String> {
    let mut text = String::new();
    let _read = input
        .read_to_string(&mut text)
        .map_err(|error| format!("standard input: {error}"))?;
    let options = ParseOptions {
        comments: CommentPolicy::Keep,
        ..ParseOptions::environment()
    };
    let rows =
        KvDocument::parse(&text, options).map_err(|error| format!("standard input: {error}"))?;
    let mut rows = rows.select(DuplicatePolicy::Last);
    let mut reason = |key: &str| {
        rows.remove(key)
            .ok_or_else(|| format!("standard input has no {key}"))
    };
    let reasons = [reason("CURSOR_REASON")?, reason("CODEX_REASON")?];
    if let Some(key) = rows.keys().next() {
        return Err(format!("standard input has {key}, which is no reason"));
    }
    Ok(reasons)
}

fn replace_validation_rows(
    arguments: &SetValidationStatusArguments,
    reasons: impl io::Read,
) -> Result<(), String> {
    let [cursor_reason, codex_reason] = lane_reasons(reasons)?;
    let rows = [
        ("CODE_STATUS", "ok"),
        ("CODE_REASON", ""),
        ("CURSOR_STATUS", &arguments.cursor_status),
        ("CURSOR_REASON", &cursor_reason),
        ("CODEX_STATUS", &arguments.codex_status),
        ("CODEX_REASON", &codex_reason),
    ];
    for (name, value) in rows {
        if value.contains(['\n', '\r']) || name.ends_with("_STATUS") && value.trim().is_empty() {
            return Err(format!(
                "{VALIDATION_PREFIX}{name} is empty or holds a line break"
            ));
        }
    }
    let path = arguments.tmpdir.join("lane-status.txt");
    let failed = |error: io::Error| format!("{}: {error}", path.display());
    let old = fs::read_to_string(&path).map_err(failed)?;
    let kept = old
        .lines()
        .filter(|line| !line.starts_with(VALIDATION_PREFIX))
        .map(|line| format!("{line}\n"));
    let new = rows
        .iter()
        .map(|(name, value)| format!("{VALIDATION_PREFIX}{name}={value}\n"));
    write_text_atomic(&path, &kept.chain(new).collect::<String>()).map_err(failed)
}

/// Write the auto-filed issue's body: the question, the report and what the
/// lanes spent. Unreadable telemetry is said in the body and refuses nothing.
pub fn compose_issue_body(arguments: &ComposeIssueBodyArguments) -> ExitCode {
    finish("compose-issue-body", issue_body(arguments))
}

fn issue_body(arguments: &ComposeIssueBodyArguments) -> Result<(), String> {
    for (name, value) in [
        ("--question", &arguments.question),
        ("--branch", &arguments.branch),
        ("--commit", &arguments.commit),
    ] {
        if value.trim().is_empty() {
            return Err(format!("{name} is empty"));
        }
    }
    let path = arguments.tmpdir.join(REPORT);
    let report = read_text_lossy(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    if report.is_empty() {
        return Err(format!("{}: the report is empty", path.display()));
    }
    let spend = report_lane(&arguments.tmpdir)
        .unwrap_or_else(|_| "_(token telemetry unavailable)_".to_owned());
    let body = format!(
        "**Research question**: {}\n**Branch**: {}\n**Commit**: {}\n\n{report}\n{spend}\n",
        arguments.question, arguments.branch, arguments.commit
    );
    let path = arguments.tmpdir.join("research-issue-body.md");
    write_text_atomic(&path, &body).map_err(|error| format!("{}: {error}", path.display()))
}

/// Write the two prompt inputs that the external reviewers share: the research
/// question, from standard input, and the in-scope instruction.
pub fn write_reviewer_inputs(arguments: &WriteReviewerInputsArguments) -> ExitCode {
    finish(
        "write-reviewer-inputs",
        reviewer_inputs(&arguments.tmpdir, io::stdin().lock()),
    )
}

fn reviewer_inputs(tmpdir: &Path, mut question: impl io::Read) -> Result<(), String> {
    let mut text = String::new();
    let _read = question
        .read_to_string(&mut text)
        .map_err(|error| format!("standard input: {error}"))?;
    if text.trim().is_empty() {
        return Err("standard input has no research question".to_owned());
    }
    if !tmpdir.is_dir() {
        return Err(format!("{}: no such directory", tmpdir.display()));
    }
    for (name, text) in [
        ("research-question.txt", text.as_str()),
        ("research-in-scope-instruction.txt", IN_SCOPE_INSTRUCTION),
    ] {
        let path = tmpdir.join(name);
        write_text_atomic(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

/// What the operator decided about the planner's subquestions.
#[derive(Debug, Eq, PartialEq)]
enum SubquestionReview {
    Confirmed,
    Edited(usize),
    Aborted,
}

/// Show the planner's subquestions to an operator at a terminal, who may
/// proceed, edit or abort. Without a terminal they stand as they are.
pub fn review_subquestions(arguments: &ReviewSubquestionsArguments) -> ExitCode {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return ExitCode::SUCCESS;
    }
    let editor = env::var("EDITOR").unwrap_or_default();
    let review = ask_about_subquestions(&arguments.tmpdir, &editor, &mut stdin.lock());
    match review {
        Ok(SubquestionReview::Confirmed) => {
            println!("interactive-review: operator confirmed planner subquestions");
            ExitCode::SUCCESS
        }
        Ok(SubquestionReview::Edited(count)) => {
            println!("interactive-review: operator-edited subquestions accepted, {count} retained");
            emit_kv("RESEARCH_PLAN_N", &count.to_string());
            ExitCode::SUCCESS
        }
        Ok(SubquestionReview::Aborted) => {
            println!("**⚠ /research: aborted by operator at Step 1.1.c.**");
            end_session(arguments)
        }
        Err(reason) => {
            println!("**⚠ /research: {reason}. Aborting.**");
            let _ended = end_session(arguments);
            ExitCode::FAILURE
        }
    }
}

/// Turn the Write hook off and remove the session's directory. Each is tried
/// though the other fails.
fn end_session(arguments: &ReviewSubquestionsArguments) -> ExitCode {
    let off = turn_off(WriteHookSkill::Research.token(), &arguments.sentinel);
    let removed = remove_named_session_tmpdir(&arguments.tmpdir);
    finish("review-subquestions", off.and(removed))
}

fn ask_about_subquestions(
    tmpdir: &Path,
    editor: &str,
    input: &mut impl BufRead,
) -> Result<SubquestionReview, String> {
    let path = tmpdir.join(SUBQUESTIONS);
    let questions =
        read_text_lossy(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    println!("\n📋 Proposed subquestions:");
    for (index, question) in questions.lines().enumerate() {
        println!("{:>6}\t{question}", index + 1);
    }
    print!("\n[Enter] proceed  /  edit  /  abort: ");
    let _flushed = io::Write::flush(&mut io::stdout());
    let Some(choice) = read_line(input)? else {
        return Ok(SubquestionReview::Aborted);
    };
    match choice.to_lowercase().as_str() {
        "" => Ok(SubquestionReview::Confirmed),
        "abort" => Ok(SubquestionReview::Aborted),
        "edit" => edit_subquestions(tmpdir, &questions, editor, input),
        _ => Err(format!(
            "invalid choice '{choice}' (expected Enter, edit, or abort)"
        )),
    }
}

/// The next line without its end, or none at the end of the input.
fn read_line(input: &mut impl BufRead) -> Result<Option<String>, String> {
    let mut line = String::new();
    let read = input
        .read_line(&mut line)
        .map_err(|error| format!("standard input: {error}"))?;
    Ok((read > 0).then(|| line.trim_end_matches(['\n', '\r']).to_owned()))
}

/// Take the operator's own subquestions, from `$EDITOR` or typed here, under the
/// rules the planner's face.
fn edit_subquestions(
    tmpdir: &Path,
    questions: &str,
    editor: &str,
    input: &mut impl BufRead,
) -> Result<SubquestionReview, String> {
    let draft = tmpdir.join("subquestions-edit.txt");
    let failed = |error: io::Error| format!("{}: {error}", draft.display());
    let mut words = editor.split_whitespace();
    if let Some(program) = words.next() {
        write_text_atomic(&draft, questions).map_err(failed)?;
        let mut command = without_credentials(Command::new(program), Needs::Nothing); // lint-subprocess-via-runner: ok the operator's own editor needs this terminal, which the runner never hands to a child
        command.args(words).arg(&draft);
        let status = crate::commands::status(&mut command)
            .map_err(|error| format!("the editor {program} could not start: {error}"))?;
        if !status.success() {
            return Err(format!("the editor {program} failed: {status}"));
        }
    } else {
        println!("📝 Enter revised subquestions, one per line. Terminate with an empty line:");
        let mut typed = String::new();
        while let Some(line) = read_line(input)?.filter(|line| !line.is_empty()) {
            typed.push_str(&line);
            typed.push('\n');
        }
        write_text_atomic(&draft, &typed).map_err(failed)?;
    }
    let accepted = tmpdir.join(SUBQUESTIONS);
    match run_planner_core(&draft, &accepted) {
        ("success", _) => read_text_lossy(&accepted)
            .map(|text| SubquestionReview::Edited(text.lines().count()))
            .map_err(|error| format!("{}: {error}", accepted.display())),
        (reason, _) => Err(format!(
            "edited subquestions failed validation (REASON={reason})"
        )),
    }
}

/// Run the Cursor validation lane on its rendered prompt. The skill starts this
/// as a background job.
pub fn run_cursor_validation(arguments: &RunCursorValidationArguments) -> ExitCode {
    let launch = match cursor_validation_launch(arguments) {
        Ok(launch) => launch,
        Err(reason) => return finish("run-cursor-validation", Err(reason)),
    };
    // Advisory: the lane's own output and sentinel show an unusable login.
    let verdict = cursor_preflight_verdict("research run-cursor-validation");
    if !verdict.ok {
        eprintln!("{}", verdict.message);
    }
    match run_external_agent_launch(&launch) {
        Ok(outcome) => ExitCode::from(u8::try_from(outcome.exit_code).unwrap_or(1)),
        Err(reason) => finish("run-cursor-validation", Err(reason)),
    }
}

/// The lane's launch. Cursor takes its key from the environment, never from an
/// argument, and must open no window of the desktop app.
fn cursor_validation_launch(
    arguments: &RunCursorValidationArguments,
) -> Result<ExternalAgentLaunch, String> {
    let output = arguments.tmpdir.join("cursor-validation-output.txt");
    if !crate::valid_meta_path(output.as_os_str()) {
        return Err("--tmpdir contains unsupported characters".to_owned());
    }
    if !arguments.workspace.is_dir() {
        return Err(format!(
            "--workspace is not a directory: {}",
            arguments.workspace.display()
        ));
    }
    let path = arguments.tmpdir.join("cursor-prompt.txt");
    let prompt = read_text_lossy(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    if prompt.trim().is_empty() {
        return Err(format!("{}: the prompt is empty", path.display()));
    }
    let model = resolve_model_args(
        ModelTool::Cursor,
        false,
        "",
        CodexModelRole::Default,
        &env::vars().collect(),
    )
    .map_err(|error| error.to_string())?;
    let mut command = ["cursor", "agent", "-p", "--force", "--trust"]
        .map(str::to_owned)
        .to_vec();
    command.extend(model.argv().iter().cloned());
    command.extend([
        "--workspace".to_owned(),
        arguments.workspace.display().to_string(),
        format!(" /max-mode on. Prompt: {}", prompt.trim_end_matches('\n')),
    ]);
    Ok(ExternalAgentLaunch {
        tool: "cursor".to_owned(),
        output: output.display().to_string(),
        timeout_seconds: CURSOR_VALIDATION_SECONDS,
        command,
        program: VendorProgram::Cursor,
        routing: ExternalAgentRouting::CaptureCombined,
        stderr_sink: None,
        working_directory: None,
        environment: vec![(ChildEnvironment::NoOpenBrowser, "1".into())],
        sentinel_suffix: run_external_agent_sentinel_suffix()?,
        poll_interval: run_external_agent_poll_interval()?,
        stdin: None,
        stall_watch: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(tmpdir: &Path, cursor: &str) -> SetValidationStatusArguments {
        SetValidationStatusArguments {
            tmpdir: tmpdir.to_path_buf(),
            cursor_status: cursor.to_owned(),
            codex_status: "ok".to_owned(),
        }
    }

    #[test]
    fn only_the_validation_rows_are_replaced() {
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("lane-status.txt");
        let none = "CURSOR_REASON=\nCODEX_REASON=\n";
        let replace = |cursor: &str, reasons: &str| {
            replace_validation_rows(&status(root.path(), cursor), reasons.as_bytes())
        };
        assert!(replace("ok", none).is_err(), "no lane-status.txt");
        fs::write(
            &path,
            "RESEARCH_ARCH_STATUS=ok\nVALIDATION_CURSOR_STATUS=ok\n",
        )
        .expect("rows");
        let reasons = "CURSOR_REASON=can't $(x) `y`=1\nCODEX_REASON=--no such flag\n";
        for _ in 0..2 {
            replace("fallback_runtime_failed", reasons).expect("replaced");
        }
        let kept = fs::read_to_string(&path).expect("rows");
        assert_eq!(
            kept,
            "RESEARCH_ARCH_STATUS=ok\nVALIDATION_CODE_STATUS=ok\nVALIDATION_CODE_REASON=\n\
             VALIDATION_CURSOR_STATUS=fallback_runtime_failed\nVALIDATION_CURSOR_REASON=can't $(x) `y`=1\n\
             VALIDATION_CODEX_STATUS=ok\nVALIDATION_CODEX_REASON=--no such flag\n"
        );
        assert!(replace("", none).is_err(), "no status");
        for wrong in [
            "",
            "CURSOR_REASON=\n",
            "CODEX_REASON=\n",
            "CURSOR_REASON=a\nCODEX_REASON=\nCURSOR_REASON=b\n",
            "CURSOR_REASON=a\nB=c\nCODEX_REASON=\n",
            "CURSOR_REASON=a\rb\nCODEX_REASON=\n",
        ] {
            assert!(replace("ok", wrong).is_err(), "{wrong}");
        }
        assert_eq!(fs::read_to_string(&path).expect("rows"), kept);
    }

    #[test]
    fn the_citation_check_is_appended_once() {
        let root = tempfile::tempdir().expect("root");
        let (report, sidecar) = (root.path().join(REPORT), root.path().join("c.md"));
        assert!(splice_citations(&report, &sidecar).is_err(), "no report");
        fs::write(&report, "").expect("report");
        assert!(splice_citations(&report, &sidecar).is_err(), "empty report");
        fs::write(&report, "# R\n").expect("report");
        assert_eq!(splice_citations(&report, &sidecar).as_deref(), Ok("# R\n"));
        fs::write(&sidecar, "## Citation Validation\n").expect("sidecar");
        for _ in 0..2 {
            let whole = "# R\n\n## Citation Validation\n";
            assert_eq!(splice_citations(&report, &sidecar).as_deref(), Ok(whole));
            assert_eq!(fs::read_to_string(&report).expect("report"), whole);
        }
    }

    #[test]
    fn an_empty_revision_never_replaces_the_report() {
        let root = tempfile::tempdir().expect("root");
        let report = root.path().join("research-report.txt");
        fs::write(&report, "old\n").expect("report");
        assert!(replace_report_with(root.path(), &b" \n"[..]).is_err());
        assert!(replace_report_with(&root.path().join("gone"), &b"new\n"[..]).is_err());
        assert_eq!(fs::read_to_string(&report).expect("report"), "old\n");
        replace_report_with(root.path(), &b"new\n"[..]).expect("replaced");
        assert_eq!(fs::read_to_string(&report).expect("report"), "new\n");
    }

    #[test]
    fn the_issue_body_holds_the_question_the_report_and_the_spend() {
        let root = tempfile::tempdir_in("/tmp").expect("root");
        let mut arguments = ComposeIssueBodyArguments {
            tmpdir: root.path().to_path_buf(),
            question: "Why $(x)?".to_owned(),
            branch: "main".to_owned(),
            commit: "abc".to_owned(),
        };
        assert!(issue_body(&arguments).is_err(), "no report");
        fs::write(root.path().join(REPORT), "").expect("report");
        assert!(issue_body(&arguments).is_err(), "empty report");
        fs::write(root.path().join(REPORT), "# R\n").expect("report");
        issue_body(&arguments).expect("body");
        let body = fs::read_to_string(root.path().join("research-issue-body.md")).expect("body");
        let head = "**Research question**: Why $(x)?\n**Branch**: main\n**Commit**: abc\n\n# R\n\n";
        assert!(body.starts_with(head), "{body}");
        assert!(body.len() > head.len() + 1, "{body}");
        arguments.commit = String::new();
        assert!(issue_body(&arguments).is_err(), "no commit");
    }

    #[test]
    fn the_reviewer_inputs_need_a_question() {
        let root = tempfile::tempdir().expect("root");
        assert!(reviewer_inputs(root.path(), &b"\n"[..]).is_err());
        assert!(reviewer_inputs(&root.path().join("gone"), &b"Q?\n"[..]).is_err());
        reviewer_inputs(root.path(), &b"Q $x?\n"[..]).expect("written");
        let read = |name| fs::read_to_string(root.path().join(name)).expect("input");
        assert_eq!(read("research-question.txt"), "Q $x?\n");
        assert_eq!(
            read("research-in-scope-instruction.txt"),
            IN_SCOPE_INSTRUCTION
        );
    }

    #[test]
    fn an_operator_confirms_edits_or_aborts() {
        let root = tempfile::tempdir().expect("root");
        let ask = |editor: &str, typed: &str| {
            let draft = root.path().join("subquestions-edit.txt");
            let editors = |command: &Command| {
                let words = crate::commands::words(command);
                match words[0].as_str() {
                    "true" => crate::commands::printed(0, ""),
                    "false" => crate::commands::printed(1, ""),
                    "/larch/no-editor" => Err(io::ErrorKind::NotFound.into()),
                    _ => panic!("no answer for {words:?}"),
                }
            };
            let (reviewed, asked) = crate::commands::answering(editors, || {
                ask_about_subquestions(root.path(), editor, &mut typed.as_bytes())
            });
            if editor.is_empty() {
                assert!(asked.is_empty(), "{asked:?}");
            } else {
                assert_eq!(asked, [[editor, draft.to_str().expect("text")]]);
            }
            reviewed
        };
        let path = root.path().join(SUBQUESTIONS);
        assert!(ask("", "\n").is_err(), "no subquestions");
        fs::write(&path, "A?\nB?\n").expect("subquestions");
        assert_eq!(ask("", "\n"), Ok(SubquestionReview::Confirmed));
        assert_eq!(ask("", "ABORT\n"), Ok(SubquestionReview::Aborted));
        assert_eq!(ask("", ""), Ok(SubquestionReview::Aborted));
        assert!(ask("", "maybe\n").is_err());
        assert_eq!(
            ask("", "edit\nOnly one?\n\n"),
            Err("edited subquestions failed validation (REASON=count_below_minimum)".to_owned())
        );
        assert!(ask("false", "edit\n").is_err(), "failed editor");
        assert!(ask("/larch/no-editor", "edit\n").is_err(), "no editor");
        assert_eq!(fs::read_to_string(&path).expect("kept"), "A?\nB?\n");
        assert_eq!(ask("true", "edit\n"), Ok(SubquestionReview::Edited(2)));
        assert_eq!(
            ask("", "edit\nC?\nD?\nE?\n\nF?\n"),
            Ok(SubquestionReview::Edited(3))
        );
        assert_eq!(fs::read_to_string(&path).expect("edited"), "C?\nD?\nE?\n");
    }

    #[test]
    fn the_cursor_lane_reads_its_prompt_and_opens_no_window() {
        let root = tempfile::tempdir().expect("root");
        let mut arguments = RunCursorValidationArguments {
            tmpdir: root.path().to_path_buf(),
            workspace: root.path().to_path_buf(),
        };
        assert!(cursor_validation_launch(&arguments).is_err(), "no prompt");
        fs::write(root.path().join("cursor-prompt.txt"), "").expect("prompt");
        assert!(cursor_validation_launch(&arguments).is_err(), "empty");
        fs::write(root.path().join("cursor-prompt.txt"), "Review $x\n").expect("prompt");
        let launch = cursor_validation_launch(&arguments).expect("launch");
        assert_eq!(
            launch.command[..5],
            ["cursor", "agent", "-p", "--force", "--trust"]
        );
        assert_eq!(
            launch.command.last().map(String::as_str),
            Some(" /max-mode on. Prompt: Review $x")
        );
        assert_eq!(launch.environment[0].0, ChildEnvironment::NoOpenBrowser);
        arguments.workspace = root.path().join("gone");
        assert!(cursor_validation_launch(&arguments).is_err(), "workspace");
    }
}
