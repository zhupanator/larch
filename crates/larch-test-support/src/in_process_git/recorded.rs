//! `git` for the commands that larch itself starts, in a test that starts no
//! program. The engine beside this carries out what only moves commits, refs and
//! files. What larch judges by, such as a merge or a comparison, is answered with
//! what the installed `git` gave: `test_data/git-answers/<group>.json` holds each
//! question with all that `git` reads for it. `tests/recorded_git.rs` asks the
//! installed `git` every one of them again. `docs/rust-testing.md` says how to add
//! one.

use std::{
    collections::{BTreeMap, HashMap},
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process,
    sync::{
        Arc, LazyLock, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use git2::{
    Commit, DiffOptions, Index, IndexEntry, IndexTime, ObjectType, Oid, Repository,
    RepositoryState, Tree, TreeWalkMode, TreeWalkResult,
};
use larch_core::{
    ChildEnvironment, ExternalProcessRunner, ExternalProgram, ProcessCancellation, ProcessError,
    ProcessErrorKind, ProcessFuture, ProcessOutput, ProcessRequest, ProcessStatus,
};
use serde::{Deserialize, Serialize};

use super::{Call, commit_of, current_branch, failed, said, unsupported};

/// As for the other recorded files: write them anew. `run-test.sh` hands it on.
const UPDATE: &str = "LARCH_UPDATE_RECORDED_GOLDENS";

/// What `git clone --shared --no-checkout <repository> replay` says where the
/// repository's settings can't be read. `tests/recorded_git.rs` compares it.
pub const CLONE_OF_BROKEN_SETTINGS: &str = "Cloning into 'replay'...
fatal: bad config line 1 in file ./config
fatal: Could not read from remote repository.

Please make sure you have the correct access rights
and the repository exists.
";

/// What `git clone file:///gone repo` says, where nothing is.
/// `tests/recorded_git.rs` compares it, with another folder before `/gone`.
pub const CLONE_OF_NOTHING: &str = "Cloning into 'repo'...
fatal: '/gone' does not appear to be a git repository
fatal: Could not read from remote repository.

Please make sure you have the correct access rights
and the repository exists.
";

/// What `git clone --reference-if-able <lender> --dissociate <repository> s1-2`
/// says where the lender lacks a file `x\n` that it names.
/// `tests/recorded_git.rs` compares it.
pub const CLONE_FROM_A_BROKEN_LENDER: &str = "Cloning into 's1-2'...
fatal: unable to read 587be6b4c3f93f93c489c0111bba5596147a26cb
fatal: cannot repack to clean up
";

/// A command and all that `git` reads to answer it.
#[derive(Clone, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct Question {
    arguments: Vec<String>,
    /// The files that it names in its folder, by the ids of their bytes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, String>,
    /// The commit that is checked out, for a command that reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head: Option<String>,
    /// Its branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    /// The refs that the arguments name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    refs: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Answer {
    #[serde(flatten)]
    question: Question,
    code: i32,
    stdout: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    stderr: String,
    /// What a merge left in the repository, as [`left_by_merge`] tells it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    left: String,
}

/// The mode and the id of each file, by its path.
type Files = BTreeMap<String, String>;

/// A commit, for an installed `git` that has to make it again.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct History {
    parents: Vec<String>,
    author: String,
    committer: String,
    message: String,
    files: Files,
}

/// One file of `test_data/git-answers/`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Facts {
    answers: Vec<Answer>,
    commits: BTreeMap<String, History>,
    /// The mode and the id of each file of the trees that no commit has.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    trees: BTreeMap<String, Files>,
    blobs: BTreeMap<String, String>,
}

/// A question without an answer, in a file that the update reads.
#[derive(Deserialize, Serialize)]
struct Asked {
    question: Question,
    commits: BTreeMap<String, History>,
    trees: BTreeMap<String, Files>,
    blobs: BTreeMap<String, String>,
}

