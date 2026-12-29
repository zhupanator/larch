use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

use tempfile::TempDir;

/// An owned temporary directory with confined fixture paths.
#[derive(Debug)]
pub struct TestWorkspace {
    directory: TempDir,
}

impl TestWorkspace {
    /// Create an empty workspace that is removed when dropped.
    ///
    /// # Errors
    /// Returns the temporary-directory creation error.
    pub fn new() -> io::Result<Self> {
        tempfile::Builder::new()
            .prefix("larch-test-")
            .tempdir()
            .map(|directory| Self { directory })
    }

    /// Return the absolute fixture root.
    #[must_use]
    pub fn root(&self) -> &Path {
        self.directory.path()
    }

    /// Resolve a non-empty confined relative path.
    ///
    /// # Errors
    /// Rejects absolute paths, empty paths, and `.` or `..` components.
    pub fn path(&self, relative: impl AsRef<Path>) -> io::Result<PathBuf> {
        let relative = relative.as_ref();
        validate_relative(relative)?;
        reject_symlink_components(self.root(), relative)?;
        Ok(self.root().join(relative))
    }

    /// Create a confined directory and its parents.
    ///
    /// # Errors
    /// Returns path validation or filesystem errors.
    pub fn create_dir(&self, relative: impl AsRef<Path>) -> io::Result<PathBuf> {
        let path = self.path(relative)?;
        fs::create_dir_all(&path)?;
        Ok(path)
    }

    /// Write bytes to a confined path, creating parent directories.
    ///
    /// # Errors
    /// Returns path validation or filesystem errors.
    pub fn write(
        &self,
        relative: impl AsRef<Path>,
        contents: impl AsRef<[u8]>,
    ) -> io::Result<PathBuf> {
        let path = self.path(relative)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, contents)?;
        Ok(path)
    }

    /// Read bytes from a confined path.
    ///
    /// # Errors
    /// Returns path validation or filesystem errors.
    pub fn read(&self, relative: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        fs::read(self.path(relative)?)
    }
}

pub fn validate_relative(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "test fixture path must be a confined relative path: {}",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// The text of the shared script that stands for a program, after its `#!`
/// line. It runs the program's own text in the same shell, so `$0`, the
/// arguments, the input, the exit status and signals are the program's. The shell
/// harnesses use it too, by `isolation/write-program.sh`.
#[cfg(unix)]
const SHARED_PROGRAM: &str = include_str!("../isolation/shared-program.txt");

/// The same for a Python program.
#[cfg(unix)]
const SHARED_PYTHON_PROGRAM: &str = r#"with open(__file__ + ".text") as text:
    code = compile(text.read(), __file__, "exec")
exec(code)
"#;

/// Install a shell or Python script that a test runs as a program.
///
/// macOS checks each new executable file when it first runs, and that is slow.
/// So the name is a hard link to one shared, unchanged script for each
/// interpreter, and the script's text is beside it, in `<path>.text`. Never
/// write through the link: the shared script is read-only. Read the text by
/// [`program_text`], and move the program by [`rename_program`].
///
/// A script that replaces another one of the same interpreter changes only the
/// text. A test of an updated executable calls [`replace_program`].
///
/// # Panics
/// When it can't be written.
#[cfg(unix)]
pub fn write_program(path: &Path, script: &str) {
    let (interpreter, _) = script.split_once('\n').expect("script with a `#!` line");
    assert!(interpreter.starts_with("#!"), "{interpreter}");
    // On macOS `/bin/sh` only starts the shell that this link names, Bash in
    // POSIX mode by default. On a busy machine that second start takes several
    // times as long as Bash itself. The test runner removes `SHELLOPTS` and
    // `POSIXLY_CORRECT`, which the two would treat differently.
    let sh_is_bash = || {
        fs::read_link("/private/var/select/sh").is_ok_and(|shell| shell == Path::new("/bin/bash"))
    };
    let interpreter = match interpreter {
        "#!/bin/sh" if sh_is_bash() => "#!/bin/bash --posix",
        other => other,
    };
    write_text(path, script);
    install_shared(
        path,
        &format!("{interpreter}\n{}", shared_body(interpreter)),
    );
}

/// Install a script like [`write_program`], but with its own text in the file.
///
/// It is for a file that a test compares, or that Git keeps. The name is a hard
/// link to one shared file with this text, so macOS checks a text without the
/// test's own paths once. A script finds the test's folder by its `$0`.
///
/// Never write or `chmod` through the link: the shared file is read-only, for
/// every test. Installing another script removes the link first.
///
/// # Panics
/// When it can't be written.
#[cfg(unix)]
pub fn install_script(path: &Path, script: &str) {
    install_shared(path, script);
}

#[cfg(unix)]
fn install_shared(path: &Path, script: &str) {
    let shared = shared_script(script);
    if file_id(path).is_some_and(|id| Some(id) == file_id(&shared)) {
        return;
    }
    remove_program(path);
    if fs::hard_link(&shared, path).is_err() {
        copy_shared(&shared, path);
    }
}

/// Copy the shared script to another file system, where no link reaches it. The
/// copy of a program reads the text beside it as well.
#[cfg(unix)]
fn copy_shared(shared: &Path, path: &Path) {
    let script = fs::read_to_string(shared).expect("shared script");
    copy_program(path, &script, 0o555);
}

/// Install a script like [`write_program`], but as a new file of its own, as an
/// update of a real program is.
///
/// # Panics
/// When it can't be written.
#[cfg(unix)]
pub fn replace_program(path: &Path, script: &str) {
    write_text(path, script);
    remove_program(path);
    copy_program(path, script, 0o755);
}

/// Write a program's text as a new file, so that a shell that still reads the
/// earlier text goes on with it.
#[cfg(unix)]
fn write_text(path: &Path, script: &str) {
    // Text read through the link would run itself again and again.
    assert!(
        ![SHARED_PROGRAM, SHARED_PYTHON_PROGRAM]
            .iter()
            .any(|shared| script.contains(shared)),
        "read a program's text by program_text"
    );
    let directory = path.parent().expect("program directory");
    let text = tempfile::NamedTempFile::new_in(directory).expect("program text");
    fs::write(text.path(), script).expect("program text");
    text.persist(text_path(path)).expect("program text");
}

#[cfg(unix)]
fn remove_program(path: &Path) {
    if fs::symlink_metadata(path).is_ok() {
        fs::remove_file(path).expect("earlier program");
    }
}

#[cfg(unix)]
fn file_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;

    let file = fs::symlink_metadata(path).ok()?;
    Some((file.dev(), file.ino()))
}

