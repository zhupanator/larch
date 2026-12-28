//! Whole steps of `/research` that its skill files used to spell out in shell.

use crate::research_commands::{read_text_lossy, render_findings_batch, write_text_atomic};
use clap::Args;
use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

const REPORT: &str = "research-report-final.md";
const VALIDATION_PREFIX: &str = "VALIDATION_";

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
    /// Why the Cursor lane fell back, empty for none.
    #[arg(long, default_value = "")]
    cursor_reason: String,
    /// The Codex lane's status token.
    #[arg(long)]
    codex_status: String,
    /// Why the Codex lane fell back, empty for none.
    #[arg(long, default_value = "")]
    codex_reason: String,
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
pub fn set_validation_status(arguments: &SetValidationStatusArguments) -> ExitCode {
    finish("set-validation-status", replace_validation_rows(arguments))
}

fn replace_validation_rows(arguments: &SetValidationStatusArguments) -> Result<(), String> {
    let rows = [
        ("CODE_STATUS", "ok"),
        ("CODE_REASON", ""),
        ("CURSOR_STATUS", &arguments.cursor_status),
        ("CURSOR_REASON", &arguments.cursor_reason),
        ("CODEX_STATUS", &arguments.codex_status),
        ("CODEX_REASON", &arguments.codex_reason),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn status(tmpdir: &Path, cursor: &str, reason: &str) -> SetValidationStatusArguments {
        SetValidationStatusArguments {
            tmpdir: tmpdir.to_path_buf(),
            cursor_status: cursor.to_owned(),
            cursor_reason: reason.to_owned(),
            codex_status: "ok".to_owned(),
            codex_reason: String::new(),
        }
    }

    #[test]
    fn only_the_validation_rows_are_replaced() {
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("lane-status.txt");
        assert!(replace_validation_rows(&status(root.path(), "ok", "")).is_err());
        fs::write(
            &path,
            "RESEARCH_ARCH_STATUS=ok\nVALIDATION_CURSOR_STATUS=ok\n",
        )
        .expect("rows");
        let args = status(root.path(), "fallback_runtime_failed", "$(x) `y`");
        replace_validation_rows(&args).expect("replaced");
        replace_validation_rows(&args).expect("replaced again");
        assert_eq!(
            fs::read_to_string(&path).expect("rows"),
            "RESEARCH_ARCH_STATUS=ok\nVALIDATION_CODE_STATUS=ok\nVALIDATION_CODE_REASON=\n\
             VALIDATION_CURSOR_STATUS=fallback_runtime_failed\nVALIDATION_CURSOR_REASON=$(x) `y`\n\
             VALIDATION_CODEX_STATUS=ok\nVALIDATION_CODEX_REASON=\n"
        );
        assert!(replace_validation_rows(&status(root.path(), "", "")).is_err());
        assert!(replace_validation_rows(&status(root.path(), "ok", "a\nB=c")).is_err());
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
}