fn from_root(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn file_of(group: &str) -> PathBuf {
    from_root("test_data/git-answers").join(format!("{group}.json"))
}

/// Where a test writes the questions of `group` that nobody answered yet.
fn asked_of(group: &str) -> PathBuf {
    from_root("target/git-questions").join(group)
}

fn updating() -> bool {
    env::var_os(UPDATE).is_some_and(|value| value == "1")
}

fn read(group: &str) -> Facts {
    let file = file_of(group);
    if !file.exists() {
        return Facts::default();
    }
    let text = fs::read(&file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
    serde_json::from_slice(&text).unwrap_or_else(|error| panic!("{}: {error}", file.display()))
}

fn answers(group: &'static str) -> Arc<Facts> {
    static READ: LazyLock<Mutex<HashMap<&'static str, Arc<Facts>>>> = LazyLock::new(Mutex::default);
    let mut read_before = READ.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(
        read_before
            .entry(group)
            .or_insert_with(|| Arc::new(read(group))),
    )
}

fn text_of(bytes: &[u8], what: &str) -> String {
    String::from_utf8(bytes.to_vec())
        .unwrap_or_else(|_| unsupported(&format!("{what}, which is no UTF-8, in a question")))
}

fn blob_id(bytes: &[u8]) -> Result<String, String> {
    let id = Oid::hash_object(ObjectType::Blob, bytes).map_err(said)?;
    Ok(id.to_string())
}

impl Asked {
    /// `question`, asked in `directory`, with all that an installed `git` needs
    /// to answer it.
    fn collect(directory: &Path, question: Question) -> Result<Self, String> {
        let mut asked = Self {
            question: question.clone(),
            commits: BTreeMap::new(),
            trees: BTreeMap::new(),
            blobs: BTreeMap::new(),
        };
        for name in question.files.keys() {
            let bytes = fs::read(directory.join(name)).map_err(failed)?;
            asked.blob(&bytes, name)?;
        }
        if question.files.is_empty() {
            let repository = Call::new(directory, &[]).open()?;
            let named = question.arguments.iter().flat_map(|word| word.split(".."));
            let ids = named
                .filter(|word| is_id(word))
                .map(str::to_owned)
                .chain(question.head)
                .chain(question.refs.into_values());
            for id in ids {
                if let Some(tree) = tree_of(&repository, &id) {
                    let files = asked.files(&repository, &tree)?;
                    asked.trees.insert(id, files);
                } else {
                    asked.history(&repository, &id)?;
                }
            }
        }
        Ok(asked)
    }

    /// Keep the bytes of a file.
    fn blob(&mut self, bytes: &[u8], what: &str) -> Result<(), String> {
        self.blobs.insert(blob_id(bytes)?, text_of(bytes, what));
        Ok(())
    }

    /// The files of `tree`, whose bytes it keeps.
    fn files(&mut self, repository: &Repository, tree: &Tree<'_>) -> Result<Files, String> {
        let mut files = Files::new();
        tree.walk(TreeWalkMode::PreOrder, |folder, entry| {
            if entry.kind() == Some(ObjectType::Blob) {
                let name = String::from_utf8_lossy(entry.name_bytes()).into_owned();
                files.insert(
                    format!("{folder}{name}"),
                    format!("{:06o} {}", entry.filemode(), entry.id()),
                );
            }
            TreeWalkResult::Ok
        })
        .map_err(said)?;
        for (path, entry) in &files {
            let id = entry.split_once(' ').unwrap_or_default().1;
            let blob = Oid::from_str(id).and_then(|id| repository.find_blob(id));
            self.blob(blob.map_err(said)?.content(), path)?;
        }
        Ok(files)
    }

    /// Keep the commit `id` and all before it.
    fn history(&mut self, repository: &Repository, id: &str) -> Result<(), String> {
        let mut waiting = vec![id.to_owned()];
        while let Some(id) = waiting.pop() {
            if self.commits.contains_key(&id) {
                continue;
            }
            let commit = commit_of(repository, &id)?;
            let parents: Vec<String> = commit.parent_ids().map(|id| id.to_string()).collect();
            waiting.extend(parents.iter().cloned());
            let files = self.files(repository, &commit.tree().map_err(said)?)?;
            let who = |who: &git2::Signature<'_>| {
                let name = text_of(who.name_bytes(), "a name");
                let email = text_of(who.email_bytes(), "an address");
                format!("{name} <{email}> {} +0000", who.when().seconds())
            };
            let history = History {
                parents,
                author: who(&commit.author()),
                committer: who(&commit.committer()),
                message: text_of(commit.message_bytes(), "a message"),
                files,
            };
            self.commits.insert(id, history);
        }
        Ok(())
    }

    fn save(&self, group: &str) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let folder = asked_of(group);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let file = folder.join(format!("{}-{number}.json", process::id()));
        fs::create_dir_all(&folder)
            .and_then(|()| fs::write(&file, serde_json::to_vec(self)?))
            .unwrap_or_else(|error| panic!("{}: {error}", file.display()));
    }
}

/// The full name of the ref that `name` names, or an id itself.
fn whole_name(repository: &Repository, name: &str) -> Option<String> {
    ["", "refs/", "refs/tags/", "refs/heads/", "refs/remotes/"]
        .iter()
        .map(|before| format!("{before}{name}"))
        .find(|name| repository.find_reference(name).is_ok())
}

/// The tree whose whole id `word` is.
fn tree_of<'r>(repository: &'r Repository, word: &str) -> Option<Tree<'r>> {
    let id = is_id(word).then(|| Oid::from_str(word).ok()).flatten()?;
    repository.find_tree(id).ok()
}

