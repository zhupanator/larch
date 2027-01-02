//! Protocol 2's per-machine bindings of sessions to transcripts (#9150).
//!
//! One file per session, named by the session's key, under
//! `$XDG_STATE_HOME/larch/implement-epic/bindings/` (when `XDG_STATE_HOME`
//! is set and absolute) or `$HOME/.local/state/larch/implement-epic/bindings/`:
//! outside any scratch directory, and kept after the run. A binding's
//! transcript path is checked where it is used, never trusted as written.

use super::write_atomic;
use larch_adapters::{SystemProcessIdentityHost, probe_working_directories};
use larch_core::{
    ProcessIdentityHost,
    implement_epic::{
        bindings::{Binding, add_agents, binding_answers, parse_binding, render_binding},
        is_token,
        protocol::{self, Runs},
        settings::ENV_PREFIX,
    },
};
#[cfg(test)]
use larch_test_support::{FakeProcessHost, FakeProcesses};
#[cfg(test)]
use std::sync::Arc;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

thread_local! {
    static TEST_ENV: std::cell::RefCell<Option<BTreeMap<String, String>>> =
        const { std::cell::RefCell::new(None) };
}

/// Read this thread's environment from `values` alone, or the process's
/// again with `None`.
#[cfg(test)]
pub fn set_test_env(values: Option<BTreeMap<String, String>>) {
    TEST_ENV.with(|slot| *slot.borrow_mut() = values);
}

/// This thread's test environment, for a thread that works for it.
#[cfg(test)]
pub fn test_env() -> Option<BTreeMap<String, String>> {
    TEST_ENV.with_borrow(Clone::clone)
}

/// Set one variable of this thread's test environment.
#[cfg(test)]
pub fn set_test_var(name: &str, value: &str) {
    TEST_ENV.with(|slot| {
        slot.borrow_mut()
            .get_or_insert_with(BTreeMap::new)
            .insert(name.to_owned(), value.to_owned());
    });
}

/// What a test sets with [`set_test_var`] to be a larch that runs protocols up to
/// this one, and begins new epics on it unless [`TEST_ACTIVE_PROTOCOL`] says another.
#[cfg(test)]
pub const TEST_NEWEST_PROTOCOL: &str = "newest protocol of this test";

/// What a test sets to be a larch that begins new epics on this protocol and runs
/// every one that the shipped larch runs. Without it a test's larch begins them on
/// 2, as most tests are of protocol 2's epics, which go on.
#[cfg(test)]
pub const TEST_ACTIVE_PROTOCOL: &str = "active protocol of this test";

/// The protocols that this larch runs, and the one that a new epic takes.
#[must_use]
pub fn runs() -> Runs {
    let (active, newest) = (protocol::ACTIVE, protocol::NEWEST);
    #[cfg(test)]
    let (active, newest) = {
        let set = |name| test_env()?.get(name)?.parse().ok();
        let only = set(TEST_NEWEST_PROTOCOL);
        let begun = set(TEST_ACTIVE_PROTOCOL).or(only);
        (
            begun.unwrap_or_else(|| active.min(2)),
            only.unwrap_or(newest),
        )
    };
    Runs {
        active,
        newest,
        version: super::version::Identity::running().version,
    }
}

/// An environment variable the transcript and binding rules read, and the
/// lookup every `implement-epic` setting goes through, those of
/// [`super::Run::settings`] included.
#[must_use]
pub fn env(name: &str) -> Option<String> {
    TEST_ENV
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|values| values.get(name).cloned())
        })
        .unwrap_or_else(|| from_process(name, || std::env::var(name).ok()))
}

/// [`env`] for a value that need not be UTF-8.
#[must_use]
pub fn env_os(name: &str) -> Option<std::ffi::OsString> {
    TEST_ENV
        .with(|slot| {
            slot.borrow()
                .as_ref()
                .map(|values| values.get(name).map(std::ffi::OsString::from))
        })
        .unwrap_or_else(|| from_process(name, || std::env::var_os(name)))
}

/// `read`'s value of `name` from the process environment. Unit tests share
/// one process with the operator's environment (#9374), so under test an
/// `implement-epic` setting is never read from it: a test that needs one
/// sets it with [`set_test_var`]. Nor is the installed larch's root, which
/// `scripts/larch.sh` exports to every job it starts: a test run as such a
/// job read the installed version where it expected none (#9491).
pub(super) fn from_process<T>(name: &str, read: impl FnOnce() -> Option<T>) -> Option<T> {
    if cfg!(test) && (name.starts_with(ENV_PREFIX) || name == "CLAUDE_PLUGIN_ROOT") {
        return None;
    }
    read()
}

#[cfg(test)]
thread_local! {
    static TEST_PROCESSES: std::cell::RefCell<Option<Arc<FakeProcesses>>> =
        const { std::cell::RefCell::new(None) };
}

/// Let the jobs that this thread waits for, finds or stops run in `processes`,
/// or on the machine again with `None`.
#[cfg(test)]
pub fn set_test_processes(processes: Option<Arc<FakeProcesses>>) {
    TEST_PROCESSES.set(processes);
}

/// What [`set_test_processes`] gave this thread, for one that works for it.
#[cfg(test)]
pub fn test_processes() -> Option<Arc<FakeProcesses>> {
    TEST_PROCESSES.with_borrow(Clone::clone)
}

