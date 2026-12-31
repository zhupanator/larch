//! `larch run-and-debug`: the two mechanical steps of `/run-and-debug`
//! (#9914). `resolve` says which skill a name loads. `review` has Codex
//! review a repair, and an independent judge sort what it found (#9990).
//! Neither writes to a forge.

pub mod review;

use crate::implement_epic_commands::{Outcome, Verb, bindings, emit};
use clap::{Args, Subcommand};
use larch_adapters::GixRepository;
use larch_core::{
    GitPath, RELEASE_REPOSITORY,
    run_and_debug::resolve::{Places, resolve},
};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Subcommand)]
pub enum RunAndDebugCommand {
    /// Say which skill a name loads, or refuse it.
    Resolve(ResolveArgs),
    /// One round of a repair's independent review.
    Review(review::ReviewArgs),
}

#[derive(Args)]
pub struct ResolveArgs {
    /// The skill as the operator named it.
    #[arg(long, allow_hyphen_values = true)]
    skill: String,
    /// The session's own directory, in the repository's checkout.
    #[arg(long)]
    project_dir: PathBuf,
}

pub fn run(command: RunAndDebugCommand) -> ExitCode {
    emit(match command {
        RunAndDebugCommand::Resolve(args) => resolved(&args),
        RunAndDebugCommand::Review(args) => review::review(&args),
    })
}

/// The directories that hold the operator's and the machine's own skills.
fn personal() -> Result<Vec<PathBuf>, String> {
    let own = match bindings::env("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(bindings::env("HOME").ok_or("HOME is not set")?).join(".claude"),
    };
    Ok(vec![
        own,
        PathBuf::from("/Library/Application Support/ClaudeCode/.claude"),
        PathBuf::from("/etc/claude-code/.claude"),
    ])
}

fn resolved(args: &ResolveArgs) -> Verb {
    let named = |error: &dyn std::fmt::Display| format!("{}: {error}", args.project_dir.display());
    let start = args
        .project_dir
        .canonicalize()
        .map_err(|error| named(&error))?;
    let root = start
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .ok_or_else(|| named(&"no Git checkout holds it"))?;
    let plugin =
        PathBuf::from(bindings::env("CLAUDE_PLUGIN_ROOT").ok_or("CLAUDE_PLUGIN_ROOT is not set")?);
    let places = Places {
        plugin: &plugin,
        project: start
            .ancestors()
            .take_while(|dir| dir.starts_with(root))
            .map(|dir| dir.join(".claude"))
            .collect(),
        root,
        personal: personal()?,
    };
    let target = resolve(&args.skill, &places, |file| tracked(root, file))?;
    Ok(Outcome::ok(vec![
        format!("skill: {}", target.skill),
        format!("file: {}", target.file.display()),
        format!(
            "repository: {}",
            if target.larch {
                RELEASE_REPOSITORY
            } else {
                "this checkout's origin"
            }
        ),
        format!(
            "started-by: {}",
            if target.operator_only {
                "operator"
            } else {
                "skill-tool"
            }
        ),
        format!(
            "parent-context: {}",
            if target.lifecycle { "yes" } else { "no" }
        ),
    ]))
}

fn tracked(root: &Path, file: &Path) -> Result<bool, String> {
    let file = GitPath::new(file.as_os_str().as_encoded_bytes());
    GixRepository::open(root)
        .and_then(|repository| repository.tracked_paths())
        .map(|paths| paths.contains(&file))
        .map_err(|error| format!("{}: {error}", root.display()))
}

#[cfg(test)]
mod tests {
    use super::{ResolveArgs, bindings::set_test_var, resolved};
    use std::fs;

    #[test]
    fn a_shipped_skill_belongs_to_larchs_present_repository() {
        let temp = tempfile::tempdir().expect("tempdir");
        let place = |name: &str| temp.path().join(name);
        for dir in ["plugin/skills/deploy", "home", "checkout/.git"] {
            fs::create_dir_all(place(dir)).expect("directory");
        }
        let skill = "---\nname: deploy\ndescription: d\n---\n";
        fs::write(place("plugin/skills/deploy/SKILL.md"), skill).expect("skill");
        for (name, dir) in [
            ("CLAUDE_PLUGIN_ROOT", "plugin"),
            ("CLAUDE_CONFIG_DIR", "home"),
        ] {
            set_test_var(name, &place(dir).display().to_string());
        }
        let said = resolved(&ResolveArgs {
            skill: "/larch:deploy".to_owned(),
            project_dir: place("checkout"),
        });
        let lines = said.expect("resolved").lines;
        assert_eq!(lines[2], "repository: zhupanator/larch", "{lines:?}");
    }
}