/// Whether `word` is a whole id, which names the same content everywhere.
fn is_id(word: &str) -> bool {
    word.len() == 40 && Oid::from_str(word).is_ok()
}

/// The two commits or trees that a `diff` with these `words` in `directory`
/// compares, given by whole ids or `HEAD`; none for one of the index or the
/// files. It is of all paths, of literal ones or of all but
/// those, and with no option that reads
/// something else.
#[track_caller]
fn compared<'a>(directory: &Path, words: &[&'a str]) -> Option<Vec<&'a str>> {
    let end = words.iter().position(|word| *word == "--");
    let (before, paths) = words.split_at(end.unwrap_or(words.len()));
    let (options, named): (Vec<_>, Vec<_>) = before
        .iter()
        .copied()
        .partition(|word| word.starts_with('-'));
    if named.is_empty() {
        return None;
    }
    let formed = matches!(
        options[..],
        ["--no-ext-diff"] | ["--no-ext-diff", "--numstat", "-z", "-M50%"]
    );
    let literal = |path: &&str| {
        path.starts_with(":(top,literal)") || path.starts_with(":(top,exclude,literal)")
    };
    if !formed
        || named.len() != 2
        || !named.iter().all(|word| *word == "HEAD" || is_id(word))
        || !paths.iter().skip(1).all(literal)
    {
        unsupported("another form of a diff of two commits");
    }
    let is_file = |word: &&str| directory.join(word).symlink_metadata().is_ok();
    if end.is_none() && named.iter().any(is_file) {
        unsupported("a diff of a commit or a file of the same name");
    }
    Some(named)
}

/// Refuse a `diff` of `one` and `other` that something else than their files
/// decides: attributes beside or above a file that differs, there or not, or a
/// file whose bytes are lost.
#[track_caller]
fn check_compared(repository: &Repository, one: &str, other: &str) -> Result<(), String> {
    let tree = |name: &str| {
        let object = repository.revparse_single(name).map_err(said)?;
        object.peel_to_tree().map_err(said)
    };
    let changes = repository
        .diff_tree_to_tree(Some(&tree(one)?), Some(&tree(other)?), None)
        .map_err(said)?;
    for change in changes.deltas() {
        for file in [change.old_file(), change.new_file()] {
            if !file.id().is_zero() && repository.find_blob(file.id()).is_err() {
                unsupported("a diff of a file whose bytes are lost");
            }
            let path = file.path().unwrap_or_else(|| Path::new(""));
            let attributes = |top: &Path| {
                let mut folders = path.ancestors().skip(1);
                folders.any(|folder| top.join(folder).join(".gitattributes").exists())
            };
            if repository.workdir().is_some_and(attributes) {
                unsupported("a diff under attributes");
            }
        }
    }
    Ok(())
}

/// The question that `arguments` ask in `directory`; none for a command that the
/// engine carries out alone.
fn question(directory: &Path, arguments: &[&str]) -> Result<Option<Question>, String> {
    let mut question = Question {
        arguments: arguments.iter().map(|word| (*word).to_owned()).collect(),
        ..Question::default()
    };
    // The files, or the commits, that it names: only forms that read nothing else.
    let commits: Vec<&str> = match arguments {
        ["merge", .., name] => vec![name],
        [
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            ours,
            theirs,
        ] => vec![ours, theirs],
        ["range-diff", "--no-color", "--no-notes", one, other] => {
            one.split("..").chain(other.split("..")).collect()
        }
        ["merge-file", "-p", .., one, other, third] => {
            return with_files(question, directory, &[one, other, third]);
        }
        ["diff", "--no-index", .., "--", one, other] => {
            return with_files(question, directory, &[one, other]);
        }
        ["diff", words @ ..] => match compared(directory, words) {
            Some(both) => both,
            None => return Ok(None),
        },
        ["merge" | "merge-tree" | "range-diff" | "merge-file", ..] => {
            unsupported("another form of a recorded command")
        }
        _ => return Ok(None),
    };
    let repository = Call::new(directory, &[]).open()?;
    if arguments[0] == "diff" {
        check_compared(&repository, commits[0], commits[1])?;
    }
    if arguments[0] == "merge" {
        question.head = Some(commit_of(&repository, "HEAD")?.id().to_string());
        question.branch = current_branch(&repository)?;
        let changes = repository.statuses(None).map_err(said)?;
        if repository.state() != RepositoryState::Clean || !changes.is_empty() {
            unsupported("a merge beside other changes");
        }
    }
    for name in commits {
        if arguments[0] == "diff" && tree_of(&repository, name).is_some() {
            continue;
        }
        if name == "FETCH_HEAD" {
            check_fetched(&repository)?;
        }
        let id = commit_of(&repository, name)?.id().to_string();
        if name == "HEAD" {
            question.head = Some(id);
            continue;
        }
        if name != id {
            let name = whole_name(&repository, name)
                .unwrap_or_else(|| unsupported(&format!("a question about {name}")));
            question.refs.insert(name, id);
        }
    }
    Ok(Some(question))
}

