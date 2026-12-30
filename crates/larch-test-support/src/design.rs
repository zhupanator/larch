//! Offline design-domain fixtures and stdout snapshots.
//!
//! Session fixtures own all state below a private temporary root and never
//! change process-global environment or working directory.

use std::{
    io,
    path::{Path, PathBuf},
};

use crate::{
    BoundedBytes, TestWorkspace,
    filesystem::validate_relative,
    snapshot_util::{path_bytes, redact_matching_lines, replace_all},
};

const DESIGN_STDOUT_SNAPSHOT_SCHEMA: u32 = 1;
const STDOUT_FIELD_LIMIT: usize = 256;
const DEFAULT_PPID: u32 = 4242;
const DEFAULT_ISSUE: u64 = 7680;
const DEFAULT_RUN_ID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const DEFAULT_REPOSITORY: &str = "character-ai/larch";

const SENSITIVE_LINE_NEEDLES: [&[u8]; 10] = [
    b"authorization",
    b"bearer ",
    b"password",
    b"credential",
    b"api_key",
    b"api-key",
    b"access_token",
    b"secret-token",
    b"token=",
    b"\"token\":",
];

const GITHUB_TOKEN_PREFIXES: [&[u8]; 6] =
    [b"ghp_", b"gho_", b"ghs_", b"ghu_", b"ghr_", b"github_pat_"];

/// Named design-session shape used by design-domain parity tests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesignFixture {
    Absent,
    Partial,
    Conflicting,
    Committed,
}

impl DesignFixture {
    /// Return the semantic state represented by this fixture.
    #[must_use]
    pub const fn state(self) -> DesignSessionState {
        match self {
            Self::Absent => DesignSessionState::Absent,
            Self::Partial => DesignSessionState::Partial,
            Self::Conflicting => DesignSessionState::Conflicting,
            Self::Committed => DesignSessionState::Committed,
        }
    }
}

/// Coarse semantic completeness of a design session fixture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DesignSessionState {
    Absent,
    Partial,
    Conflicting,
    Committed,
}

impl DesignSessionState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Partial => "partial",
            Self::Conflicting => "conflicting",
            Self::Committed => "committed",
        }
    }
}

/// Builder for one isolated design session under an owned temporary root.
#[derive(Clone, Debug)]
pub struct DesignSessionBuilder {
    fixture: DesignFixture,
    ppid: u32,
    issue_number: u64,
    repository_slug: String,
    run_id: String,
}

impl DesignSessionBuilder {
    #[must_use]
    pub fn new(fixture: DesignFixture) -> Self {
        Self {
            fixture,
            ppid: DEFAULT_PPID,
            issue_number: DEFAULT_ISSUE,
            repository_slug: DEFAULT_REPOSITORY.to_owned(),
            run_id: DEFAULT_RUN_ID.to_owned(),
        }
    }

    #[must_use]
    pub const fn ppid(mut self, ppid: u32) -> Self {
        self.ppid = ppid;
        self
    }

    #[must_use]
    pub const fn issue_number(mut self, issue_number: u64) -> Self {
        self.issue_number = issue_number;
        self
    }

    #[must_use]
    pub fn repository_slug(mut self, repository_slug: impl Into<String>) -> Self {
        self.repository_slug = repository_slug.into();
        self
    }

    #[must_use]
    pub fn run_id(mut self, run_id: impl Into<String>) -> Self {
        self.run_id = run_id.into();
        self
    }

    /// Build the fixture without changing the process environment or cwd.
    ///
    /// # Errors
    /// Returns private-workspace setup failures.
    pub fn build(self) -> io::Result<DesignSession> {
        let Self {
            fixture,
            ppid,
            issue_number,
            repository_slug,
            run_id,
        } = self;
        let workspace = TestWorkspace::new()?;
        let session = DesignSession {
            workspace,
            state: fixture.state(),
            ppid,
            issue_number,
            repository_slug,
            run_id,
        };
        session.materialize(fixture)?;
        Ok(session)
    }
}

/// An owned, isolated design session with issue wire, env, and run-log files.
#[derive(Debug)]
pub struct DesignSession {
    workspace: TestWorkspace,
    state: DesignSessionState,
    ppid: u32,
    issue_number: u64,
    repository_slug: String,
    run_id: String,
}

