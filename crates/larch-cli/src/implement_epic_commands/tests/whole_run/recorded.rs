//! The git of a whole run (#10060, #10146). No scenario starts `git`: each
//! command is answered by what the installed `git` once said and wrote for the
//! same request ([`super::stored_answers`]), which is written out here. A
//! request is the words of the command and the repositories, or the part of
//! them that it reads ([`read_by`]), so no answer is made up. While the answers
//! are collected, `git` runs for every request, so two answers to one show.
use super::{
    super::review_cli::review_cli_tests::programs::Programs,
    served::GIT,
    stored_answers::{Request, answer, collect, collecting},
};
use crate::implement_epic_commands::file_names;
use larch_core::{
    ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessFuture, ProcessOutput,
    ProcessRequest, ProcessStatus,
};
use larch_test_support::{FORMATTER, ProcessOutputBuilder, packed_objects};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};

/// The commands that read only a part of a repository; every other command is
/// asked with all of it.
const PARTIAL: [&str; 8] = [
    "branch",
    "checkout",
    "config",
    "diff",
    "merge-base",
    "remote",
    "rev-list",
    "rev-parse",
];

/// The commands that read or change the served repositories too.
const SERVED: [&str; 3] = ["clone", "fetch", "push"];

/// A file by its path: its mode and bytes, `None` for a folder. An object is
/// named by its content, so it is kept without its bytes until an answer that
/// wrote it is collected.
pub type Tree = BTreeMap<String, Option<(u32, Vec<u8>)>>;

#[derive(Clone, Default)]
pub struct Said {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// What git said, and each repository's new and removed paths.
#[derive(Default)]
pub struct Did {
    pub said: Said,
    pub repository: Change,
    pub others: Vec<Change>,
}

#[derive(Default)]
pub struct Change {
    pub written: Tree,
    pub removed: Vec<String>,
}

/// Another repository that a command names: a served one, or the source of a
/// clone. The second says whether it is bare.
type Other = (PathBuf, bool);

/// Paths of one run, written as tokens in what is recorded.
struct Places(Vec<(String, String)>);

impl Places {
    /// The served ones of `others` are named by their order alone, so the
    /// answers for one forge's run serve the other's. `words` can name more
    /// repositories, which get a name by their order there.
    fn of(repository: &Path, scratch: &Path, others: &[Other], words: &str) -> Self {
        let served = scratch.join("served");
        let mut places: Vec<(String, String)> = Vec::new();
        // The run's and larch's own temporary folders have random names.
        for word in words.split_whitespace() {
            let folder = word.trim_matches(['\'', '"']).trim_end_matches("/objects");
            let path = Path::new(folder);
            let named = path.is_absolute()
                && path != repository
                && !path.starts_with(&served)
                && (path.join("HEAD").is_file() || path.join(".git/HEAD").is_file());
            if named && !places.iter().any(|(place, _)| place == folder) {
                places.push((folder.to_owned(), format!("@OTHER-{}@", places.len())));
            }
        }
        for (index, (path, _)) in others.iter().enumerate() {
            let Ok(name) = path.strip_prefix(&served) else {
                continue;
            };
            let name = name.display().to_string();
            // `FETCH_HEAD` names a repository without its `.git`.
            let short = name.trim_end_matches(".git");
            places.extend([
                (format!("/served/{name}"), format!("/served/@{index}@")),
                (
                    format!("/served/{short} "),
                    format!("/served/@{index}-SHORT@ "),
                ),
                (
                    format!("/served/{short}\n"),
                    format!("/served/@{index}-SHORT@\n"),
                ),
            ]);
        }
        for (path, token) in [(repository, "@REPOSITORY@"), (scratch, "@SCRATCH@")] {
            // `git` prints the real path of a temporary folder, which on macOS
            // isn't the given one. The folder may not be there yet.
            let parent = path.parent().expect("a folder");
            if let (Ok(parent), Some(name)) = (fs::canonicalize(parent), path.file_name()) {
                places.push((parent.join(name).display().to_string(), token.to_owned()));
            }
            places.push((path.display().to_string(), token.to_owned()));
        }
        Self(places)
    }