/// Refuse a `FETCH_HEAD` of anything but one commit to merge, which its first id
/// alone wouldn't tell.
#[track_caller]
fn check_fetched(repository: &Repository) -> Result<(), String> {
    let text = fs::read_to_string(repository.path().join("FETCH_HEAD")).map_err(failed)?;
    let id = commit_of(repository, "FETCH_HEAD")?.id();
    if text.lines().count() != 1 || !text.starts_with(&format!("{id}\t\t")) {
        unsupported("a merge of FETCH_HEAD but of one commit fetched to merge");
    }
    Ok(())
}

/// `question` about these files of `directory`.
fn with_files(
    mut question: Question,
    directory: &Path,
    names: &[&str],
) -> Result<Option<Question>, String> {
    for name in names {
        let file = directory.join(name);
        let found = file.symlink_metadata().map_err(failed)?;
        // `git` tells their modes too.
        #[cfg(unix)]
        let plain = std::os::unix::fs::PermissionsExt::mode(&found.permissions()) & 0o111 == 0;
        #[cfg(not(unix))]
        let plain = true;
        if !found.is_file() || !plain {
            unsupported("a comparison of anything but plain files");
        }
        let id = blob_id(&fs::read(&file).map_err(failed)?)?;
        question.files.insert((*name).to_owned(), id);
    }
    Ok(Some(question))
}

/// What a merge left: the commit's tree and parents, what differs from it in the
/// index and from the index in the files, and of a merge that conflicts the whole
/// index and the conflicts as they stand in the files.
fn left_by_merge(directory: &Path) -> Result<String, String> {
    let repository = Repository::open(directory).map_err(said)?;
    let head = commit_of(&repository, "HEAD")?;
    let parents = |commit: &Commit<'_>| {
        let parents = commit.parent_ids().map(|id| format!(" {id}"));
        parents.collect::<String>()
    };
    let mut left = format!("tree {}\nparents{}\n", head.tree_id(), parents(&head));
    let index = repository.index().map_err(said)?;
    let mut options = DiffOptions::new();
    options.include_untracked(true).recurse_untracked_dirs(true);
    for change in repository
        .diff_index_to_workdir(Some(&index), Some(&mut options))
        .map_err(said)?
        .deltas()
    {
        let path = change.old_file().path_bytes().unwrap_or_default();
        let _ = writeln!(left, "changed {}", String::from_utf8_lossy(path));
    }
    if repository.state() != RepositoryState::Merge {
        let tree = head.tree().map_err(said)?;
        let staged = repository
            .diff_tree_to_index(Some(&tree), Some(&index), None)
            .map_err(said)?;
        for change in staged.deltas() {
            let path = change.new_file().path_bytes().unwrap_or_default();
            let _ = writeln!(left, "staged {}", String::from_utf8_lossy(path));
        }
        return Ok(left);
    }
    let mut files = String::new();
    let mut before = Vec::new();
    for entry in index.iter() {
        let stage = entry.flags >> 12 & 3;
        let path = String::from_utf8_lossy(&entry.path).into_owned();
        let _ = writeln!(left, "{:06o} {} {stage} {path}", entry.mode, entry.id);
        if stage != 0 && before != entry.path {
            let text = fs::read(repository.workdir().unwrap_or(directory).join(&path));
            let _ = match text {
                Ok(text) => writeln!(files, "file {path}\n{}", String::from_utf8_lossy(&text)),
                Err(error) => writeln!(files, "file {path}: {}", error.kind()),
            };
            before = entry.path;
        }
    }
    left += &files;
    for name in ["MERGE_HEAD", "MERGE_MSG"] {
        let text = fs::read_to_string(repository.path().join(name)).map_err(failed)?;
        let _ = write!(left, "{name}\n{text}");
    }
    Ok(left)
}

