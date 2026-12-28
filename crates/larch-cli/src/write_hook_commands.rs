//! Turn a read-only skill's Write hook on and off.
//!
//! `scripts/deny-edit-write.sh <token>` blocks a skill's writes outside its
//! scratch directory while that skill's activation sentinel is there. These
//! verbs own the sentinel's start and end for the skills that have a step for
//! it. `session setup --deny-edit-write` serves the others.

use crate::hook_commands::sentinel_belongs_to;
use crate::session_lifecycle_commands::remove_named_session_tmpdir;
use crate::session_setup_commands::activate_named_write_sentinel;
use clap::{Args, ValueEnum};
use larch_adapters::{SecureTempDir, TemporaryRoot};
use larch_core::emit_kv;
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

/// A skill with a step that turns its Write hook on.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum WriteHookSkill {
    AuditEpic,
    AuditEpicRun,
    Epic,
    FileBug,
    Research,
    Triage,
}

/// What `write-hook-on` prints and makes for one skill.
struct SkillHook {
    token: &'static str,
    sentinel_key: &'static str,
    hook_name: &'static str,
    /// The scratch directory's name prefix below `/tmp` and its output key, for
    /// a skill that makes the directory in the same step.
    scratch: Option<(&'static str, &'static str)>,
}

impl WriteHookSkill {
    /// The name the hook knows the skill by.
    pub const fn token(self) -> &'static str {
        self.hook().token
    }

    const fn hook(self) -> SkillHook {
        let (token, sentinel_key, hook_name, scratch) = match self {
            Self::AuditEpic => ("audit-epic", "AUDIT_WRITE_SENTINEL", "Write hook", None),
            Self::AuditEpicRun => ("audit-epic-run", "AUDIT_WRITE_SENTINEL", "Write hook", None),
            Self::Epic => (
                "epic",
                "EPIC_DENY_ACTIVE_SENTINEL",
                "the scratch-only Write hook",
                None,
            ),
            Self::FileBug => (
                "file-bug",
                "BUG_DENY_ACTIVE_SENTINEL",
                "Write hook",
                Some(("claude-bug-", "BUG_TMPDIR")),
            ),
            Self::Research => (
                "research",
                "RESEARCH_DENY_ACTIVE_SENTINEL",
                "read-only Write/Edit hook",
                None,
            ),
            Self::Triage => (
                "triage",
                "TRIAGE_DENY_ACTIVE_SENTINEL",
                "Write hook",
                Some(("claude-triage-", "TRIAGE_TMPDIR")),
            ),
        };
        SkillHook {
            token,
            sentinel_key,
            hook_name,
            scratch,
        }
    }
}

/// Arguments of `session write-hook-on`.
#[derive(Args)]
pub struct WriteHookOnArguments {
    /// The skill whose hook to turn on.
    #[arg(long)]
    skill: WriteHookSkill,
    /// The Claude process's ID, which a skill gives as `"$PPID"`.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    pid: u32,
    /// The session directory to remove when the hook can't be turned on.
    #[arg(long, value_name = "DIR")]
    discard: Option<PathBuf>,
}

/// Arguments of `session write-hook-off`.
#[derive(Args)]
pub struct WriteHookOffArguments {
    /// The skill whose hook to turn off.
    #[arg(long)]
    skill: WriteHookSkill,
    /// The sentinel path that `write-hook-on` printed.
    #[arg(long, value_name = "PATH")]
    sentinel: PathBuf,
    /// The skill's scratch directory, removed after the hook is off.
    #[arg(long, value_name = "DIR")]
    dir: Option<PathBuf>,
}