/// The processes that jobs are waited for, found and stopped by, the machine's,
/// with a clock and probe limits of the caller's own. A command that asks on
/// another thread makes that one a `handed_on`.
#[must_use]
pub fn process_host() -> Rc<dyn ProcessIdentityHost> {
    #[cfg(test)]
    if let Some(processes) = test_processes() {
        return Rc::new(FakeProcessHost::on(processes));
    }
    Rc::new(SystemProcessIdentityHost::new())
}

#[cfg(test)]
thread_local! {
    static TEST_WORKING: std::cell::RefCell<Option<Vec<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}

/// Let processes work in exactly `directories` for this thread, or again with
/// `None` where those of [`set_test_processes`] do, else the machine's.
#[cfg(test)]
pub fn set_test_working_directories(directories: Option<Vec<PathBuf>>) {
    TEST_WORKING.set(directories);
}

/// Where the machine's processes work: `None` when that can't be told.
#[must_use]
pub fn working_directories() -> Option<Vec<PathBuf>> {
    #[cfg(test)]
    if let Some(given) = TEST_WORKING.with_borrow(Clone::clone) {
        return Some(given);
    }
    #[cfg(test)]
    if let Some(processes) = test_processes() {
        return Some(processes.directories());
    }
    probe_working_directories()
}

/// The machine's temporary directory, where a loop's runs are. Under test it is
/// only what the thread's own environment says, and else no directory: the
/// machine's holds the operator's runs, whose clones a test would read and lock
/// (#10146).
#[must_use]
pub fn temp_dir() -> PathBuf {
    if cfg!(test) {
        let own = TEST_ENV.with_borrow(|values| values.as_ref()?.get("TMPDIR").cloned());
        return own.map_or_else(|| PathBuf::from("/dev/null"), PathBuf::from);
    }
    std::env::temp_dir()
}

/// The bgjob registry root, as bgjob finds it, from [`env_os`]: a test
/// thread's `LARCH_BGJOB_REGISTRY_ROOT` or `HOME`, else the process's. With
/// neither it is a path that can't be read as a directory, so that a caller
/// that must know every job is refused.
#[must_use]
pub fn bgjob_registry_root() -> PathBuf {
    larch_core::registry_root_path(env_os(larch_core::ENV_BGJOB_REGISTRY_ROOT), env_os("HOME"))
        .unwrap_or_else(|| PathBuf::from("/dev/null"))
}

/// larch's state directory on this machine: `$XDG_STATE_HOME/larch` when
/// `XDG_STATE_HOME` is set and absolute, else `$HOME/.local/state/larch`.
///
/// # Errors
/// Fails when neither an absolute `XDG_STATE_HOME` nor `HOME` is set.
pub fn larch_state_dir() -> Result<PathBuf, String> {
    if let Some(dir) = env("XDG_STATE_HOME").filter(|dir| Path::new(dir).is_absolute()) {
        return Ok(Path::new(&dir).join("larch"));
    }
    let home = env("HOME")
        .filter(|home| !home.is_empty())
        .ok_or_else(|| "HOME is unset".to_owned())?;
    Ok(Path::new(&home).join(".local/state/larch"))
}

/// The `implement-epic` directory of [`larch_state_dir`].
///
/// # Errors
/// As [`larch_state_dir`].
pub fn state_dir() -> Result<PathBuf, String> {
    Ok(larch_state_dir()?.join("implement-epic"))
}

/// The directory binding files live in.
///
/// # Errors
/// As [`state_dir`].
pub fn bindings_dir() -> Result<PathBuf, String> {
    Ok(state_dir()?.join("bindings"))
}

fn binding_path(session: &str) -> Result<PathBuf, String> {
    if !is_token(session) {
        return Err(format!("`{session}` is no session key"));
    }
    Ok(bindings_dir()?.join(session))
}

/// Write a session's binding atomically.
///
/// # Errors
/// Fails on a malformed session key or a file error.
pub fn write_binding(binding: &Binding) -> Result<PathBuf, String> {
    let path = binding_path(&binding.session)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    write_atomic(&path, &render_binding(binding))?;
    Ok(path)
}

/// The binding of session `session` of `epic`, or none when there is no
/// file, or its file names another epic or another session.
///
/// # Errors
/// As [`recorded_binding`].
pub fn read_binding(session: &str, epic: &str) -> Result<Option<Binding>, String> {
    let binding = recorded_binding(session)?;
    Ok(binding.filter(|binding| binding_answers(binding, session, epic)))
}

/// The binding of session `session`, whatever epic it names, or none when
/// there is no file or its file names another session.
///
/// # Errors
/// Fails on a malformed session key, an unreadable file, or a malformed binding.
pub fn recorded_binding(session: &str) -> Result<Option<Binding>, String> {
    let path = binding_path(session)?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let binding = parse_binding(&text).map_err(|why| format!("{}: {why}", path.display()))?;
    Ok((binding.session == session).then_some(binding))
}

/// Add the agents the session's binding doesn't list yet. Nothing is written
/// when the session has no binding.
///
/// # Errors
/// Fails on a malformed binding or a file error.
pub fn record_agents<'a>(
    session: &str,
    epic: &str,
    agents: impl IntoIterator<Item = &'a str>,
) -> Result<(), String> {
    let Some(mut binding) = read_binding(session, epic)? else {
        return Ok(());
    };
    if add_agents(&mut binding, agents) {
        write_binding(&binding)?;
    }
    Ok(())
}