    fn hide(&self, text: &str) -> String {
        self.0.iter().fold(text.to_owned(), |text, (path, token)| {
            text.replace(path, token)
        })
    }

    fn show(&self, text: &str) -> String {
        self.0
            .iter()
            .rev()
            .fold(text.to_owned(), |text, (path, token)| {
                text.replace(token, path)
            })
    }
}

/// Whether the file at `path` of a repository is one of git's object store,
/// which its name describes.
pub fn is_object(path: &str) -> bool {
    path.strip_prefix(".git/")
        .unwrap_or(path)
        .strip_prefix("objects/")
        .is_some_and(|name| !name.starts_with("info/"))
}

/// Whether the file `name` of a git folder can hold a path of the run.
fn names_paths(name: &str) -> bool {
    matches!(name, "config" | "FETCH_HEAD" | "objects/info/alternates")
}

/// The path within the git folder, if `path` of a repository is in it.
fn in_git(path: &str, bare: bool) -> Option<&str> {
    if bare {
        Some(path)
    } else {
        path.strip_prefix(".git/")
    }
}

/// Whether the folder at `path` is itself a git folder. A working tree can hold
/// a file of any name, HEAD too.
fn is_bare(path: &Path) -> bool {
    !path.join(".git").exists() && path.join("HEAD").is_file()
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

/// Whether `file` is an `info/exclude` that holds no rule: the installed `git`
/// makes it with a comment of its own.
fn no_rules(name: &str, file: &[u8]) -> bool {
    name == "info/exclude"
        && String::from_utf8_lossy(file)
            .lines()
            .all(|line| line.is_empty() || line.starts_with('#'))
}

/// Where each forge keeps the refs of its PRs. Only the tests write them, so no
/// answer does.
const PR_REFS: [&str; 2] = ["refs/pull", "refs/merge-requests"];

/// What the words of a command read of the PRs' refs in the served repository
/// `tree`: by the forge's name if they name one, by one name for both forges if
/// they name another ref or push, and else none.
fn with_pr_refs(tree: &Tree, words: &[String], command: &str) -> Tree {
    let names = |part: &str| words.iter().any(|word| word.contains(part));
    let tree = tree.iter().map(|(path, file)| (path.clone(), file.clone()));
    let [ours, theirs] = PR_REFS;
    if names(ours) || names(theirs) {
        tree.collect()
    } else if command == "push" || names("refs/") {
        tree.map(|(path, file)| (path.replace(theirs, ours), file))
            .collect()
    } else {
        tree.filter(|(path, _)| !PR_REFS.iter().any(|refs| path.starts_with(refs)))
            .collect()
    }
}

/// The mode of a file as `git` keeps it, whatever the host's mask leaves.
fn mode_of(object: bool, mode: u32) -> u32 {
    if object {
        0o444
    } else if mode & 0o100 != 0 {
        0o755
    } else {
        0o644
    }
}

/// The part of `tree` that `command` reads, whose record then serves every
/// repository with that part. What it writes doesn't depend on the rest, and
/// none of these but `add` and `commit`, which keep everything, writes an
/// object that the rest could have had already.
fn read_by(command: &str, words: &[String], tree: &Tree, bare: bool) -> Tree {
    // `git diff` of two commits reads neither the index nor the files.
    let given: Vec<&String> = words.iter().filter(|word| !word.starts_with('-')).collect();
    let commits = given.len() == 2 && given.iter().all(|word| is_commit(word));
    let text = |path: &str| {
        let path = if bare {
            path.to_owned()
        } else {
            format!(".git/{path}")
        };
        let file = tree.get(&path).and_then(Option::as_ref);
        file.map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned())
    };
    let head = text("HEAD").unwrap_or_default();
    // The branch that `HEAD` is on; with none, every ref counts.
    let on = head.trim().strip_prefix("ref: ");
    // A new branch can't have the name of a folder of refs, nor be in one that is
    // a ref.
    let names = |name: &str| {
        on.is_none_or(|on| on == name)
            || words.iter().any(|word| {
                name.strip_suffix(word.as_str())
                    .is_some_and(|rest| rest.ends_with('/'))
                    || name.contains(&format!("/{word}/"))
                    || name
                        .strip_prefix("refs/heads/")
                        .is_some_and(|name| word.starts_with(&format!("{name}/")))
            })
    };
    let mut part = Tree::new();
    for (path, file) in tree {
        let Some((mode, bytes)) = file else {
            // A folder: only the working tree's own can matter.
            if command == "checkout" && in_git(path, bare).is_none() && path != ".git" {
                part.insert(path.clone(), None);
            }
            continue;
        };
        let mut bytes = bytes.clone();
        let reads = match in_git(path, bare) {
            Some("config" | "shallow" | "objects/info/alternates") => true,
            // Another git may be writing, and this one then refuses to.
            Some(name) if name.strip_suffix(".lock").is_some() => true,
            Some(name) if name.starts_with("objects/") => false,
            _ if matches!(command, "config" | "remote") => false,
            None if command == "diff" && commits => path.ends_with(".gitattributes"),
            Some(name) if command == "diff" && commits => name.starts_with("info/"),
            None => matches!(command, "checkout" | "diff"),
            Some("packed-refs") if matches!(command, "branch" | "checkout") => {
                let text = String::from_utf8_lossy(&bytes);
                let kept = text
                    .lines()
                    .filter(|line| line.split_once(' ').is_some_and(|(_, name)| names(name)));
                bytes = kept.collect::<Vec<_>>().join("\n").into_bytes();
                true
            }
            Some(name) if name.starts_with("refs/") => {
                !matches!(command, "branch" | "checkout") || names(name)
            }
            Some(_) => true,
        };
        if reads {
            part.insert(path.clone(), Some((*mode, bytes)));
        }
    }
    part
}

fn is_commit(word: &str) -> bool {
    word.len() == 40 && word.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The tree at `root`, empty when there is none; `None` for one that isn't
/// recorded: it holds a link, an index of another version, or a working tree with
/// a folder `objects`, whose files would pass for git's own.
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
            if !bare && path == "objects" {
                return None;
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
            let object = is_object(&path);
            let mode = mode_of(object, entry.metadata().ok()?.permissions().mode());
            let bytes = match in_git(&path, bare) {
                Some(_) if object => Vec::new(),
                Some("index") => undated(fs::read(entry.path()).ok()?)?,
                Some(name) if names_paths(name) => places
                    .hide(&fs::read_to_string(entry.path()).ok()?)
                    .into_bytes(),
                _ => fs::read(entry.path()).ok()?,
            };
            if in_git(&path, bare).is_some_and(|name| no_rules(name, &bytes)) {
                continue;
            }
            tree.insert(path, Some((mode, bytes)));
        }
    }
    Some(tree)
}

