//! Starts one test as `isolation/run-test.sh` does, without a shell: the shards on
//! GitHub start thousands (#10056, `docs/rust-testing.md`, "The environment of a test").
//!
//! `run-test <isolation folder> <test program> [<argument>...]`. Both runners follow
//! `isolation/environment.txt`. This one has no way to start a test without all of it:
//! no live test, no `cargo run`, no count of the starts. It removes nothing either. A
//! shard's machine ends with the job.
//!
//! The shard compiles it alone, so it needs nothing but the standard library.

use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    fs,
    hash::{BuildHasher as _, RandomState},
    io::{self, ErrorKind},
    os::unix::{
        ffi::OsStrExt as _,
        fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _},
        process::CommandExt as _,
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

/// Without these a list has lost a part, and protects no one.
const NEEDED: [&str; 3] = ["USER", "LOGNAME", "LARCH_TEST_ISOLATED"];

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1);
    let (Some(isolation), Some(program)) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: run-test <isolation folder> <test program> [<argument>...]");
        return ExitCode::FAILURE;
    };
    let caller = env::vars_os().collect();
    let environment = match isolate(Path::new(&isolation), &caller) {
        Ok(environment) => environment,
        Err(why) => {
            eprintln!("run-test: {why}, so no test is started");
            return ExitCode::FAILURE;
        }
    };
    let error = Command::new(&program) // lint-subprocess-via-runner: ok it starts the test that Cargo names
        .args(arguments)
        .env_clear()
        .envs(environment)
        .exec(); // lint-subprocess-via-runner: ok it becomes that test
    eprintln!("run-test: {}: {error}", program.display());
    ExitCode::FAILURE
}

type Environment = BTreeMap<OsString, OsString>;

/// Make the folders of the list, and give the environment that it describes.
fn isolate(isolation: &Path, caller: &Environment) -> Result<Environment, String> {
    // The recorder of the starts is `run-test.sh`'s.
    if caller.contains_key(OsStr::new("LARCH_COUNT_STARTS")) {
        return Err("only run-test.sh counts the starts".to_owned());
    }
    let isolation = isolation
        .canonicalize()
        .map_err(|error| format!("{}: {error}", isolation.display()))?;
    if isolation.as_os_str().as_bytes().contains(&b':') {
        return Err("the path of the checkout has a colon".to_owned());
    }
    let file = isolation.join("environment.txt");
    let list = fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
    let marks = Marks::new(&isolation, caller)?;
    let mut environment = Environment::new();
    let (mut keeps, mut drops) = (Vec::new(), Vec::new());
    let (mut new_home, mut owned, mut ended) = (None, None, false);
    for line in list.split('\n').map(|line| line.trim_matches(' ')) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let refused = || format!("{}: not a line: `{line}`", file.display());
        if ended || line.contains(|sign: char| sign.is_ascii_control()) {
            return Err(refused());
        }
        if line == "end" {
            ended = true;
            continue;
        }
        let (verb, rest) = line.split_once(' ').ok_or_else(refused)?;
        let rest = rest.trim_start_matches(' ');
        match verb {
            "own" | "new" => {
                let (mode, folder) = rest.split_once(' ').ok_or_else(refused)?;
                let mode = u32::from_str_radix(mode, 8).map_err(|_| refused())?;
                let folder = PathBuf::from(marks.expand(folder)?);
                if verb == "own" {
                    own_folder(&folder, mode, marks.user)?;
                    owned = Some(folder);
                } else {
                    new_folder(&folder, mode)?;
                    new_home = Some(folder);
                }
            }
            "need" | "run" => there(Path::new(&marks.expand(rest)?), verb == "run", marks.user)?,
            "set" => {
                let (name, value) = rest.split_once(' ').unwrap_or((rest, ""));
                let capital = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
                if name.is_empty() || !name.bytes().all(capital) {
                    return Err(refused());
                }
                environment.insert(name.into(), marks.expand(value)?);
            }
            "keep" | "drop"
                if !rest.is_empty() && rest.bytes().all(|b| in_name(b) || b == b'*') =>
            {
                if verb == "keep" {
                    &mut keeps
                } else {
                    &mut drops
                }
                .push(rest);
            }
            _ => return Err(refused()),
        }
    }
    let incomplete = |what: &str| Err(format!("{}: {what}", file.display()));
    if !ended {
        return incomplete("its end is missing");
    }
    let folder = |name: &str| environment.get(OsStr::new(name)).map(PathBuf::from);
    if new_home.is_none() || folder("HOME") != new_home {
        return incomplete("it gives no home of its own");
    }
    if owned.is_none() || folder("LARCH_TEST_RUN_FOLDER") != owned {
        return incomplete("it gives no folder for the tests' files");
    }
    let mut first = isolation.join("bin").into_os_string();
    first.push(":");
    let path = environment.get(OsStr::new("PATH"));
    if !path.is_some_and(|path| {
        path.len() > first.len() && path.as_bytes().starts_with(first.as_bytes())
    }) {
        return incomplete("PATH doesn't start with the stand-ins");
    }
    if let Some(name) = NEEDED
        .iter()
        .find(|name| !environment.contains_key(OsStr::new(name)))
    {
        return incomplete(&format!("it doesn't set {name}"));
    }
    if keeps.is_empty() || drops.is_empty() {
        return incomplete("it keeps or drops nothing");
    }
    pass_on(caller, &keeps, &drops, &mut environment);
    Ok(environment)
}