impl DesignSession {
    #[must_use]
    pub fn builder(fixture: DesignFixture) -> DesignSessionBuilder {
        DesignSessionBuilder::new(fixture)
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        self.workspace.root()
    }

    #[must_use]
    pub const fn state(&self) -> DesignSessionState {
        self.state
    }

    #[must_use]
    pub const fn ppid(&self) -> u32 {
        self.ppid
    }

    #[must_use]
    pub const fn issue_number(&self) -> u64 {
        self.issue_number
    }

    #[must_use]
    pub fn repository_slug(&self) -> &str {
        &self.repository_slug
    }

    #[must_use]
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Absolute path to the design temporary directory when present.
    #[must_use]
    pub fn design_tmpdir(&self) -> PathBuf {
        self.root().join("design-tmpdir")
    }

    /// Absolute path to the PID-keyed current design env file when present.
    #[must_use]
    pub fn current_design_env_path(&self) -> PathBuf {
        self.root().join(format!(
            "cache/larch/sessions/current-design-env-{}.sh",
            self.ppid
        ))
    }

    /// Absolute path to the issue body fixture when present.
    #[must_use]
    pub fn issue_body_path(&self) -> PathBuf {
        self.root().join("issue/body.md")
    }

    /// Absolute path to the design run-log staging tree when present.
    #[must_use]
    pub fn run_log_staging_path(&self) -> PathBuf {
        self.root()
            .join("larch-logs")
            .join("design")
            .join(&self.run_id)
    }

    fn materialize(&self, fixture: DesignFixture) -> io::Result<()> {
        match fixture {
            DesignFixture::Absent => Ok(()),
            DesignFixture::Partial => self.materialize_partial(),
            DesignFixture::Conflicting => self.materialize_conflicting(),
            DesignFixture::Committed => self.materialize_committed(),
        }
    }

    fn materialize_partial(&self) -> io::Result<()> {
        self.write_issue_body(
            "<!-- larch:plan:start -->\n\
             ### NEW: Partial plan heading\n\
             interrupted before end marker\n",
        )?;
        self.write_plan_document(
            "plan.txt",
            "### NEW: Partial plan heading\n\
             interrupted before end marker\n",
        )?;
        self.write_step_result_env(
            "step-2b.result.env",
            "STEP_STATUS=partial\n\
             PLAN_PATH=<DESIGN_TMPDIR>/plan.txt\n",
        )?;
        self.write_design_env(false)?;
        self.write_run_log_staging(
            "manifest.json",
            "{\n  \"schema\": 1,\n  \"skill\": \"design\",\n  \"status\": \"partial\"\n}\n",
        )?;
        Ok(())
    }

    fn materialize_conflicting(&self) -> io::Result<()> {
        self.write_issue_body(
            "## Conflicting design fixture\n\
             <!-- larch:plan:start -->\n\
             ### NEW: First plan\n\
             <!-- larch:plan:end -->\n\
             <!-- larch:plan:start -->\n\
             ### NEW: Second plan\n\
             <!-- larch:plan:end -->\n\
             <!-- larch:design-pause:start -->\n\
             ISSUE_NUMBER=<ISSUE>\n\
             REPO=<REPOSITORY>\n\
             RUN_ID=<RUN_ID>\n\
             STEP=step-3\n\
             SESSION_ID=<RUN_ID>\n\
             BRAINSTORM_DONE=true\n\
             BODY_HASH=deadbeef\n\
             PAUSED_AT=2026-08-01T00:00:00Z\n\
             <!-- larch:design-pause:end -->\n",
        )?;
        self.write_plan_document(
            "plan.txt",
            "### NEW: First plan\n\
             ### NEW: Second plan\n",
        )?;
        self.write_plan_document(
            "plan-grammar.md",
            "### NEW: First plan\n\
             ### UPDATED: Conflicting update\n\
             ### REWRITTEN: Conflicting rewrite\n\
             ### MAY_UPDATE: Optional cleanup\n\
             diff_lines: 12\n",
        )?;
        self.write_step_result_env(
            "step-3.result.env",
            "STEP_STATUS=conflict\n\
             CLARIFY_STATE=ambiguous\n\
             AUTH=Bearer ghp_fixturecredential\n",
        )?;
        self.write_step_result_env(
            "step-5b.result.env",
            "STEP_STATUS=conflict\n\
             ANNOTATION_STATUS=duplicate\n",
        )?;
        self.workspace.create_dir("design-tmpdir/.completed")?;
        self.workspace
            .write("design-tmpdir/.completed/step-3", b"completed\n")?;
        self.write_design_env(true)?;
        self.write_run_log_staging(
            "manifest.json",
            "{\n  \"schema\": 1,\n  \"skill\": \"design\",\n  \"status\": \"conflict\"\n}\n",
        )?;
        self.write_run_log_staging(
            "events.jsonl",
            "{\"event\":\"pause\",\"token\":\"ghp_fixturecredential\"}\n\
             {\"event\":\"clarify\",\"state\":\"ambiguous\"}\n",
        )?;
        Ok(())
    }

