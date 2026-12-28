//! The git of a whole run (#10060). The installed `git` runs a command the
//! first time that this process meets it in repositories of this content, and
//! what it printed and left there is recorded. The next time, in a copy of the
//! same repositories, the record is written out and nothing starts. So no
//! answer is made up: each is what git did to the same bytes. A merge, a
//! linked worktree and every command not in [`RECORDED`] always runs git.
use super::{super::review_cli::review_cli_tests::programs::Programs, served::GIT};
use larch_core::{
    ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessFuture, ProcessOutput,
    ProcessRequest, ProcessStatus,
};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, LazyLock, Mutex, OnceLock},
};

/// The commands whose whole effect is in the repositories they name.
const RECORDED: [&str; 13] = [
    "add",
    "branch",
    "checkout",
    "clone",
    "commit",
    "config",
    "diff",
    "fetch",
    "merge-base",
    "push",
    "remote",
    "rev-list",
    "rev-parse",
];

/// The commands that read or change the served repositories too.
const SERVED: [&str; 3] = ["clone", "fetch", "push"];

/// A file by its path: its mode and bytes, `None` for a folder. An object is
/// named by its content, so it is kept without its bytes until it is recorded.
type Tree = BTreeMap<String, Option<(u32, Vec<u8>)>>;

/// The arguments, the repository, and the served ones by name.
type Asked = (Vec<String>, Tree, BTreeMap<String, Tree>);