/// Give what the installed `git` answered; with a merge, make it and compare
/// what it left.
#[track_caller]
fn answered(group: &'static str, directory: &Path, arguments: &[&str]) -> (i32, String, String) {
    // A test may expect a refusal: one that nobody recorded must not pass for it.
    let must = |error: String| -> ! { panic!("the question of git {arguments:?}: {error}") };
    let asked = question(directory, arguments).unwrap_or_else(|error| must(error));
    let mut call = Call::new(directory, arguments);
    let Some(question) = asked else {
        return match call.run_for_larch() {
            Ok(printed) => (0, printed, String::new()),
            Err(error) => (128, String::new(), format!("fatal: {error}\n")),
        };
    };
    let facts = answers(group);
    let Some(answer) = facts
        .answers
        .iter()
        .find(|answer| answer.question == question)
    else {
        let how = if updating() {
            Asked::collect(directory, question.clone())
                .unwrap_or_else(|error| must(error))
                .save(group);
            "its question is kept for the update"
        } else {
            "docs/rust-testing.md says how to record it"
        };
        panic!(
            "test_data/git-answers/{group}.json has no answer to git {arguments:?} in {}: {how}\n{:#?}",
            directory.display(),
            question
        );
    };
    match arguments[0] {
        "merge" => {
            call.leaves_conflicts = true;
            let made = call.run();
            let left = left_by_merge(directory)
                .unwrap_or_else(|error| panic!("git {arguments:?}: {error}"));
            assert_eq!(
                left, answer.left,
                "git {arguments:?} left something else ({made:?})"
            );
            assert_eq!(
                made.is_ok(),
                answer.code == 0,
                "git {arguments:?}: {made:?}"
            );
        }
        "merge-tree" => write_merged_tree(directory, arguments, &answer.stdout)
            .unwrap_or_else(|error| panic!("git {arguments:?}: {error}")),
        _ => {}
    }
    (answer.code, answer.stdout.clone(), answer.stderr.clone())
}

/// Write the tree that `merge-tree --write-tree` named, which larch then reads.
fn write_merged_tree(directory: &Path, arguments: &[&str], printed: &str) -> Result<(), String> {
    let expected = printed.split(['\0', '\n']).next().unwrap_or_default();
    let repository = Call::new(directory, &[]).open()?;
    let expected = Oid::from_str(expected).map_err(said)?;
    if repository.find_tree(expected).is_ok() {
        return Ok(());
    }
    let [.., ours, theirs] = arguments else {
        unsupported("merge-tree without two commits");
    };
    let made = super::merges::tree_with_conflicts(&repository, ours, theirs)?;
    if made == expected {
        Ok(())
    } else {
        Err(format!("the merged tree is {made}, not {expected}"))
    }
}

/// Carry out a merge that may conflict, as a setup: true when it ended with a
/// commit, false when it left conflicts.
///
/// What it leaves is what `test_data/git-answers/<group>.json` says that the
/// installed `git` left.
///
/// # Panics
/// Where nothing is recorded for it.
#[must_use]
#[track_caller]
pub fn recorded_merge(group: &'static str, directory: &Path, arguments: &[&str]) -> bool {
    assert_eq!(arguments.first(), Some(&"merge"), "only merges");
    match answered(group, directory, arguments) {
        (0, ..) => true,
        (1, ..)
            if git2::Repository::open(directory)
                .is_ok_and(|left| left.index().is_ok_and(|index| index.has_conflicts())) =>
        {
            false
        }
        (code, _, stderr) => panic!("git {arguments:?} ended with {code}: {stderr}"),
    }
}

/// Runs the `git` commands of larch without a program: see the module.
#[derive(Clone, Copy, Debug)]
pub struct RecordedGit {
    group: &'static str,
}

impl RecordedGit {
    /// With the answers of `test_data/git-answers/<group>.json`.
    #[must_use]
    pub const fn new(group: &'static str) -> Self {
        Self { group }
    }
}

impl ExternalProcessRunner for RecordedGit {
    /// # Panics
    /// For any other program, a form that the engine doesn't carry out and a
    /// question without an answer.
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        _cancellation: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        let mut words = request.arguments().to_vec();
        request.program().append_fixed_arguments(&mut words);
        assert!(
            matches!(request.program(), ExternalProgram::Git(_)) && request.stdin().is_empty(),
            "a unit test starts no program: {:?} {words:?}",
            request.program()
        );
        let words: Vec<&str> = words
            .iter()
            .map(|word| word.to_str().unwrap_or_else(|| unsupported("such a word")))
            .collect();
        let named = request
            .environment()
            .iter()
            .find(|(key, _)| *key == ChildEnvironment::GitDir)
            .map(|(_, folder)| Path::new(folder));
        let directory = named.unwrap_or_else(|| request.working_directory());
        let ended = if directory.is_dir() {
            let (code, stdout, stderr) = answered(self.group, directory, &words);
            let limit = request.output_limit().get();
            let cut = |text: String| {
                let mut bytes = text.into_bytes();
                let more = bytes.len() > limit;
                bytes.truncate(limit);
                (bytes, more)
            };
            let ((stdout, more_out), (stderr, more_err)) = (cut(stdout), cut(stderr));
            let status = ProcessStatus::new(code == 0, Some(code));
            Ok(ProcessOutput::new(
                status, stdout, stderr, more_out, more_err,
            ))
        } else {
            let kind = ProcessErrorKind::Spawn;
            Err(ProcessError::new(
                kind,
                "cannot spawn external process",
                None,
            ))
        };
        Box::pin(async move { ended })
    }
}

