//! Reject `${…}` expansions that Claude Code refuses to run on Bash 3.2.
//!
//! On macOS's Bash 3.2, Claude Code checks a Bash tool call before running it
//! and refuses one with a quoted string, a command substitution or another
//! `${…}` inside `${…}` (#10080). The check's own rules are not published;
//! these are the forms seen refused. It reads the tool call, not a script the
//! call starts, so this rule reads only the shell fences that agents run.

use crate::{
    Finding, LintError, PathSelector, Repository, Rule, RuleMetadata, RuleOutput,
    syntax::{markdown_shell_blocks, parse_bash},
};

const NAME: &str = "bash32-refused-expansion";
const DESCRIPTION: &str = "Reject expansions that Claude Code refuses to run on Bash 3.2";
const MESSAGE: &str = "Claude Code refuses to run a quoted string, $(...) or ${...} inside ${...} on Bash 3.2; see BASH_AUTHORING.md section 3";

pub static METADATA: RuleMetadata = RuleMetadata::new(
    NAME,
    DESCRIPTION,
    "crates/larch-lint/migration-ledger/bash32-refused-expansion.toml",
);

#[derive(Debug)]
pub struct Bash32RefusedExpansionRule;

pub static RULE: Bash32RefusedExpansionRule = Bash32RefusedExpansionRule;

impl Rule for Bash32RefusedExpansionRule {
    fn name(&self) -> &'static str {
        NAME
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn check(&self, repository: &Repository) -> Result<RuleOutput, LintError> {
        let texts = PathSelector::new(
            &["skills/**/*.md", ".claude/skills/**/*.md", "agents/**/*.md"],
            &[],
        )?;
        let mut findings = Vec::new();
        for path in texts.select(repository) {
            for (start, block) in markdown_shell_blocks(&repository.read_utf8(path)?) {
                for row in refused_rows(&block)? {
                    let number = u32::try_from(start + row)
                        .map_err(|_| LintError::new(format!("{path}: line number exceeds u32")))?;
                    findings.push(Finding::new(path.as_str(), number, MESSAGE));
                }
            }
        }
        findings.sort();
        findings.dedup();
        Ok(RuleOutput::from_findings(findings))
    }
}

crate::register_rule!(METADATA, RULE);

/// The rows of `source`, counted from 0, where a refused expansion starts.
fn refused_rows(source: &str) -> Result<Vec<usize>, LintError> {
    let syntax = parse_bash(source)?;
    let mut rows = Vec::new();
    // Each node with the row of the outermost `${…}` around it.
    let mut pending = vec![(syntax.root_node(), None)];
    while let Some((node, around)) = pending.pop() {
        let refused = matches!(
            node.kind(),
            "string"
                | "raw_string"
                | "ansi_c_string"
                | "translated_string"
                | "command_substitution"
                | "expansion"
        ) || (node.child_count() == 0
            // The parser leaves backticks inside `${…}` in a plain word.
            && node.utf8_text(source.as_bytes()).is_ok_and(|text| text.contains('`')));
        if let Some(row) = around.filter(|_| refused) {
            rows.push(row);
            continue;
        }
        let around = if node.kind() == "expansion" {
            Some(node.start_position().row)
        } else {
            around
        };
        let mut cursor = node.walk();
        pending.extend(node.children(&mut cursor).map(|child| (child, around)));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::refused_rows;

    /// Each form as Claude Code 2.1.358 treated it on Bash 3.2.57 (#10080).
    #[test]
    fn only_the_forms_seen_refused_are_findings() {
        for refused in [
            r#"echo "${CLAUDE_PROJECT_DIR:-$(pwd -P)}""#,
            "echo ${CLAUDE_PROJECT_DIR:-$(pwd)}",
            r#"echo "${CTX:-`pwd`}""#,
            r#"echo ${CTX:+--flag "$CTX"}"#,
            r#"echo ${CTX:+"$CTX"}"#,
            r#"echo "${CTX:+--flag "$CTX"}""#,
            r#"echo ${CTX:-"a b"}"#,
            "echo ${CTX:-'a b'}",
            r#"echo "${CTX#"$HOME"}""#,
            r#"echo "${CTX:-${HOME}}""#,
        ] {
            assert_eq!(refused_rows(refused).expect("scan"), [0], "{refused}");
        }
        for runs in [
            r#"echo "$(pwd -P)""#,
            r#"echo "${CLAUDE_PROJECT_DIR:-$PWD}""#,
            "echo ${CTX:+--flag $CTX}",
            r#"echo "$(printf '%s' "${CTX:-$HOME}")""#,
            r#"set -- a; if [ -n "$CTX" ]; then set -- "$@" --flag "$CTX"; fi; echo "$@""#,
            r#"echo '${CTX:+"$CTX"}' # ${CTX:-$(pwd)}"#,
        ] {
            assert!(refused_rows(runs).expect("scan").is_empty(), "{runs}");
        }
    }
}
