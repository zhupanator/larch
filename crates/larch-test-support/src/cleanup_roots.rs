//! Where a `cleanup run` that a test starts may delete.

use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Replaces the temporary directory and `/tmp` as what a cleanup sweeps.
pub const CLEANUP_TMP_ROOT: &str = "LARCH_TEST_TMP_ROOT";

/// Refuse to go on when a `cleanup run` with the environment of `command` could
/// reach a directory outside `root`.
///
/// Call it before each one that a test starts. The cleanup deletes old sessions
/// in the real `/tmp` too, and a fixture's `HOME` hides the pointers that
/// protect a developer's live ones (#9944).
///
/// # Panics
/// When a root of the cleanup is not set, or not in `root`.
pub fn assert_cleanup_stays_in(command: &Command, root: &Path) {
    let root = fs::canonicalize(root).expect("the fixture's root");
    for name in [CLEANUP_TMP_ROOT, "TMPDIR", "HOME", "XDG_CACHE_HOME"] {
        let given = command
            .get_envs()
            .find(|(given, _)| *given == OsStr::new(name))
            .map(|(_, value)| value.map(PathBuf::from));
        match given {
            Some(Some(path)) => {
                let path = fs::canonicalize(&path)
                    .unwrap_or_else(|error| panic!("{name}={}: {error}", path.display()));
                assert!(
                    path.starts_with(&root),
                    "a cleanup would sweep {name}={}",
                    path.display()
                );
            }
            // Without it the cache is below `HOME`.
            Some(None) if name == "XDG_CACHE_HOME" => {}
            _ => panic!("a cleanup would take {name} from the test's own environment"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CLEANUP_TMP_ROOT, assert_cleanup_stays_in};
    use std::{panic::catch_unwind, path::Path, process::Command};

    #[test]
    fn a_root_that_is_unset_or_elsewhere_is_refused() {
        let fixture = tempfile::tempdir().expect("fixture");
        let root = fixture.path();
        let refused = |change: &dyn Fn(&mut Command)| {
            let mut command = Command::new("larch"); // lint-subprocess-via-runner: ok it is never started
            for name in [CLEANUP_TMP_ROOT, "TMPDIR", "HOME"] {
                command.env(name, root);
            }
            command.env_remove("XDG_CACHE_HOME");
            change(&mut command);
            let check = std::panic::AssertUnwindSafe(|| assert_cleanup_stays_in(&command, root));
            catch_unwind(check).is_err()
        };
        assert!(!refused(&|_| {}));
        for name in [CLEANUP_TMP_ROOT, "TMPDIR", "HOME"] {
            assert!(refused(&|command| {
                command.env_remove(name);
            }));
            assert!(refused(&|command| {
                command.env(name, Path::new("/"));
            }));
        }
        assert!(refused(&|command| {
            command.env_clear();
        }));
    }
}