/// The name of every object that git finds in the `store`, an `objects` folder:
/// its loose ones, those of its packs, and those of the stores it borrows from.
/// Which file holds an object changes no answer.
fn objects_in(store: &Path, seen: &mut BTreeSet<PathBuf>, found: &mut BTreeSet<String>) {
    let Ok(real) = fs::canonicalize(store) else {
        return;
    };
    if !seen.insert(real) {
        return;
    }
    for name in file_names(store) {
        if name.len() == 2 {
            let rest = file_names(&store.join(&name)).into_iter();
            found.extend(rest.map(|rest| format!("{name}{rest}")));
        }
    }
    for name in file_names(&store.join("pack")) {
        let path = store.join("pack").join(&name);
        // An index without its pack gives git nothing.
        if name.strip_suffix(".idx").is_some() && path.with_extension("pack").is_file() {
            let index = fs::read(&path).expect("pack index");
            found.extend(packed_objects(&index).expect("a pack index of version 2"));
        }
    }
    let borrowed = fs::read_to_string(store.join("info/alternates")).unwrap_or_default();
    for other in borrowed.lines().filter(|line| !line.is_empty()) {
        objects_in(&store.join(other), seen, found);
    }
}

/// What `after`, now at `root`, has that `before` had not.
fn change(root: &Path, before: &Tree, after: Tree) -> Change {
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
            && is_object(&path)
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
        fs::create_dir_all(at.parent().expect("parent")).expect("folder");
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

/// Leave the settings that `git` writes for the host's file system out of the
/// repository, so that macOS and Linux ask the same.
fn plain(repository: &Path, bare: bool) {
    let path = repository.join(if bare { "config" } else { ".git/config" });
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    let kept: String = text
        .split_inclusive('\n')
        .filter(|line| {
            !["ignorecase =", "precomposeunicode ="]
                .iter()
                .any(|name| line.trim_start().starts_with(name))
        })
        .collect();
    if kept != text {
        fs::write(&path, kept).expect("settings");
    }
}

/// Run the installed `git` with fixed dates, so that the same change is the same
/// commit in every run, and with neither upkeep nor settings of its own.
/// Its template stays, which other tests do without: larch's users have it too.
fn start(directory: &Path, arguments: &[String]) -> Said {
    let mut command = Command::new(&*GIT); // lint-subprocess-via-runner: ok test-only git in the whole run's local clones
    command
        .current_dir(directory)
        .args(arguments)
        .env_remove("GIT_TEMPLATE_DIR");
    for (name, value) in [
        ("GIT_AUTHOR_DATE", "2001-02-03T04:05:06Z"),
        ("GIT_COMMITTER_DATE", "2001-02-03T04:05:06Z"),
        ("LC_ALL", "C"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_EDITOR", "true"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_COUNT", "4"),
        ("GIT_CONFIG_KEY_0", "maintenance.auto"),
        ("GIT_CONFIG_VALUE_0", "false"),
        ("GIT_CONFIG_KEY_1", "receive.autogc"),
        ("GIT_CONFIG_VALUE_1", "false"),
        // Without a name for the first branch, git advises to set one.
        ("GIT_CONFIG_KEY_2", "init.defaultBranch"),
        ("GIT_CONFIG_VALUE_2", "main"),
        // Threads would share out the work of a pack in another way each time.
        ("GIT_CONFIG_KEY_3", "pack.threads"),
        ("GIT_CONFIG_VALUE_3", "1"),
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

/// The served repositories that the words `asked` or the settings of
/// `repository` name, itself left out.
fn served_named(repository: &Path, settings: &str, scratch: &Path, asked: &str) -> Vec<Other> {
    let folder = scratch.join("served");
    let mut served = file_names(&folder);
    served.retain(|name| {
        let path = format!("/served/{name}");
        (settings.contains(&path) || asked.contains(&path)) && folder.join(name) != repository
    });
    served.sort();
    let served = served.into_iter().map(|name| folder.join(name));
    served.map(|path| (path, true)).collect()
}

/// The local repositories that the words `asked` of a clone read beside the
/// `served` ones: its source and what it borrows from.
fn cloned(directory: &Path, asked: &[String], served: &[Other]) -> Vec<Other> {
    let borrowed = asked
        .iter()
        .skip_while(|word| *word != "--reference-if-able")
        .nth(1);
    let read = borrowed.into_iter().chain(asked.iter().rev().nth(1));
    read.map(|name| directory.join(name))
        .filter(|path| served.iter().all(|(other, _)| other != path))
        .filter_map(|path| {
            let bare = is_bare(&path);
            (bare || path.join(".git").is_dir()).then_some((path, bare))
        })
        .collect()
}

/// The repositories of one command, and what stands for their paths.
struct Site {
    repository: PathBuf,
    bare: bool,
    others: Vec<Other>,
    places: Places,
}

impl Site {
    /// The site of `command`, whose words are `asked`, in `directory`. The
    /// folder that a command makes gets a name of its own there: it is empty or
    /// not there yet, and what it is called is the run's own.
    fn of(scratch: &Path, directory: &Path, command: &str, asked: &mut [String]) -> Self {
        let mut target = None;
        let repository = if matches!(command, "clone" | "init") {
            let last = asked.last_mut().expect("a folder");
            let given = std::mem::replace(last, "@TARGET@".to_owned());
            let path = directory.join(&given);
            target = Some(given);
            path
        } else {
            directory.to_path_buf()
        };
        let bare = if target.is_some() {
            asked.iter().any(|word| word == "--bare")
        } else {
            is_bare(&repository)
        };
        let git = if bare {
            repository.clone()
        } else {
            repository.join(".git")
        };
        let of_git = |name: &str| fs::read_to_string(git.join(name)).unwrap_or_default();
        let (words, settings) = (asked.join("\n"), of_git("config"));
        let mut others = served_named(&repository, &settings, scratch, &words);
        if command == "clone" {
            others.extend(cloned(directory, asked, &others));
        }
        let borrowed = of_git("objects/info/alternates");
        let named = format!("{words}\n{settings}\n{borrowed}");
        let mut places = Places::of(&repository, scratch, &others, &named);
        if let Some(target) = target {
            // Git names it as it was given: `Cloning into 's1-1'...`.
            places
                .0
                .push((format!("'{target}'"), "'@TARGET@'".to_owned()));
        }
        if !SERVED.contains(&command) {
            others.clear();
        }
        Self {
            repository,
            bare,
            others,
            places,
        }
    }

    /// What is in the repositories now.
    fn trees(&self) -> Option<(Tree, Vec<Tree>)> {
        let others = self.others.iter();
        let others = others.map(|(path, bare)| read(path, *bare, &self.places));
        let repository = read(&self.repository, self.bare, &self.places)?;
        Some((repository, others.collect::<Option<_>>()?))
    }

    /// The objects that git finds in each of the repositories.
    fn objects(&self) -> Vec<BTreeSet<String>> {
        let own = (&self.repository, self.bare);
        let others = self.others.iter().map(|(path, bare)| (path, *bare));
        std::iter::once(own)
            .chain(others)
            .map(|(path, bare)| {
                let mut found = BTreeSet::new();
                let store = if bare { "objects" } else { ".git/objects" };
                objects_in(&path.join(store), &mut BTreeSet::new(), &mut found);
                found
            })
            .collect()
    }

    /// Run `git` here, where `before` is what the repositories hold: what it
    /// said, and what is kept of its answer.
    fn ask(
        &self,
        directory: &Path,
        arguments: &[String],
        before: &(Tree, Vec<Tree>),
        makes: bool,
    ) -> (Said, Did) {
        let said = start(directory, arguments);
        if makes {
            plain(&self.repository, self.bare);
        }
        let after = self.trees().expect("a repository that git left readable");
        let hide = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            self.places.hide(&text).into_bytes()
        };
        let others = after.1.into_iter().zip(&self.others).zip(&before.1);
        let did = Did {
            said: Said {
                code: said.code,
                stdout: hide(&said.stdout),
                stderr: hide(&said.stderr),
            },
            repository: change(&self.repository, &before.0, after.0),
            others: others
                .map(|((after, (path, _)), before)| change(path, before, after))
                .collect(),
        };
        (said, did)
    }

    /// Write what git `did` elsewhere into the repositories here.
    fn repeat(&self, did: &Did) -> Said {
        fs::create_dir_all(&self.repository).expect("repository");
        make(&self.repository, self.bare, &did.repository, &self.places);
        for ((path, bare), change) in self.others.iter().zip(&did.others) {
            make(path, *bare, change, &self.places);
        }
        let show = |bytes: &[u8]| {
            let text = String::from_utf8_lossy(bytes);
            self.places.show(&text).into_bytes()
        };
        Said {
            code: did.said.code,
            stdout: show(&did.said.stdout),
            stderr: show(&did.said.stderr),
        }
    }
}

/// `git <arguments>` in `directory` of the run whose folder is `scratch`.
pub fn git_in(scratch: &Path, directory: &Path, arguments: &[String]) -> Said {
    // Options before the command: `-c <name>=<value>`.
    let mut at = 0;
    while arguments.get(at).is_some_and(|word| word == "-c") {
        at += 2;
    }
    let command = arguments[at].as_str();
    let mut asked = arguments.to_vec();
    let site = Site::of(scratch, directory, command, &mut asked);
    let before = site
        .trees()
        .unwrap_or_else(|| panic!("git {arguments:?}: a link, or an index not known here"));
    let words: Vec<String> = asked.iter().map(|word| site.places.hide(word)).collect();
    let others = before.1.iter();
    let others = others
        .map(|tree| with_pr_refs(tree, &words, command))
        .collect();
    let request = Request {
        // A setting is read and written without a look at any object.
        objects: if matches!(command, "config" | "remote") {
            Vec::new()
        } else {
            site.objects()
        },
        repository: if PARTIAL.contains(&command) {
            read_by(command, &arguments[at + 1..], &before.0, site.bare)
        } else {
            before.0.clone()
        },
        words,
        others,
    };
    let Some(file) = collecting() else {
        return site.repeat(&answer(&request));
    };
    let makes = matches!(command, "clone" | "init");
    let (said, did) = site.ask(directory, arguments, &before, makes);
    collect(file, &request, &did);
    said
}

/// What starts a whole run's programs: `git` and the formatter are answered here,
/// the panel's by `panel`.
pub struct Started {
    pub scratch: PathBuf,
    pub panel: Arc<Programs>,
}

/// `make fmt` in a clone of the served project: what its recipe does.
/// `tests/formatter.rs` of `larch-adapters` starts the real one.
fn formatted(clone: &Path) -> ProcessOutput {
    let makefile = fs::read_to_string(clone.join("Makefile")).expect("Makefile");
    assert_eq!(makefile, FORMATTER);
    fs::write(clone.join("README.md"), "Formatted.\n").expect("README.md");
    ProcessOutputBuilder::success()
        .stdout("printf 'Formatted.\\n' > README.md\n")
        .build()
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
            ExternalProgram::Formatter(program) => {
                let asked = (program.executable(), request.arguments());
                assert_eq!(asked, ("make", &["fmt".into()][..]));
                let output = formatted(request.working_directory());
                return Box::pin(async move { Ok(output) });
            }
            other => panic!("{:?} is no program of a whole run", other.executable()),
        }
        let directory = request.working_directory();
        let mut words = Vec::new();
        request.program().append_fixed_arguments(&mut words);
        words.extend_from_slice(request.arguments());
        let words: Vec<String> = words
            .into_iter()
            .map(|word| word.into_string().expect("text"))
            .collect();
        // Neither would be in the request that the answer is stored for.
        assert!(
            request.stdin().is_empty(),
            "git {words:?} with an input has no stored answer"
        );
        assert!(
            request.environment().iter().all(|(name, value)| {
                *name != larch_core::ChildEnvironment::GitDir || value == directory.as_os_str()
            }),
            "git {words:?} in another folder's repository has no stored answer"
        );
        let said = git_in(&self.scratch, directory, &words);
        let status = ProcessStatus::new(said.code == Some(0), said.code);
        let output = ProcessOutput::new(status, said.stdout, said.stderr, false, false);
        Box::pin(async move { Ok(output) })
    }
}

