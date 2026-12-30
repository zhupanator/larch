//! Runs a command in the test's thread, as [`output`] says.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::OsString,
    io::{self, Cursor, Read, Write},
    os::unix::process::ExitStatusExt as _,
    path::PathBuf,
    process::{Command, ExitCode, ExitStatus, Output},
};

use clap::{CommandFactory as _, FromArgMatches as _};

use crate::Cli;

/// What one command reads and has written.
struct Scope {
    arguments: Vec<OsString>,
    environment: BTreeMap<OsString, OsString>,
    folder: PathBuf,
    input: Cursor<Vec<u8>>,
    output: Vec<u8>,
    errors: Vec<u8>,
}

thread_local! {
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

/// `inside` on the thread's scope, or `outside` where no command runs in one.
fn scoped<T>(inside: impl FnOnce(&mut Scope) -> T, outside: impl FnOnce() -> T) -> T {
    SCOPE.with_borrow_mut(|scope| scope.as_mut().map_or_else(outside, inside))
}

/// Run the `larch` command that `command` describes in this thread, not as a
/// program, and return what the program would have.
///
/// The command gets the arguments, folder and variables set on `command` and
/// `input`, and nothing of the test's own environment. Arguments that Clap
/// refuses, help and signals end a process, so they need the real program.
pub fn output(command: &Command, input: &[u8]) -> Output {
    let arguments: Vec<OsString> = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(ToOwned::to_owned)
        .collect();
    let matches = Cli::command()
        .try_get_matches_from(&arguments)
        .expect("arguments Clap accepts");
    let cli = Cli::from_arg_matches(&matches).expect("matches of the same command");
    // The guard reads this variable of the process itself.
    assert!(
        !crate::forge_guard::forge_scoped(&cli.domain)
            || command
                .get_envs()
                .all(|(name, _)| name != larch_core::env::LARCH_GITLAB_HOST),
        "a command that first looks at the folder's forge needs the real program for this variable"
    );
    let scope = Scope {
        arguments,
        environment: changed(BTreeMap::new(), command),
        folder: command
            .get_current_dir()
            .expect("a folder set for the command")
            .to_owned(),
        input: Cursor::new(input.to_vec()),
        output: Vec::new(),
        errors: Vec::new(),
    };
    let outer = SCOPE.replace(Some(scope));
    let code = crate::guarded(cli, larch_adapters::build_metadata());
    let scope = SCOPE.replace(outer).expect("the scope set above");
    let code = (0..=u8::MAX)
        .find(|value| ExitCode::from(*value) == code)
        .expect("an exit code of one byte");
    Output {
        status: ExitStatus::from_raw(i32::from(code) << 8),
        stdout: scope.output,
        stderr: scope.errors,
    }
}

/// `environment` with what is set and removed on `command`.
fn changed(
    mut environment: BTreeMap<OsString, OsString>,
    command: &Command,
) -> BTreeMap<OsString, OsString> {
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => environment.insert(name.to_owned(), value.to_owned()),
            None => environment.remove(name),
        };
    }
    environment
}

/// As the one outside the tests, but where a command runs in the test's thread
/// and starts its own program again, that runs there too: with the variables it
/// inherits, those that `command` changes, and no input.
pub fn nested_output(command: &mut Command) -> io::Result<Output> {
    let inherited = SCOPE.with_borrow(|scope| {
        let scope = scope.as_ref()?;
        assert_eq!(
            command.get_program(),
            scope.arguments[0],
            "a case that starts another program needs the real larch"
        );
        Some((scope.environment.clone(), scope.folder.clone()))
    });
    let Some((environment, folder)) = inherited else {
        return command.output();
    };
    let mut nested = Command::new(command.get_program()); // lint-subprocess-via-runner: ok it only describes a command
    nested
        .args(command.get_args())
        .envs(changed(environment, command))
        .current_dir(command.get_current_dir().unwrap_or(&folder));
    Ok(output(&nested, b""))
}

pub fn print(text: &str) {
    scoped(
        |scope| scope.output.extend_from_slice(text.as_bytes()),
        || std::print!("{text}"),
    );
}

pub fn eprint(text: &str) {
    scoped(
        |scope| scope.errors.extend_from_slice(text.as_bytes()),
        || std::eprint!("{text}"),
    );
}

/// The command's standard input.
pub struct Input;

pub const fn stdin() -> Input {
    Input
}

impl Input {
    pub const fn lock(self) -> Self {
        self
    }
}

impl Read for Input {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = scoped(|scope| Some(scope.input.read(buffer)), || None);
        read.unwrap_or_else(|| io::stdin().read(buffer))
    }
}

/// The command's standard output.
pub struct Out;

pub const fn stdout() -> Out {
    Out
}

impl Out {
    pub const fn lock(self) -> Self {
        self
    }
}

impl Write for Out {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        scoped(
            |scope| scope.output.write(bytes),
            || io::stdout().write(bytes),
        )
    }

    fn flush(&mut self) -> io::Result<()> {
        scoped(|_| Ok(()), || io::stdout().flush())
    }
}

/// The command's error output.
pub struct Errors;

pub const fn stderr() -> Errors {
    Errors
}

impl Write for Errors {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        scoped(
            |scope| scope.errors.write(bytes),
            || io::stderr().write(bytes),
        )
    }

    fn flush(&mut self) -> io::Result<()> {
        scoped(|_| Ok(()), || io::stderr().flush())
    }
}

/// The part of `std::env` that commands use.
pub mod env {
    use std::{
        env::{self, VarError},
        ffi::{OsStr, OsString},
        io,
        path::PathBuf,
    };

    pub use std::env::{current_exe, split_paths};

    use super::scoped;

    pub fn args_os() -> std::vec::IntoIter<OsString> {
        scoped(|scope| scope.arguments.clone(), || env::args_os().collect()).into_iter()
    }

    pub fn var_os(name: impl AsRef<OsStr>) -> Option<OsString> {
        let name = name.as_ref();
        scoped(
            |scope| scope.environment.get(name).cloned(),
            || env::var_os(name),
        )
    }

    pub fn var(name: impl AsRef<OsStr>) -> Result<String, VarError> {
        var_os(name)
            .ok_or(VarError::NotPresent)?
            .into_string()
            .map_err(VarError::NotUnicode)
    }

    pub fn vars_os() -> std::vec::IntoIter<(OsString, OsString)> {
        scoped(
            |scope| scope.environment.clone().into_iter().collect::<Vec<_>>(),
            || env::vars_os().collect(),
        )
        .into_iter()
    }

    pub fn vars() -> impl Iterator<Item = (String, String)> {
        vars_os().map(|(name, value)| {
            let text = |value: OsString| value.into_string().expect("a UTF-8 variable");
            (text(name), text(value))
        })
    }

    /// As `std` finds it on Unix.
    pub fn temp_dir() -> PathBuf {
        var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
    }

    pub fn current_dir() -> io::Result<PathBuf> {
        scoped(|scope| Ok(scope.folder.clone()), env::current_dir)
    }
}