    fn materialize_committed(&self) -> io::Result<()> {
        self.write_issue_body(
            "## Committed design fixture\n\
             Repository: <REPOSITORY>\n\
             <!-- larch:plan:start -->\n\
             ### NEW: Land design fixtures\n\
             Files: crates/larch-test-support/src/design.rs\n\
             ### UPDATED: Document design fixture ownership\n\
             Files: docs/rust-testing.md\n\
             ### REWRITTEN: Keep stdout snapshot contract exact\n\
             ### MAY_UPDATE: Later leaf polish\n\
             diff_lines: 240\n\
             <!-- larch:plan:end -->\n\
             <!-- larch:design-pause:start -->\n\
             ISSUE_NUMBER=<ISSUE>\n\
             REPO=<REPOSITORY>\n\
             RUN_ID=<RUN_ID>\n\
             STEP=step-6\n\
             SESSION_ID=<RUN_ID>\n\
             BRAINSTORM_DONE=true\n\
             BODY_HASH=cafebabe\n\
             PAUSED_AT=2026-08-15T12:00:00Z\n\
             LOG_RECOVERY_BRANCH=larch-log-design-<RUN_ID>\n\
             <!-- larch:design-pause:end -->\n",
        )?;
        self.write_plan_document(
            "plan.txt",
            "### NEW: Land design fixtures\n\
             Files: crates/larch-test-support/src/design.rs\n\
             ### UPDATED: Document design fixture ownership\n\
             Files: docs/rust-testing.md\n\
             ### REWRITTEN: Keep stdout snapshot contract exact\n\
             ### MAY_UPDATE: Later leaf polish\n\
             diff_lines: 240\n",
        )?;
        self.write_plan_document(
            "plan-grammar.md",
            "### NEW: Land design fixtures\n\
             ### UPDATED: Document design fixture ownership\n\
             ### REWRITTEN: Keep stdout snapshot contract exact\n\
             ### MAY_UPDATE: Later leaf polish\n\
             diff_lines: 240\n",
        )?;
        self.write_step_result_env(
            "step-0.result.env",
            "STEP_STATUS=ok\n\
             DESIGN_TMPDIR=<DESIGN_TMPDIR>\n\
             ISSUE_NUMBER=<ISSUE>\n\
             SESSION_ID=<RUN_ID>\n",
        )?;
        self.write_step_result_env(
            "step-6.result.env",
            "STEP_STATUS=ok\n\
             GATE_C=pass\n\
             PUBLICATION=ready\n",
        )?;
        self.workspace.create_dir("design-tmpdir/.completed")?;
        self.workspace
            .write("design-tmpdir/.completed/step-0", b"ok\n")?;
        self.workspace
            .write("design-tmpdir/.completed/step-6", b"ok\n")?;
        self.workspace.write(
            "design-tmpdir/clarify-thread.md",
            "<!-- larch:clarify-request id=1 -->\n\
             ## Clarifications needed\n\
             - Q1: Confirm fixture ownership.\n\
             <!-- larch:clarify-response id=1 -->\n\
             ## Resolved\n\
             - Q1: larch-test-support owns design fixtures.\n",
        )?;
        self.write_design_env(true)?;
        self.write_run_log_staging(
            "manifest.json",
            "{\n  \"schema\": 1,\n  \"skill\": \"design\",\n  \"status\": \"committed\",\n  \"run_id\": \"<RUN_ID>\"\n}\n",
        )?;
        self.write_run_log_staging(
            "events.jsonl",
            "{\"event\":\"clarify\",\"id\":1,\"state\":\"settled\"}\n\
             {\"event\":\"pause\",\"action\":\"save\"}\n\
             {\"event\":\"publish\",\"status\":\"ready\"}\n",
        )?;
        self.write_run_log_staging(
            "final-summary.md",
            "Design session committed for issue <ISSUE> in <REPOSITORY>.\n",
        )?;
        Ok(())
    }