#[cfg(test)]
mod tests {
    use super::{Places, Tree, is_bare, mode_of, objects_in, read, read_by, with_pr_refs};
    use std::{collections::BTreeSet, fs};

    fn tree(paths: &[&str]) -> Tree {
        let file = |path: &&str| ((*path).to_owned(), Some((0o644, Vec::new())));
        paths.iter().map(file).collect()
    }

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn a_new_branch_is_asked_with_the_refs_that_its_name_conflicts_with() {
        let mut repository = tree(&[".git/refs/heads/a/b", ".git/refs/heads/c", ".git/HEAD"]);
        repository.insert(
            ".git/HEAD".to_owned(),
            Some((0o644, b"ref: refs/heads/main\n".to_vec())),
        );
        let kept = |line: &str, path: &str| {
            read_by("checkout", &words(line), &repository, false).contains_key(path)
        };
        assert!(kept("-b a", ".git/refs/heads/a/b"));
        assert!(kept("-b c/d", ".git/refs/heads/c"));
        assert!(!kept("-b d", ".git/refs/heads/c"));
    }

    #[test]
    fn a_file_keeps_only_the_mode_that_git_keeps() {
        let modes = [(true, 0o400), (true, 0o755), (false, 0o700), (false, 0o600)];
        let kept = modes.map(|(object, mode)| mode_of(object, mode));
        assert_eq!(kept, [0o444, 0o444, 0o755, 0o644]);
    }