/// How `git fast-import` reads a path.
fn quoted(path: &str) -> String {
    let path = path.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", path.replace('\n', "\\n"))
}

impl Facts {
    /// All blobs and commits for `git fast-import`, parents first.
    fn stream(&self) -> String {
        fn write(
            facts: &Facts,
            id: &str,
            marks: &mut BTreeMap<String, usize>,
            stream: &mut String,
        ) {
            if marks.contains_key(id) {
                return;
            }
            let commit = &facts.commits[id];
            for parent in &commit.parents {
                write(facts, parent, marks, stream);
            }
            let mark = marks.len() + 1;
            marks.insert(id.to_owned(), mark);
            let _ = write!(
                stream,
                "commit refs/recorded/{id}\nmark :{mark}\nauthor {}\ncommitter {}\ndata {}\n{}\n",
                commit.author,
                commit.committer,
                commit.message.len(),
                commit.message
            );
            for (index, parent) in commit.parents.iter().enumerate() {
                let word = if index == 0 { "from" } else { "merge" };
                let _ = writeln!(stream, "{word} :{}", marks[parent]);
            }
            stream.push_str("deleteall\n");
            for (path, entry) in &commit.files {
                let (mode, blob) = entry.split_once(' ').unwrap_or_default();
                let _ = writeln!(stream, "M {mode} :{} {}", marks[blob], quoted(path));
            }
            stream.push('\n');
        }
        let mut stream = String::new();
        let mut marks = BTreeMap::new();
        for (id, text) in &self.blobs {
            let mark = marks.len() + 1;
            marks.insert(id.clone(), mark);
            let _ = write!(stream, "blob\nmark :{mark}\ndata {}\n{text}\n", text.len());
        }
        for id in self.commits.keys() {
            write(self, id, &mut marks, &mut stream);
        }
        stream
    }

    /// Add what the tests asked since, unanswered, and give the files of it.
    fn add_asked(&mut self, group: &str) -> Vec<PathBuf> {
        let mut added = Vec::new();
        let Ok(files) = fs::read_dir(asked_of(group)) else {
            return added;
        };
        for file in files {
            let file = file.expect("a question").path();
            let text = fs::read(&file).expect("a question");
            let asked: Asked = serde_json::from_slice(&text).expect("a question");
            self.commits.extend(asked.commits);
            self.trees.extend(asked.trees);
            self.blobs.extend(asked.blobs);
            if !self
                .answers
                .iter()
                .any(|answer| answer.question == asked.question)
            {
                self.answers.push(Answer {
                    question: asked.question,
                    code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                    left: String::new(),
                });
            }
            added.push(file);
        }
        self.answers
            .sort_by(|one, other| one.question.cmp(&other.question));
        added
    }
}

/// Write the tree of `files`, whose bytes are there: its id.
fn written(repository: &Repository, files: &Files) -> String {
    let mut index = Index::new().expect("an index");
    for (path, entry) in files {
        let (mode, id) = entry.split_once(' ').expect("a mode and an id");
        let entry = IndexEntry {
            ctime: IndexTime::new(0, 0),
            mtime: IndexTime::new(0, 0),
            dev: 0,
            ino: 0,
            mode: u32::from_str_radix(mode, 8).expect("a mode"),
            uid: 0,
            gid: 0,
            file_size: 0,
            id: Oid::from_str(id).expect("an id"),
            flags: 0,
            flags_extended: 0,
            path: path.clone().into_bytes(),
        };
        index.add(&entry).expect(path);
    }
    let tree = index.write_tree_to(repository).expect("a tree");
    tree.to_string()
}

fn ref_names(repository: &Repository) -> Vec<String> {
    let names = repository.references().expect("refs");
    names
        .map(|found| found.expect("a ref").name().expect("a name").to_owned())
        .collect()
}

/// Leave `repository` in `work` with these refs alone: no commit checked out, no
/// file, an empty index and no merge under way.
fn start_anew(repository: &Repository, work: &Path, refs: &[String]) {
    repository.cleanup_state().expect("no merge");
    let mut index = repository.index().expect("the index");
    index.read(true).expect("the index");
    index.clear().expect("the index");
    index.write().expect("the index");
    for entry in fs::read_dir(work).expect("work") {
        let path = entry.expect("a file").path();
        if path.ends_with(".git") {
            continue;
        }
        if path.is_dir() {
            fs::remove_dir_all(&path).expect("a folder");
        } else {
            fs::remove_file(&path).expect("a file");
        }
    }
    for name in ref_names(repository) {
        if !refs.contains(&name) {
            let mut found = repository.find_reference(&name).expect(&name);
            found.delete().expect(&name);
        }
    }
    for name in ["FETCH_HEAD", "ORIG_HEAD"] {
        let file = repository.path().join(name);
        if file.exists() {
            fs::remove_file(file).expect(name);
        }
    }
    repository.set_head("refs/heads/none").expect("HEAD");
}