/// Add what the caller has, the list keeps and nothing has set.
fn pass_on(caller: &Environment, keeps: &[&str], drops: &[&str], environment: &mut Environment) {
    for (name, value) in caller {
        // No shell can use a variable with another name.
        let Some(text) = name.to_str().filter(|name| is_name(name)) else {
            continue;
        };
        let named = |patterns: &[&str]| patterns.iter().any(|pattern| matches(pattern, text));
        if named(keeps) && !named(drops) && !environment.contains_key(name) {
            environment.insert(name.clone(), value.clone());
        }
    }
}

const fn in_name(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_name(name: &str) -> bool {
    name.bytes().all(in_name) && !name.starts_with(|first: char| first.is_ascii_digit())
}

/// Whether the whole name fits the pattern, in which `*` stands for any text.
fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((start, rest)) => name.strip_prefix(start).is_some_and(|name| {
            (0..=name.len()).any(|at| name.get(at..).is_some_and(|name| matches(rest, name)))
        }),
    }
}

/// What the marks of the list stand for.
struct Marks {
    values: [(&'static str, OsString); 8],
    /// The number of this process's user.
    user: u32,
}

impl Marks {
    fn new(isolation: &Path, caller: &Environment) -> Result<Self, String> {
        let given = |name: &str| {
            caller
                .get(OsStr::new(name))
                .filter(|value| !value.is_empty())
        };
        let homes = isolation
            .ancestors()
            .nth(3)
            .filter(|checkout| isolation == checkout.join("crates/larch-test-support/isolation"))
            .ok_or_else(|| format!("{}: not the folder of a checkout", isolation.display()))?
            .join("target/test-home");
        directory(&homes)?;
        let path = given("PATH").ok_or("PATH is not set")?.clone();
        // `exec` keeps the pid, so the clean-up sees by the name whether the test lives.
        let pid = std::process::id();
        let process = format!("{pid}-{}", RandomState::new().hash_one(pid));
        // The standard library doesn't tell the user, but whose a new folder is.
        let probe = homes.join(&process);
        new_folder(&probe, 0o700)?;
        let user =
            fs::metadata(&probe).and_then(|made| fs::remove_dir(&probe).map(|()| made.uid()));
        let user = user.map_err(|error| format!("{}: {error}", probe.display()))?;
        let temporary = given("TMPDIR").map_or_else(|| "/tmp".into(), PathBuf::from);
        let usual = |name: &str, folder: &str| {
            given(name).cloned().unwrap_or_else(|| {
                let mut usual = given("HOME").cloned().unwrap_or_default();
                usual.push(folder);
                usual
            })
        };
        let values = [
            (
                "runs",
                temporary.join(format!("larch-test-runs-{user}")).into(),
            ),
            ("isolation", isolation.into()),
            ("homes", homes.into()),
            ("process", process.into()),
            ("pid", pid.to_string().into()),
            ("path", path),
            ("cargo", usual("CARGO_HOME", "/.cargo")),
            ("rustup", usual("RUSTUP_HOME", "/.rustup")),
        ];
        Ok(Self { values, user })
    }

    fn expand(&self, text: &str) -> Result<OsString, String> {
        let mut expanded = OsString::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once('@') {
            let (mark, after) = after
                .split_once('@')
                .ok_or_else(|| format!("a mark without its end in `{text}`"))?;
            let (_, value) = self
                .values
                .iter()
                .find(|(name, _)| *name == mark)
                .ok_or_else(|| format!("nothing stands for @{mark}@"))?;
            expanded.push(before);
            expanded.push(value);
            rest = after;
        }
        expanded.push(rest);
        Ok(expanded)
    }
}

fn new_folder(folder: &Path, mode: u32) -> Result<(), String> {
    fs::DirBuilder::new()
        .mode(mode)
        .create(folder)
        .and_then(|()| set_mode(folder, mode))
        .map_err(|error| format!("{}: {error}", folder.display()))
}

/// The umask took its part of the mode of a new folder.
fn set_mode(folder: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(folder, fs::Permissions::from_mode(mode))
}

/// That the file is there, and can be started if a test finds it on its `PATH`.
fn there(file: &Path, start: bool, user: u32) -> Result<(), String> {
    let wrong = |error| format!("{}: {error}", file.display());
    let found = fs::metadata(file).map_err(wrong)?;
    // The bit for everybody, where the file is another's.
    let bit = if found.uid() == user { 0o100 } else { 0o001 };
    if !found.is_file() || (start && found.mode() & bit == 0) {
        return Err(format!("{} can't be used", file.display()));
    }
    fs::File::open(file).map(drop).map_err(wrong)
}

/// Make the folder unless it is there. It has to be this user's, and no symlink:
/// others can write beside it.
fn own_folder(folder: &Path, mode: u32, user: u32) -> Result<(), String> {
    let wrong = |error| format!("{}: {error}", folder.display());
    match fs::DirBuilder::new().mode(mode).create(folder) {
        Ok(()) => set_mode(folder, mode).map_err(wrong)?,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(wrong(error)),
    }
    directory(folder)?;
    let owner = fs::symlink_metadata(folder)
        .map_err(|error| format!("{}: {error}", folder.display()))?
        .uid();
    if owner == user {
        Ok(())
    } else {
        Err(format!(
            "{} must be a directory of your own",
            folder.display()
        ))
    }
}

/// Make the directory and those above it unless it is there. A symlink is refused.
fn directory(folder: &Path) -> Result<(), String> {
    match fs::symlink_metadata(folder) {
        Ok(found) if found.is_dir() => Ok(()),
        Ok(_) => Err(format!(
            "{} must be a directory, not a symlink or a file",
            folder.display()
        )),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))
        }
        Err(error) => Err(format!("{}: {error}", folder.display())),
    }
}