    #[test]
    fn a_working_tree_with_a_folder_objects_is_refused_also_beside_a_file_head() {
        let folder = tempfile::tempdir().expect("folder");
        let root = folder.path();
        for file in [".git/HEAD", "HEAD", "objects/data"] {
            let file = root.join(file);
            fs::create_dir_all(file.parent().expect("parent")).expect("folder");
            fs::write(file, "text").expect("file");
        }
        let places = Places(Vec::new());
        assert!(!is_bare(root) && is_bare(&root.join(".git")));
        assert!(read(root, false, &places).is_none());
        assert!(read(&root.join(".git"), true, &places).is_some());
    }

    #[test]
    fn a_lock_is_part_of_every_request() {
        let repository = tree(&[".git/config.lock"]);
        for command in ["config", "checkout", "branch"] {
            assert_eq!(read_by(command, &[], &repository, false), repository);
        }
    }

    #[test]
    fn a_forges_own_refs_count_by_their_name_where_a_request_names_them() {
        let served = tree(&["refs/heads/main", "refs/merge-requests/28/head"]);
        let read = |line: &str| with_pr_refs(&served, &words(line), "fetch");
        assert_eq!(read("fetch origin refs/pull/28/head"), served);
        let named_one = tree(&["refs/heads/main", "refs/pull/28/head"]);
        assert_eq!(read("fetch origin +refs/heads/main:refs/x"), named_one);
        assert_eq!(read("fetch origin main"), tree(&["refs/heads/main"]));
    }