/// Return the text of a program that [`write_program`] installed.
///
/// # Panics
/// When there is none.
#[cfg(unix)]
#[must_use]
pub fn program_text(path: &Path) -> String {
    fs::read_to_string(text_path(path)).expect("program text")
}

/// Move a program that [`write_program`] installed, with its text.
///
/// # Panics
/// When it can't be moved.
#[cfg(unix)]
pub fn rename_program(from: &Path, to: &Path) {
    // Renaming one link over another of the same file does nothing, so it goes
    // through a name of its own. That also serves two spellings of one name.
    let own = tempfile::tempdir_in(from.parent().expect("program directory")).expect("folder");
    let held = own.path().join("program");
    fs::rename(from, &held).expect("program");
    remove_program(to);
    fs::rename(held, to).expect("program");
    fs::rename(text_path(from), text_path(to)).expect("program text");
}

#[cfg(unix)]
fn text_path(program: &Path) -> PathBuf {
    let mut text = program.as_os_str().to_owned();
    text.push(".text");
    text.into()
}

#[cfg(unix)]
fn shared_body(interpreter: &str) -> &'static str {
    if interpreter.contains("python") {
        SHARED_PYTHON_PROGRAM
    } else {
        SHARED_PROGRAM
    }
}

/// Return the shared file with the text `script`, in the build's own directory.
/// Its name tells its text, since the directory outlives a change of it.
#[cfg(unix)]
fn shared_script(script: &str) -> PathBuf {
    use std::hash::{DefaultHasher, Hash as _, Hasher as _};

    let mut hasher = DefaultHasher::new();
    script.hash(&mut hasher);
    let tests = std::env::current_exe().expect("test executable");
    let shared = tests.with_file_name(format!("shared-program-{:016x}", hasher.finish()));
    if !shared.exists() {
        let own = tempfile::tempdir_in(tests.parent().expect("test directory")).expect("folder");
        let own = own.path().join("program");
        copy_program(&own, script, 0o555);
        // Another test may have made it first. Its text is the same.
        let _ = fs::hard_link(&own, &shared);
    }
    shared
}

/// Write the program `path`, which nothing has open for writing afterwards: a child
/// that a parallel test forks can hold this process's open files until it execs, and
/// Linux refuses to run a file that is open for writing (`Text file busy`).
///
/// The lock belongs to the open file, so such a child holds it as well. The second
/// lock is given once the last of them has closed it.
#[cfg(unix)]
fn copy_program(path: &Path, script: &str, mode: u32) {
    use std::{io::Write as _, os::unix::fs::PermissionsExt as _};

    let mut file = fs::File::create_new(path).expect("program");
    file.lock().expect("a lock of the program");
    file.write_all(script.as_bytes()).expect("program");
    drop(file);
    let written = fs::File::open(path).expect("program");
    written.lock_shared().expect("nobody writes the program");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("script mode");
}