/// Ask an installed `git` in `folder`, a new one, each question of `group` again
/// and compare its answers; with `LARCH_UPDATE_RECORDED_GOLDENS=1` write them.
///
/// `run` runs `git` in a folder with these arguments and this input.
///
/// # Panics
/// When an answer differs.
pub fn check_recorded_git(
    group: &str,
    folder: &Path,
    run: impl Fn(&Path, &[&str], &str) -> process::Output,
) {
    let mut facts = read(group);
    let asked = if updating() {
        facts.add_asked(group)
    } else {
        Vec::new()
    };
    let must = |directory: &Path, arguments: &[&str], input: &str| {
        let output = run(directory, arguments, input);
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {arguments:?}: {said}");
    };
    for (id, text) in &facts.blobs {
        let now = blob_id(text.as_bytes()).expect("an id");
        assert_eq!(&now, id, "{group}.json names other bytes by this id");
    }
    let work = folder.join("work");
    fs::create_dir(&work).expect("work");
    must(&work, &["init", "-q", "-b", "main"], "");
    must(
        &work,
        &["fast-import", "--quiet", "--done"],
        &(facts.stream() + "done\n"),
    );
    let repository = Repository::open(&work).expect("work");
    for id in facts.commits.keys() {
        // The same content under another id would be another question.
        repository
            .find_reference(&format!("refs/recorded/{id}"))
            .map(|found| assert_eq!(found.target().expect("an id").to_string(), *id))
            .expect(id);
    }
    for (id, files) in &facts.trees {
        assert_eq!(&written(&repository, files), id, "{group}.json: a tree");
    }
    let served: Vec<String> = ref_names(&repository);
    let mut differ = Vec::new();
    for (number, answer) in facts.answers.iter_mut().enumerate() {
        let question = &answer.question;
        let words: Vec<&str> = question.arguments.iter().map(String::as_str).collect();
        let at = if question.files.is_empty() {
            work.clone()
        } else {
            folder.join(number.to_string())
        };
        if !question.files.is_empty() {
            fs::create_dir(&at).expect("folder");
            for (name, id) in &question.files {
                fs::write(at.join(name), &facts.blobs[id]).expect(name);
            }
        }
        // What one question left must not answer the next.
        start_anew(&repository, &work, &served);
        if let Some(head) = &question.head {
            must(&work, &["checkout", "-q", "-f", "--detach", head], "");
        }
        for (name, id) in &question.refs {
            if name == "FETCH_HEAD" {
                fs::write(repository.path().join(name), format!("{id}\t\t.\n")).expect(name);
            } else {
                let id = Oid::from_str(id).expect("an id");
                repository.reference(name, id, true, "").expect(name);
            }
        }
        if let (Some(branch), Some(head)) = (&question.branch, &question.head) {
            let name = format!("refs/heads/{branch}");
            let id = Oid::from_str(head).expect("an id");
            repository.reference(&name, id, true, "").expect(&name);
            repository.set_head(&name).expect(&name);
        }
        let output = run(&at, &words, "");
        let new = Answer {
            question: question.clone(),
            code: output.status.code().unwrap_or(-1),
            stdout: text_of(&output.stdout, "an answer"),
            stderr: text_of(&output.stderr, "an answer"),
            left: if words[0] == "merge" {
                left_by_merge(&work).expect("what the merge left")
            } else {
                String::new()
            },
        };
        let same = |one: &Answer, other: &Answer| {
            (one.code, &one.stdout, &one.stderr, &one.left)
                == (other.code, &other.stdout, &other.stderr, &other.left)
        };
        if !same(answer, &new) {
            differ.push(format!(
                "recorded: {answer:#?}\nthe installed git: {new:#?}"
            ));
            *answer = new;
        }
    }
    if updating() {
        write(group, &facts, asked);
        return;
    }
    assert!(!facts.answers.is_empty(), "{group} has no question");
    assert!(differ.is_empty(), "{}", differ.join("\n"));
}

/// Write the answers of `group`, and only then delete the questions `asked`: a
/// failure before that leaves them to be answered.
fn write(group: &str, facts: &Facts, asked: Vec<PathBuf>) {
    let text = serde_json::to_string_pretty(facts).expect("facts") + "\n";
    let file = file_of(group);
    fs::create_dir_all(file.parent().expect("a folder")).expect("folder");
    let new = file.with_extension("new");
    fs::write(&new, text).expect("facts");
    fs::rename(&new, &file).expect("facts");
    for question in asked {
        fs::remove_file(question).expect("a question");
    }
}