    #[test]
    fn stores_that_borrow_from_each_other_are_read_once() {
        let folder = tempfile::tempdir().expect("folder");
        for (own, other, object) in [("a", "b", "11/11"), ("b", "a", "22/22")] {
            let store = folder.path().join(own);
            fs::create_dir_all(store.join("info")).expect("store");
            fs::create_dir(store.join(&object[..2])).expect("store");
            fs::write(store.join(object), "").expect("object");
            let other = format!("\n{}\n", folder.path().join(other).display());
            fs::write(store.join("info/alternates"), other).expect("alternates");
        }
        let mut found = BTreeSet::new();
        objects_in(&folder.path().join("a"), &mut BTreeSet::new(), &mut found);
        assert_eq!(found.into_iter().collect::<Vec<_>>(), ["1111", "2222"]);
    }

    #[test]
    fn only_a_diff_of_two_commits_is_kept_without_the_index_and_the_files() {
        let tree: Tree = [".git/index", "README.md"]
            .map(|path| (path.to_owned(), Some((0o644, Vec::new()))))
            .into();
        let commit = "a".repeat(40);
        let two = ["--name-only", &commit, &commit].map(str::to_owned);
        assert!(read_by("diff", &two, &tree, false).is_empty());
        for words in [&two[..1], &two[..2]] {
            assert_eq!(read_by("diff", words, &tree, false), tree);
        }
    }
}