#[derive(Clone, Default)]
pub struct Said {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// What git said, and each tree's new and removed paths.
#[derive(Default)]
struct Did {
    said: Said,
    repository: Change,
    served: BTreeMap<String, Change>,
}

#[derive(Default)]
struct Change {
    written: Tree,
    removed: Vec<String>,
}

type Record = Arc<OnceLock<Did>>;

static RECORDS: LazyLock<Mutex<HashMap<Asked, Record>>> = LazyLock::new(Mutex::default);

/// Paths of one run, written as tokens in what is recorded.
struct Places(Vec<(String, &'static str)>);

impl Places {
    fn of(repository: &Path, scratch: &Path) -> Self {
        let mut places = Vec::new();
        for (path, real, given) in [
            (repository, "@REAL-REPOSITORY@", "@REPOSITORY@"),
            (scratch, "@REAL-SCRATCH@", "@SCRATCH@"),
        ] {
            // The real path of a temporary folder on macOS ends in the given one.
            if let Ok(resolved) = fs::canonicalize(path) {
                places.push((resolved.display().to_string(), real));
            }
            places.push((path.display().to_string(), given));
        }
        Self(places)
    }

    fn hide(&self, text: &str) -> String {
        self.0.iter().fold(text.to_owned(), |text, (path, token)| {
            text.replace(path, token)
        })
    }

    fn show(&self, text: &str) -> String {
        self.0.iter().fold(text.to_owned(), |text, (path, token)| {
            text.replace(token, path)
        })
    }
}

/// Whether the file `name` of a git folder can hold a path of the run.
fn names_paths(name: &str) -> bool {
    matches!(name, "config" | "FETCH_HEAD")
}

/// The path within the git folder, if `path` of a repository is in it.
fn in_git(path: &str, bare: bool) -> Option<&str> {
    if bare {
        Some(path)
    } else {
        path.strip_prefix(".git/")
    }
}

/// What holds a date, belongs to larch's staging, or is only a sample.
fn left_out(path: &str, bare: bool) -> bool {
    in_git(path, bare)
        .is_some_and(|name| matches!(name, "logs" | "hooks" | "scratch" | "description"))
}

/// An index without the dates, sizes and inodes of its files, as `git
/// read-tree` leaves it, and without its checksum: git then compares the
/// contents. None for a version this doesn't read.
fn undated(mut index: Vec<u8>) -> Option<Vec<u8>> {
    let number = |bytes: &[u8]| u32::from_be_bytes(bytes.try_into().expect("four bytes"));
    if index.get(..4)? != b"DIRC" || number(index.get(4..8)?) != 2 {
        return None;
    }
    let mut at = 12;
    for _ in 0..number(&index[8..12]) {
        index.get_mut(at..at + 24)?.fill(0);
        index.get_mut(at + 28..at + 40)?.fill(0);
        let name = index.get(at + 62..)?.iter().position(|byte| *byte == 0)?;
        at += (62 + name + 8) / 8 * 8;
    }
    let end = index.len().checked_sub(20)?;
    index[end..].fill(0);
    Some(index)
}

/// The tree at `root`, empty when there is none; `None` for one that isn't
/// recorded: it holds a link, or an index of another version.
fn read(root: &Path, bare: bool, places: &Places) -> Option<Tree> {
    let mut tree = Tree::new();
    let mut pending = vec![String::new()];
    while let Some(folder) = pending.pop() {
        let Ok(entries) = fs::read_dir(root.join(&folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().into_string().ok()?;
            let path = if folder.is_empty() {
                name
            } else {
                format!("{folder}/{name}")
            };
            if left_out(&path, bare) {
                continue;
            }
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                tree.insert(path.clone(), None);
                pending.push(path);
                continue;
            }
            if !kind.is_file() {
                return None;
            }
            let mode = entry.metadata().ok()?.permissions().mode() & 0o777;
            let bytes = match in_git(&path, bare) {
                Some(name) if name.starts_with("objects/") => Vec::new(),
                Some("index") => undated(fs::read(entry.path()).ok()?)?,
                Some(name) if names_paths(name) => places
                    .hide(&fs::read_to_string(entry.path()).ok()?)
                    .into_bytes(),
                _ => fs::read(entry.path()).ok()?,
            };
            tree.insert(path, Some((mode, bytes)));
        }
    }
    Some(tree)
}

/// What `after`, now at `root`, has that `before` had not.
fn change(root: &Path, bare: bool, before: &Tree, after: Tree) -> Change {
    let removed = before
        .keys()
        .rev()
        .filter(|path| !after.contains_key(*path))
        .cloned()
        .collect();
    let mut written = Tree::new();
    for (path, mut file) in after {
        if before.get(&path) == Some(&file) {
            continue;
        }
        if let Some((_, bytes)) = &mut file
            && in_git(&path, bare).is_some_and(|name| name.starts_with("objects/"))
        {
            *bytes = fs::read(root.join(&path)).expect("object");
        }
        written.insert(path, file);
    }
    Change { written, removed }
}

/// Make the recorded `change` at `root`.
fn make(root: &Path, bare: bool, change: &Change, places: &Places) {
    for path in &change.removed {
        let path = root.join(path);
        if path.is_dir() {
            fs::remove_dir_all(path).expect("removed folder");
        } else {
            fs::remove_file(path).expect("removed file");
        }
    }
    for (path, file) in &change.written {
        let at = root.join(path);
        let Some((mode, bytes)) = file else {
            fs::create_dir_all(at).expect("folder");
            continue;
        };
        if at.exists() {
            fs::remove_file(&at).expect("old file");
        }
        if in_git(path, bare).is_some_and(names_paths) {
            let text = std::str::from_utf8(bytes).expect("text");
            fs::write(&at, places.show(text)).expect("file");
        } else {
            fs::write(&at, bytes).expect("file");
        }
        fs::set_permissions(&at, fs::Permissions::from_mode(*mode)).expect("mode");
    }
}

/// Run the installed `git`, with no upkeep of its own and fixed dates, so that
/// the same change is the same commit in every run.
fn start(directory: &Path, arguments: &[String]) -> Said {
    let mut command = Command::new(&*GIT); // lint-subprocess-via-runner: ok test-only git in the whole run's local clones
    command.current_dir(directory).args(arguments);
    for (name, value) in [
        ("GIT_AUTHOR_DATE", "2001-02-03T04:05:06Z"),
        ("GIT_COMMITTER_DATE", "2001-02-03T04:05:06Z"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_EDITOR", "true"),
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "maintenance.auto"),
        ("GIT_CONFIG_VALUE_0", "false"),
        ("GIT_CONFIG_KEY_1", "receive.autogc"),
        ("GIT_CONFIG_VALUE_1", "false"),
    ] {
        command.env(name, value);
    }
    let output = command.output().expect("git");
    Said {
        code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

/// `git <arguments>` in `directory` of the run whose folder is `scratch`.
pub fn git_in(scratch: &Path, directory: &Path, arguments: &[String]) -> Said {
    recorded(scratch, directory, arguments).unwrap_or_else(|| start(directory, arguments))
}

/// [`git_in`] by the record; `None` where the command isn't recorded.
fn recorded(scratch: &Path, directory: &Path, arguments: &[String]) -> Option<Said> {
    // Options before the command: `-c <name>=<value>`.
    let mut at = 0;
    while arguments.get(at).is_some_and(|word| word == "-c") {
        at += 2;
    }
    let command = arguments.get(at)?.as_str();
    if !RECORDED.contains(&command) {
        return None;
    }
    let mut asked = arguments.to_vec();
    let repository = if command == "clone" {
        // The folder's name is the run's own, and it is empty or not there.
        let target = asked.last_mut()?;
        directory.join(std::mem::replace(target, "@TARGET@".to_owned()))
    } else {
        directory.to_path_buf()
    };
    let bare = asked.iter().any(|word| word == "--bare") || repository.join("HEAD").is_file();
    if command != "clone" && !bare && !repository.join(".git").is_dir() {
        return None;
    }
    let places = Places::of(&repository, scratch);
    let asked: Vec<String> = asked.iter().map(|word| places.hide(word)).collect();
    let served_roots: Vec<(String, PathBuf)> = if SERVED.contains(&command) {
        fs::read_dir(scratch.join("served"))
            .ok()?
            .flatten()
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    entry.path(),
                )
            })
            .filter(|(name, path)| {
                Path::new(name).extension().is_some_and(|end| end == "git") && *path != repository
            })
            .collect()
    } else {
        Vec::new()
    };
    let trees = || -> Option<(Tree, BTreeMap<String, Tree>)> {
        let served = served_roots
            .iter()
            .map(|(name, root)| Some((name.clone(), read(root, true, &places)?)))
            .collect::<Option<_>>()?;
        Some((read(&repository, bare, &places)?, served))
    };
    let (before, served_before) = trees()?;
    let record = RECORDS
        .lock()
        .expect("records")
        .entry((asked, before.clone(), served_before.clone()))
        .or_default()
        .clone();
    let mut ran = false;
    let did = record.get_or_init(|| {
        ran = true;
        let said = start(directory, arguments);
        let (after, served_after) = trees().expect("a repository that git left readable");
        let hide = |bytes: &[u8]| places.hide(&String::from_utf8_lossy(bytes)).into_bytes();
        Did {
            said: Said {
                code: said.code,
                stdout: hide(&said.stdout),
                stderr: hide(&said.stderr),
            },
            repository: change(&repository, bare, &before, after),
            served: served_after
                .into_iter()
                .map(|(name, after)| {
                    let root = scratch.join("served").join(&name);
                    let change = change(&root, true, &served_before[&name], after);
                    (name, change)
                })
                .collect(),
        }
    });
    if !ran {
        fs::create_dir_all(&repository).expect("repository");
        make(&repository, bare, &did.repository, &places);
        for (name, change) in &did.served {
            make(&scratch.join("served").join(name), true, change, &places);
        }
    }
    let show = |bytes: &[u8]| places.show(&String::from_utf8_lossy(bytes)).into_bytes();
    Some(Said {
        code: did.said.code,
        stdout: show(&did.said.stdout),
        stderr: show(&did.said.stderr),
    })
}

/// What starts a whole run's programs: git by the record, the panel's by
/// `panel`.
pub struct Started {
    pub scratch: PathBuf,
    pub panel: Arc<Programs>,
    pub real: larch_adapters::TokioProcessRunner,
}

impl ExternalProcessRunner for Started {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        match request.program() {
            ExternalProgram::Vendor(_) => return self.panel.run(request, cancellation),
            ExternalProgram::Git(_) => {}
            _ => return self.real.run(request, cancellation),
        }
        // A git folder given by the environment, or an input, isn't recorded.
        let named = request
            .environment()
            .iter()
            .any(|(key, _)| *key == larch_core::ChildEnvironment::GitDir);
        let mut words = Vec::new();
        request.program().append_fixed_arguments(&mut words);
        words.extend_from_slice(request.arguments());
        let arguments: Option<Vec<String>> = words
            .iter()
            .map(|word| word.to_str().map(str::to_owned))
            .collect();
        if !named
            && request.stdin().is_empty()
            && let Some(arguments) = arguments
            && let Some(said) = recorded(&self.scratch, request.working_directory(), &arguments)
        {
            let status = ProcessStatus::new(said.code == Some(0), said.code);
            let output = ProcessOutput::new(status, said.stdout, said.stderr, false, false);
            return Box::pin(async move { Ok(output) });
        }
        self.real.run(request, cancellation)
    }
}