/// Make the skill's scratch directory where it has one, then turn its hook on.
pub fn write_hook_on(arguments: &WriteHookOnArguments) -> ExitCode {
    let hook = arguments.skill.hook();
    match turn_on(&hook, arguments.pid, activate_named_write_sentinel) {
        Ok((scratch, sentinel)) => {
            if let (Some((_, key)), Some(path)) = (hook.scratch, scratch) {
                emit_kv(key, &path.display().to_string());
            }
            emit_kv(hook.sentinel_key, &sentinel.display().to_string());
            ExitCode::SUCCESS
        }
        Err(reason) => {
            println!(
                "**⚠ /{}: failed to activate {}. Aborting.**",
                hook.token, hook.hook_name
            );
            eprintln!("ERROR: {reason}");
            if let Some(discard) = &arguments.discard
                && let Err(error) = remove_named_session_tmpdir(discard)
            {
                eprintln!("ERROR: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

/// The directory is dropped, and so removed, when the hook can't be turned on.
fn turn_on(
    hook: &SkillHook,
    pid: u32,
    activate: impl FnOnce(&str, u32) -> Result<PathBuf, String>,
) -> Result<(Option<PathBuf>, PathBuf), String> {
    let scratch = hook
        .scratch
        .map(|(prefix, _)| {
            fs::canonicalize("/tmp")
                .map_err(|error| error.to_string())
                .and_then(|tmp| {
                    TemporaryRoot::resolve(Some(&tmp))
                        .and_then(|root| SecureTempDir::create(&root, prefix))
                        .map_err(|error| error.to_string())
                })
                .map_err(|error| format!("failed to create the scratch directory: {error}"))
        })
        .transpose()?;
    let sentinel = activate(hook.token, pid)?;
    let scratch = scratch
        .map(SecureTempDir::keep)
        .transpose()
        .map_err(|error| format!("failed to keep the scratch directory: {error}"))?;
    Ok((scratch, sentinel))
}

/// Turn the skill's hook off, then remove its scratch directory if one is given.
/// Each is tried though the other fails, and either failure is the command's.
pub fn write_hook_off(arguments: &WriteHookOffArguments) -> ExitCode {
    let turned_off = turn_off(arguments.skill.hook().token, &arguments.sentinel);
    let removed = arguments
        .dir
        .as_deref()
        .map_or(Ok(()), remove_named_session_tmpdir);
    let mut exit = ExitCode::SUCCESS;
    for error in [turned_off, removed].into_iter().filter_map(Result::err) {
        eprintln!("ERROR: {error}");
        exit = ExitCode::FAILURE;
    }
    exit
}

/// Remove `sentinel`. One that is gone already is off already.
///
/// # Errors
/// Returns why when `sentinel` is not the skill's or can't be removed.
pub fn turn_off(token: &str, sentinel: &Path) -> Result<(), String> {
    let owned = sentinel.is_absolute()
        && sentinel
            .parent()
            .is_some_and(|parent| parent.ends_with("larch/deny-edit-write-active"))
        && sentinel
            .file_name()
            .is_some_and(|name| sentinel_belongs_to(name.as_encoded_bytes(), token));
    if !owned {
        return Err(format!(
            "not a Write-hook sentinel of {token}: {}",
            sentinel.display()
        ));
    }
    match fs::remove_file(sentinel) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(format!(
            "failed to turn off the Write hook at {}: {error}",
            sentinel.display()
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{WriteHookSkill, turn_off, turn_on};
    use crate::hook_commands::DENY_EDIT_WRITE_TOKENS;
    use clap::ValueEnum;
    use std::{cell::RefCell, fs, path::PathBuf};

    #[test]
    fn every_skill_has_a_registered_token_named_as_its_argument() {
        for skill in WriteHookSkill::value_variants() {
            let token = skill.hook().token;
            assert!(DENY_EDIT_WRITE_TOKENS.contains(&token), "{token}");
            let value = skill.to_possible_value().expect("a named value");
            assert_eq!(value.get_name(), token);
        }
    }

    #[test]
    fn a_skill_with_scratch_gets_a_private_directory_and_its_sentinel() {
        let (scratch, sentinel) = turn_on(&WriteHookSkill::Triage.hook(), 42, |token, pid| {
            Ok(PathBuf::from(format!("/active/{token}-{pid}")))
        })
        .expect("turned on");
        let scratch = scratch.expect("a scratch directory");
        assert!(scratch.is_dir());
        assert!(
            scratch
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("claude-triage-"))
        );
        assert_eq!(sentinel, PathBuf::from("/active/triage-42"));
        fs::remove_dir(scratch).expect("clean up");
    }

    #[test]
    fn a_hook_that_stays_off_leaves_no_scratch_directory() {
        let before = RefCell::new(Vec::new());
        let bugs = || {
            let mut names: Vec<_> = fs::read_dir("/tmp")
                .expect("/tmp")
                .filter_map(Result::ok)
                .map(|entry| entry.file_name())
                .filter(|name| {
                    name.to_string_lossy()
                        .starts_with("claude-bug-write-hook-test-")
                })
                .collect();
            names.sort();
            names
        };
        let mut hook = WriteHookSkill::FileBug.hook();
        hook.scratch = Some(("claude-bug-write-hook-test-", "BUG_TMPDIR"));
        let refused = turn_on(&hook, 42, |_, _| {
            *before.borrow_mut() = bugs();
            Err("no cache home".to_owned())
        });
        assert_eq!(refused, Err("no cache home".to_owned()));
        assert_eq!(before.borrow().len(), 1, "it was made before the hook");
        assert!(bugs().is_empty(), "and removed after it");
    }

    #[test]
    fn turning_off_removes_only_the_skills_own_sentinel() {
        let root = tempfile::tempdir().expect("root");
        let active = root.path().join("larch/deny-edit-write-active");
        fs::create_dir_all(&active).expect("active");
        let run = active.join("audit-epic-run-7");
        fs::write(&run, "").expect("sentinel");
        assert!(turn_off("audit-epic", &run).is_err());
        assert!(turn_off("audit-epic-run", &root.path().join("audit-epic-run-7")).is_err());
        assert!(turn_off("audit-epic-run", std::path::Path::new("")).is_err());
        assert!(run.is_file());
        assert_eq!(turn_off("audit-epic-run", &run), Ok(()));
        assert!(!run.exists());
        assert_eq!(turn_off("audit-epic-run", &run), Ok(()), "off already");
    }

    #[test]
    fn a_sentinel_that_cannot_be_removed_is_a_failure() {
        let root = tempfile::tempdir().expect("root");
        let sentinel = root.path().join("larch/deny-edit-write-active/epic-7");
        fs::create_dir_all(&sentinel).expect("a directory in its place");
        assert!(turn_off("epic", &sentinel).is_err());
    }
}