    fn write_issue_body(&self, template: &str) -> io::Result<()> {
        let body = self.render(template);
        self.workspace.write("issue/body.md", body.as_bytes())?;
        Ok(())
    }

    fn write_plan_document(&self, name: &str, template: &str) -> io::Result<()> {
        validate_relative(Path::new(name))?;
        let relative = format!("design-tmpdir/{name}");
        self.workspace
            .write(relative, self.render(template).as_bytes())?;
        Ok(())
    }

    fn write_step_result_env(&self, name: &str, template: &str) -> io::Result<()> {
        validate_relative(Path::new(name))?;
        let relative = format!("design-tmpdir/{name}");
        self.workspace
            .write(relative, self.render(template).as_bytes())?;
        Ok(())
    }

    fn write_design_env(&self, include_issue: bool) -> io::Result<()> {
        let design_tmpdir = self.design_tmpdir();
        let mut lines = vec![
            format!(
                "export DESIGN_TMPDIR={}",
                shell_single_quote(&design_tmpdir.to_string_lossy())
            ),
            format!(
                "export CLAUDE_PLUGIN_ROOT={}",
                shell_single_quote(&self.root().join("plugin").to_string_lossy())
            ),
            format!("export SESSION_ID={}", self.run_id),
            format!("export RUN_ID={}", self.run_id),
            format!("export REPO={}", self.repository_slug),
        ];
        if include_issue {
            lines.push(format!("export ISSUE_NUMBER={}", self.issue_number));
        }
        lines.push(String::new());
        let contents = lines.join("\n");
        let relative = format!("cache/larch/sessions/current-design-env-{}.sh", self.ppid);
        self.workspace.write(&relative, contents.as_bytes())?;
        self.workspace
            .write("design-tmpdir/source-env.sh", contents.as_bytes())?;
        Ok(())
    }

    fn write_run_log_staging(&self, name: &str, template: &str) -> io::Result<()> {
        validate_relative(Path::new(name))?;
        let relative = format!("larch-logs/design/{}/{name}", self.run_id);
        self.workspace
            .write(relative, self.render(template).as_bytes())?;
        Ok(())
    }

    fn render(&self, template: &str) -> String {
        template
            .replace("<DESIGN_TMPDIR>", &self.design_tmpdir().to_string_lossy())
            .replace("<ROOT>", &self.root().to_string_lossy())
            .replace("<REPOSITORY>", &self.repository_slug)
            .replace("<RUN_ID>", &self.run_id)
            .replace("<ISSUE>", &self.issue_number.to_string())
    }
}

/// One exact machine field captured from design-domain stdout.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesignStdoutField {
    pub key: String,
    pub value: BoundedBytes,
}

/// Snapshot of design stdout: ordered exact machine fields and normalized prose.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesignStdoutSnapshot {
    pub schema: u32,
    pub fields: Vec<DesignStdoutField>,
    pub fields_truncated: bool,
    pub prose: BoundedBytes,
}

impl DesignStdoutSnapshot {
    /// Capture design stdout using the session's owned root for identity redaction.
    #[must_use]
    pub fn capture(stdout: &[u8], session: &DesignSession) -> Self {
        let mut fields = Vec::new();
        let mut prose = Vec::new();
        let mut fields_truncated = false;
        for line in stdout.split_inclusive(|byte| *byte == b'\n') {
            if let Some((key, value)) = stdout_field(line) {
                if fields.len() < STDOUT_FIELD_LIMIT {
                    fields.push(DesignStdoutField {
                        key: String::from_utf8_lossy(key).into_owned(),
                        value: BoundedBytes::new(&normalize_design_text(value, session)),
                    });
                } else {
                    fields_truncated = true;
                }
            } else {
                prose.extend_from_slice(line);
            }
        }
        Self {
            schema: DESIGN_STDOUT_SNAPSHOT_SCHEMA,
            fields,
            fields_truncated,
            prose: BoundedBytes::new(&normalize_prose(&prose, session)),
        }
    }
}