/// The groups that have answers, or questions in an update.
#[must_use]
pub fn recorded_groups() -> Vec<String> {
    let names = |folder: PathBuf| {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.filter_map(|entry| {
            let path = entry.path();
            Some(path.file_stem()?.to_str()?.to_owned())
        })
    };
    let mut groups: Vec<String> = names(from_root("test_data/git-answers")).collect();
    if updating() {
        groups.extend(names(from_root("target/git-questions")));
    }
    groups.sort();
    groups.dedup();
    groups
}

/// `git <arguments>` as [`RecordedGit`] carries it out without a record, for its
/// contracts with the installed `git`.
///
/// # Errors
/// Says why the command fails.
///
/// # Panics
/// For any form that isn't in the closed list.
#[track_caller]
pub fn git_of_larch(directory: &Path, arguments: &[&str]) -> Result<String, String> {
    let printed = Call::new(directory, arguments).run_for_larch()?;
    Ok(printed.trim_end_matches('\n').to_owned())
}

#[cfg(test)]
mod tests {
    use super::{super::git, question};
    use crate::RunFolder;
    use std::{fs, panic::catch_unwind, path::Path};

    /// Two commits, the second with the file `new/file`: their ids.
    fn two(at: &Path) -> [String; 2] {
        git(at, &["init", "-q"]);
        git(at, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let one = git(at, &["rev-parse", "HEAD"]);
        fs::create_dir(at.join("new")).expect("folder");
        fs::write(at.join("new/file"), "x\n").expect("file");
        git(at, &["add", "new/file"]);
        git(at, &["commit", "-q", "-m", "two"]);
        let two = git(at, &["rev-parse", "HEAD"]);
        git(at, &["checkout", "-q", "--detach", &one]);
        [one, two]
    }

    fn refusal(at: &Path, words: &[&str]) -> String {
        *catch_unwind(|| question(at, words))
            .expect_err("a refusal")
            .downcast::<String>()
            .expect("text")
    }

    #[test]
    fn a_diff_is_recorded_only_in_the_forms_that_larch_sends() {
        let folder = RunFolder::new();
        let at = folder.path();
        let [one, two] = two(at);
        let numstat = ["diff", "--no-ext-diff", "--numstat", "-z", "-M50%"];
        let literal = ":(top,literal)new/file";
        for words in [
            vec!["diff", "--no-ext-diff", &one, &two],
            vec!["diff", "--no-ext-diff", &one, &two, "--", literal],
            [&numstat[..], &["HEAD", &two]].concat(),
        ] {
            assert!(question(at, &words).expect("asked").is_some(), "{words:?}");
        }
        for words in [
            vec!["diff", "--no-ext-diff", "-Oorder", &one, &two],
            vec!["diff", &one, &two],
            vec!["diff", "--no-ext-diff", "--cached", &one, &two],
            vec!["diff", "--no-ext-diff", &one],
            vec!["diff", "--no-ext-diff", &one, "main"],
            vec!["diff", "--no-ext-diff", &one, &two, "--", "new/*"],
        ] {
            let said = refusal(at, &words);
            assert!(said.contains("another form of a diff"), "{words:?}: {said}");
        }
    }

    #[test]
    fn a_diff_under_attributes_or_of_a_lost_file_is_refused() {
        let folder = RunFolder::new();
        let at = folder.path();
        let [one, two] = two(at);
        let words = ["diff", "--no-ext-diff", &one, &two];
        assert!(question(at, &words).expect("asked").is_some());
        // Not in the index, nor above a file that is.
        fs::create_dir_all(at.join("new")).expect("folder");
        let attributes = at.join("new/.gitattributes");
        fs::write(&attributes, "* -diff\n").expect("attributes");
        assert!(refusal(at, &words).contains("a diff under attributes"));
        fs::remove_file(attributes).expect("gone");
        // Damaged, then gone.
        let bytes = at.join(".git/objects/58/7be6b4c3f93f93c489c0111bba5596147a26cb");
        let whole = fs::read(&bytes).expect("the file's bytes");
        fs::remove_file(&bytes).expect("a file that may be written");
        fs::write(&bytes, &whole[..whole.len() / 2]).expect("half of them");
        assert!(refusal(at, &words).contains("whose bytes are lost"));
        fs::remove_file(&bytes).expect("gone");
        assert!(refusal(at, &words).contains("whose bytes are lost"));
    }

    #[test]
    fn a_diff_of_a_name_that_is_a_file_too_is_refused() {
        let folder = RunFolder::new();
        let at = folder.path();
        let [one, _] = two(at);
        fs::write(at.join(".git/info/exclude"), "HEAD\n").expect("exclude");
        fs::write(at.join("HEAD"), "").expect("a file");
        let words = ["diff", "--no-ext-diff", "HEAD", &one];
        assert!(refusal(at, &words).contains("a file of the same name"));
        let words = ["diff", "--no-ext-diff", "HEAD", &one, "--"];
        assert!(question(at, &words).expect("asked").is_some());
    }
}