fn reject_symlink_components(root: &Path, relative: &Path) -> io::Result<()> {
    let mut candidate = root.to_path_buf();
    for component in relative.components() {
        candidate.push(component);
        match fs::symlink_metadata(&candidate) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "test fixture path crosses a symlink: {}",
                        candidate.display()
                    ),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{io::ErrorKind, path::Path};

    use super::TestWorkspace;
    #[cfg(unix)]
    use super::{
        copy_shared, install_script, program_text, rename_program, replace_program, write_program,
    };

    #[test]
    fn workspace_builds_files_without_changing_process_state() {
        let original = std::env::current_dir().expect("current directory");
        let workspace = TestWorkspace::new().expect("test workspace");

        workspace
            .write("nested/input.txt", b"fixture\n")
            .expect("write fixture");

        assert_eq!(
            workspace.read("nested/input.txt").expect("read fixture"),
            b"fixture\n"
        );
        assert_eq!(
            std::env::current_dir().expect("current directory"),
            original
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_a_link_that_behaves_as_its_own_script() {
        use std::{
            fs,
            io::Write as _,
            os::unix::fs::{MetadataExt as _, PermissionsExt as _},
            process::{Command, Stdio},
        };

        // Where links to the shared script work, wherever `TMPDIR` is.
        let tests = std::env::current_exe().expect("test executable");
        let root = tempfile::tempdir_in(tests.parent().expect("folder")).expect("root");
        let run = |path: &Path| {
            let mut child = Command::new(path) // lint-subprocess-via-runner: ok test-only script under test
                .args(["a b", "c"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("start");
            let mut input = child.stdin.take().expect("input");
            input.write_all(b"in\n").expect("write input");
            drop(input);
            let output = child.wait_with_output().expect("end");
            let said = String::from_utf8(output.stdout).expect("text");
            (output.status.code(), said)
        };
        let shell = "#!/bin/sh\nread -r line\necho \"$0|$#|$1|$line\"\nexit 7\n";
        let python = "#!/usr/bin/env python3\nimport sys\ndef said():\n    return sys.stdin.readline().strip()\nprint(sys.argv[0], len(sys.argv) - 1, sys.argv[1], said(), sep=\"|\")\nsys.exit(7)\n";
        for (name, script) in [("shell", shell), ("python", python)] {
            let (one, two) = (root.path().join(name), root.path().join("other"));
            write_program(&one, script);
            assert_eq!(program_text(&one), script);
            let mode = fs::metadata(&one).expect("program").permissions().mode();
            assert_eq!(mode & 0o777, 0o555);
            let said = format!("{}|2|a b|in\n", one.display());
            assert_eq!(run(&one), (Some(7), said));

            rename_program(&one, &two);
            write_program(&one, script);
            let inode = |path: &Path| fs::metadata(path).expect("program").ino();
            assert_eq!(inode(&one), inode(&two));
            let said = format!("{}|2|a b|in\n", two.display());
            assert_eq!(run(&two), (Some(7), said));

            // A name that another link has is replaced, and the old one is gone.
            let third = root.path().join("third");
            write_program(&third, &script.replace('7', "6"));
            rename_program(&third, &two);
            assert!(!third.exists());
            rename_program(&two, &two);
            assert_eq!(run(&two).0, Some(6));
            write_program(&two, script);

            // A new script in its place is a new text, and changes no other.
            let changed = script.replace('7', "8");
            write_program(&one, &changed);
            assert_eq!(inode(&one), inode(&two));
            assert_eq!((run(&one).0, run(&two).0), (Some(8), Some(7)));

            // An updated program is a new file.
            replace_program(&one, &script.replace('7', "9"));
            assert_ne!(inode(&one), inode(&two));
            assert_eq!((run(&one).0, run(&two).0), (Some(9), Some(7)));

            // A copy for another file system reads its text too.
            fs::remove_file(&one).expect("remove");
            copy_shared(&two, &one);
            assert_ne!(inode(&one), inode(&two));
            assert_eq!(run(&one).0, Some(9));
            write_program(&one, &changed);
            assert_eq!(run(&one).0, Some(8));
            fs::remove_file(&two).expect("remove");
        }
    }

    /// Children forked meanwhile hold this process's open files until they exec, and
    /// Linux alone refuses to run a file that one of them has open for writing.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_program_runs_while_other_threads_start_some() {
        use std::{
            fs,
            os::unix::{fs::MetadataExt as _, process::CommandExt as _},
            process::Command,
            sync::atomic::{AtomicBool, Ordering},
        };

        let root = tempfile::tempdir().expect("root");
        let own = fs::metadata(root.path()).expect("root").uid();
        let ended = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !ended.load(Ordering::Relaxed) {
                        // std forks for a user id. A launch that fails costs least.
                        assert!(Command::new("no-such-program").uid(own).spawn().is_err()); // lint-subprocess-via-runner: ok test-only forks beside the script under test
                    }
                });
            }
            let run = |index: i32| {
                let path = root.path().join(format!("program-{index}"));
                replace_program(&path, &format!("#!/bin/sh\nexit {index}\n"));
                let status = Command::new(&path).status(); // lint-subprocess-via-runner: ok test-only script under test
                status.map(|status| status.code())
            };
            let ends: Vec<_> = (0..40).map(run).collect();
            ended.store(true, Ordering::Relaxed);
            for (index, end) in (0..40).zip(ends) {
                assert_eq!(end.expect("it runs"), Some(index));
            }
        });
    }

    /// However a program for `/bin/sh` is started, that shell's own rules hold.
    #[cfg(unix)]
    #[test]
    fn a_program_for_sh_runs_as_sh_runs_it() {
        use std::process::Command;

        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("fake");
        let script = r#"#!/bin/sh
echo -n 'a\tb\c'
echo "$0|$#|$1|$-"
set -o
kept=1 :
echo "${kept-lost}"
alias seen=ls
alias seen
"#;
        write_program(&path, script);
        let said = |command: &mut Command| {
            let output = command.arg("a b").output().expect("start");
            (output.status.code(), output.stdout, output.stderr)
        };
        let by_path = said(&mut Command::new(&path)); // lint-subprocess-via-runner: ok test-only script under test
        // `$0` is the same: the shared script reads the text beside this path.
        let by_sh = said(Command::new("/bin/sh").arg(&path)); // lint-subprocess-via-runner: ok test-only script under test
        assert_eq!(by_path, by_sh);
        assert_eq!(by_path.0, Some(0));
    }

    #[cfg(unix)]
    #[test]
    #[should_panic(expected = "read a program's text by program_text")]
    fn a_program_made_of_the_shared_script_is_refused() {
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("fake");
        write_program(&path, "#!/bin/sh\nexit 7\n");
        let shared = std::fs::read_to_string(&path).expect("shared script");
        write_program(&path, &format!("#!/bin/sh\nenv\n{shared}"));
    }

    /// A script with its own text is one file for all its places. Another one in
    /// its place, or in the place of a link to a built program, changes neither.
    #[cfg(unix)]
    #[test]
    fn an_installed_script_is_shared_and_replaced_without_writing_through_a_link() {
        use std::{
            fs,
            os::unix::fs::{MetadataExt as _, PermissionsExt as _},
            process::Command,
        };

        // Where links to the shared script work, wherever `TMPDIR` is.
        let tests = std::env::current_exe().expect("test executable");
        let root = tempfile::tempdir_in(tests.parent().expect("folder")).expect("root");
        let [built, one, two] = ["built", "one", "two"].map(|name| root.path().join(name));
        let script = "#!/bin/sh\necho \"${0##*/}\"\n";
        // Writable, so that a write through the link would show.
        fs::write(&built, "built").expect("built program");
        fs::set_permissions(&built, fs::Permissions::from_mode(0o755)).expect("mode");
        crate::link_program(&built, &one).expect("link");
        let state = |path: &Path| {
            let file = fs::symlink_metadata(path).expect("file");
            (file.ino(), fs::read_to_string(path).expect("text"))
        };
        let before = state(&built);
        for path in [&one, &two] {
            install_script(path, script);
        }
        assert_eq!(state(&built), before);
        assert_eq!(state(&one), state(&two));
        assert_eq!(state(&one).1, script);
        assert!(!root.path().join("one.text").exists());
        let output = Command::new(&one) // lint-subprocess-via-runner: ok test-only script under test
            .output()
            .expect("start");
        assert_eq!(output.stdout, b"one\n");

        let kept = state(&two);
        install_script(&one, "#!/bin/sh\nexit 3\n");
        assert_eq!(state(&one).1, "#!/bin/sh\nexit 3\n");
        assert_eq!(state(&two), kept);
        let mode = fs::metadata(&two).expect("shared script").permissions();
        assert_eq!(mode.mode() & 0o777, 0o555);
    }

    #[test]
    fn workspace_rejects_escape_and_absolute_paths() {
        let workspace = TestWorkspace::new().expect("test workspace");
        for path in [Path::new("../escape"), workspace.root()] {
            assert_eq!(
                workspace
                    .path(path)
                    .expect_err("unsafe path must fail")
                    .kind(),
                ErrorKind::InvalidInput
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn workspace_rejects_symlinked_ancestors() {
        use std::os::unix::fs::symlink;

        let workspace = TestWorkspace::new().expect("test workspace");
        let outside = tempfile::tempdir().expect("outside workspace");
        symlink(outside.path(), workspace.root().join("linked")).expect("fixture symlink");

        assert_eq!(
            workspace
                .write("linked/escape.txt", b"escape")
                .expect_err("symlink escape must fail")
                .kind(),
            ErrorKind::InvalidInput
        );
        assert!(!outside.path().join("escape.txt").exists());
    }
}