fn normalize_design_text(input: &[u8], session: &DesignSession) -> Vec<u8> {
    let design_tmpdir = session.design_tmpdir();
    let mut normalized = replace_all(input, &path_bytes(&design_tmpdir), b"<DESIGN_TMPDIR>");
    normalized = replace_all(&normalized, &path_bytes(session.root()), b"<ROOT>");
    if !session.repository_slug().is_empty() {
        normalized = replace_all(
            &normalized,
            session.repository_slug().as_bytes(),
            b"<REPOSITORY>",
        );
    }
    if !session.run_id().is_empty() {
        normalized = replace_all(&normalized, session.run_id().as_bytes(), b"<RUN_ID>");
    }
    let issue = session.issue_number().to_string();
    normalized = replace_all(&normalized, issue.as_bytes(), b"<ISSUE>");
    redact_design_credentials(&normalized)
}

fn normalize_prose(input: &[u8], session: &DesignSession) -> Vec<u8> {
    let normalized = normalize_design_text(input, session);
    replace_all(&normalized, b"\r\n", b"\n")
}

fn redact_design_credentials(input: &[u8]) -> Vec<u8> {
    let redacted_lines = redact_matching_lines(input, &SENSITIVE_LINE_NEEDLES);
    redact_github_tokens(&redacted_lines)
}

fn redact_github_tokens(input: &[u8]) -> Vec<u8> {
    let mut output = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        if let Some(prefix) = GITHUB_TOKEN_PREFIXES
            .iter()
            .find(|prefix| input[index..].starts_with(prefix))
        {
            output.extend_from_slice(b"<REDACTED>");
            index += prefix.len();
            while index < input.len() && github_token_byte(input[index]) {
                index += 1;
            }
        } else {
            output.push(input[index]);
            index += 1;
        }
    }
    output
}

const fn github_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn stdout_field(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let line = strip_line_ending(line);
    let equals = line.iter().position(|byte| *byte == b'=')?;
    let key = &line[..equals];
    valid_stdout_key(key).then_some((key, &line[equals + 1..]))
}

fn strip_line_ending(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn valid_stdout_key(key: &[u8]) -> bool {
    !key.is_empty()
        && key[0].is_ascii_uppercase()
        && key
            .iter()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_')
}

fn shell_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::{DesignFixture, DesignSession, DesignSessionState, DesignStdoutSnapshot};

    #[test]
    fn named_fixtures_build_isolated_sessions_without_process_globals() {
        for (fixture, state) in [
            (DesignFixture::Absent, DesignSessionState::Absent),
            (DesignFixture::Partial, DesignSessionState::Partial),
            (DesignFixture::Conflicting, DesignSessionState::Conflicting),
            (DesignFixture::Committed, DesignSessionState::Committed),
        ] {
            let session = DesignSession::builder(fixture)
                .build()
                .expect("build design session");
            assert_eq!(session.state(), state);
            assert!(session.root().exists());
            match fixture {
                DesignFixture::Absent => {
                    assert!(!session.issue_body_path().exists());
                    assert!(!session.current_design_env_path().exists());
                }
                DesignFixture::Partial | DesignFixture::Conflicting | DesignFixture::Committed => {
                    assert!(session.issue_body_path().exists());
                    assert!(session.current_design_env_path().exists());
                    assert!(session.design_tmpdir().exists());
                }
            }
        }
    }

    #[test]
    fn stdout_snapshot_keeps_exact_fields_and_normalized_prose() {
        let session = DesignSession::builder(DesignFixture::Committed)
            .build()
            .expect("build design session");
        let stdout = format!(
            "SESSION_STATUS=ok\n\
             DESIGN_TMPDIR={}\n\
             ISSUE_NUMBER={}\n\
             prose line about {} with ghp_fixture123\n",
            session.design_tmpdir().display(),
            session.issue_number(),
            session.repository_slug()
        );
        let snapshot = DesignStdoutSnapshot::capture(stdout.as_bytes(), &session);
        assert_eq!(snapshot.fields.len(), 3);
        assert_eq!(snapshot.fields[0].key, "SESSION_STATUS");
        assert_eq!(snapshot.fields[0].value.bytes, b"ok");
        assert_eq!(snapshot.fields[1].value.bytes, b"<DESIGN_TMPDIR>");
        assert_eq!(snapshot.fields[2].value.bytes, b"<ISSUE>");
        assert_eq!(
            snapshot.prose.bytes,
            b"prose line about <REPOSITORY> with <REDACTED>\n"
        );
    }
}
