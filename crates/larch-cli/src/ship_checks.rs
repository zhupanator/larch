//! The local checks of `ship pr` (#10575).
//!
//! A push waits only for what the repository's own instructions demand before
//! it. The check of the review's changes runs after the push, beside CI, in a
//! checkout of its own, and has to pass before the run ends or merges.

use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        mpsc::{Receiver, RecvTimeoutError, channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use larch_adapters::{GitRef, GixRepository, WorktreePath, WorktreeRequest};
use larch_core::{
    ChildEnvironment, Head, ObjectId, RepositoryRead as _, Revision,
    checked_run::{CheckEnd, CheckState},
    implement::{checks_run_relevant_args, parse_whitespace_kv_line},
    private_atomic_write,
    review_engine::checks::{INSTRUCTIONS, may_be_vouched},
};

use crate::{
    changed_files::committed_paths,
    checks_run_commands::records::{Place, asked_place, starts},
    child_process::ShutdownScope,
    git_command_runtime::GitCommandRuntime,
    implement_child_seam::{background_larch, delegate_larch_with_options},
    implement_commit_route_commands::working_tree_paths,
    programs::handed_on,
    review_engine_commands::checks::{demanded_at, list_in, recorded},
};

/// Step 6 leaves this file for the check of the review's changes. It holds the
/// commit that the check passed on, if any.
const CHECK_DUE: &str = ".step6-check-due";
/// The demands of the repository's instructions, as the main agent read them.
const DEMANDED_LIST: &str = "demanded.json";
/// The same for what is due only before the merge, if anything is.
const DEMANDED_MERGE_LIST: &str = "demanded-merge.json";
/// What they demand before a push and larch can't start, which the main agent runs.
const BY_HAND: &str = "demanded-by-hand.txt";
/// The same for what is due only before the merge.
const MERGE_BY_HAND: &str = "demanded-merge-by-hand.txt";
/// What the last failed demanded check said, for the fixer.
const DEMANDED_FAILURE: &str = "demanded-check-failure.md";
/// What the list of demanded checks was written for.
const DEMANDED_FOR: &str = "demanded-for.json";
/// So often in a row the main agent may be asked for the same.
const REFUSALS: u32 = 3;
const BESIDE_SITE: &str = "step8-beside";
const BESIDE_CHECKOUT: &str = "beside-ci-checkout";
/// After that the check runs in the worktree instead.
const BESIDE_LIMIT: Duration = Duration::from_mins(15);
/// A fault found so soon after the push is repaired at once.
pub const QUICK: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 60 });
const DEMANDED_SECONDS: u64 = 3_600;

/// Note that the check of the review's changes is still to run.
pub fn owe_check(tmpdir: &Path) -> io::Result<()> {
    fs::write(tmpdir.join(CHECK_DUE), "")
}

/// Whether the check is due and hasn't passed on the commit now checked out.
pub fn check_is_owed(tmpdir: &Path, repo_root: &Path) -> bool {
    match fs::read_to_string(tmpdir.join(CHECK_DUE)) {
        Err(error) => error.kind() != io::ErrorKind::NotFound,
        Ok(passed) => head_of(repo_root).map_or(true, |head| passed.trim() != head.to_hex()),
    }
}

/// Note that the check passed on `head`, if it was due.
pub fn settle_check(tmpdir: &Path, head: &ObjectId) {
    let due = tmpdir.join(CHECK_DUE);
    if due.exists() {
        // Unwritten, it stays owed.
        let _ = private_atomic_write(&due, &format!("{}\n", head.to_hex()), tmpdir);
    }
}

pub fn head_of(repo_root: &Path) -> Result<ObjectId, String> {
    GixRepository::open(repo_root)
        .and_then(|repository| repository.resolve_revision(&Revision::new(b"HEAD")))
        .map_err(|error| error.to_string())
}

/// How the check beside CI stands.
#[derive(Debug, Eq, PartialEq)]
enum Stand {
    Running,
    Passed,
    /// What it found, or why it has no result.
    Fault(String),
}

/// The check that runs beside CI. Dropping it stops the check, which stays owed.
pub struct Beside {
    tmpdir: PathBuf,
    /// The thread's own, so that it ends with the thread.
    scope: Weak<ShutdownScope>,
    ended: Receiver<Stand>,
    stand: Stand,
    /// The commit that it checks, or why that can't be told.
    head: Result<ObjectId, String>,
    thread: Option<JoinHandle<()>>,
}

impl Beside {
    /// Check the commit now checked out at `repo_root`, if the check is owed.
    pub fn start(tmpdir: &Path, repo_root: &Path) -> Option<Self> {
        if !check_is_owed(tmpdir, repo_root) {
            return None;
        }
        let head = head_of(repo_root);
        let scope = Arc::new(ShutdownScope::enter());
        let larch = background_larch();
        let (sender, ended) = channel();
        let stop = Arc::downgrade(&scope);
        let thread = thread::spawn({
            let (tmpdir, repo_root) = (tmpdir.to_owned(), repo_root.to_owned());
            let head = head.clone();
            handed_on(move || {
                let checkout = tmpdir.join(BESIDE_CHECKOUT);
                // A killed run may have left one.
                remove_checkout(&repo_root, &checkout);
                let end = (head.and_then(|head| add_checkout(&repo_root, &checkout, &head)))
                    .and_then(|()| {
                        let output = larch(
                            &checks_run_relevant_args(BESIDE_SITE, &tmpdir, &checkout),
                            &[
                                (ChildEnvironment::ClaudeProjectDir, checkout.clone().into()),
                                (ChildEnvironment::RepoRoot, checkout.clone().into()),
                                (ChildEnvironment::ImplementTmpdir, tmpdir.clone().into()),
                            ],
                            &checkout,
                            BESIDE_LIMIT,
                            &scope,
                        )?;
                        Ok(if output.status().success() {
                            Stand::Passed
                        } else {
                            Stand::Fault(found(&String::from_utf8_lossy(output.stdout())))
                        })
                    });
                remove_checkout(&repo_root, &checkout);
                let _ = sender.send(end.unwrap_or_else(|why| Stand::Fault(no_result(&why))));
            })
        });
        Some(Self {
            tmpdir: tmpdir.to_owned(),
            scope: stop,
            ended,
            stand: Stand::Running,
            head,
            thread: Some(thread),
        })
    }

    /// Have the check that is owed run on the commit now checked out. One of another
    /// commit, such as that before a rebase, ends.
    pub fn follow(beside: &mut Option<Self>, tmpdir: &Path, repo_root: &Path) {
        if (beside.as_ref()).is_some_and(|check| check.head == head_of(repo_root)) {
            return;
        }
        // Both use the one checkout.
        *beside = None;
        *beside = Self::start(tmpdir, repo_root);
    }

    /// What the check found, if it ends with a fault within `limit`.
    pub fn fault_within(&mut self, limit: Duration) -> Option<&str> {
        if self.stand == Stand::Running {
            match self.ended.recv_timeout(limit) {
                Ok(stand) => self.stand = stand,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.stand = Stand::Fault(no_result("its thread broke off"));
                }
            }
            if let (Stand::Passed, Ok(head)) = (&self.stand, &self.head) {
                settle_check(&self.tmpdir, head);
            }
        }
        match &self.stand {
            Stand::Fault(what) => Some(what),
            Stand::Running | Stand::Passed => None,
        }
    }

    /// The same at the check's end, which its own limit brings. `None` says that it
    /// passed.
    pub fn fault(&mut self) -> Option<&str> {
        self.fault_by(BESIDE_LIMIT * 2)
    }

    fn fault_by(&mut self, limit: Duration) -> Option<&str> {
        self.fault_within(limit);
        if self.stand == Stand::Running {
            self.stand = Stand::Fault(no_result("it didn't end in time"));
        }
        self.fault_within(Duration::ZERO)
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        if let Some(scope) = self.scope.upgrade() {
            scope.cancellation().cancel();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn no_result(why: &str) -> String {
    format!("It has no result: {why}\n")
}

/// The digest that a failed `checks run-relevant` names, or its answer.
fn found(answer: &str) -> String {
    let answer = answer.lines().next().unwrap_or("it gave no answer");
    parse_whitespace_kv_line(answer)
        .get("DIGEST_FILE")
        .and_then(|file| fs::read_to_string(file).ok())
        .unwrap_or_else(|| format!("{answer}\n"))
}

fn add_checkout(repo_root: &Path, checkout: &Path, head: &ObjectId) -> Result<(), String> {
    worktree(
        repo_root,
        WorktreeRequest::Add {
            branch: None,
            detach: true,
            path: WorktreePath::new(checkout).map_err(|error| error.to_string())?,
            start_point: Some(GitRef::new(head.to_hex()).map_err(|error| error.to_string())?),
        },
    )
}

fn remove_checkout(repo_root: &Path, checkout: &Path) {
    if checkout.exists()
        && let Ok(path) = WorktreePath::new(checkout)
    {
        let _ = worktree(repo_root, WorktreeRequest::Remove { force: true, path });
        let _ = fs::remove_dir_all(checkout);
    }
}

fn worktree(repo_root: &Path, request: WorktreeRequest) -> Result<(), String> {
    let git = GitCommandRuntime::for_repository(repo_root)?;
    git.runtime
        .block_on(git.git_cli().worktree(request, &git.cancellation))
        .map(|_| ())
        .map_err(|_| "its checkout could not be made".to_owned())
}

/// Why a push may not go out yet.
#[derive(Debug)]
pub enum Hold {
    /// The list of demanded checks is missing or doesn't hold.
    List(String),
    /// A demanded check failed. The file has what it said.
    Failed { check: String, evidence: PathBuf },
    /// Nothing can be told, as when a check was stopped from outside.
    Untold(String),
}

/// Hold the list of demanded checks against the repository's instructions.
///
/// # Errors
/// What is wrong with it, or that it was refused too often. A repository without
/// instructions needs no list.
pub fn demanded_list(tmpdir: &Path, repo_root: &Path) -> Result<(), Hold> {
    asked_for(tmpdir, "list", listed(tmpdir, repo_root))
}

/// Count the refusals of one `kind` in a row. Past the limit the run stalls.
fn asked_for(tmpdir: &Path, kind: &str, result: Result<(), String>) -> Result<(), Hold> {
    let count = tmpdir.join(format!("demanded-{kind}-refusals"));
    let before = match fs::read_to_string(&count) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.to_string()),
        Ok(text) => (text.trim().parse::<u32>()).map_err(|error| error.to_string()),
    };
    let before = before.map_err(|why| Hold::Untold(format!("{}: {why}", count.display())))?;
    let over = result.is_ok() || before >= REFUSALS;
    let noted = if !over {
        private_atomic_write(&count, &format!("{}\n", before + 1), tmpdir)
            .map_err(|error| error.to_string())
    } else if before > 0 {
        fs::remove_file(&count).map_err(|error| error.to_string())
    } else {
        Ok(())
    };
    noted.map_err(Hold::Untold)?;
    result.map_err(|why| {
        if over {
            Hold::Untold(format!(
                "refused more than {REFUSALS} times in a row: {why}"
            ))
        } else {
            Hold::List(why)
        }
    })
}

fn listed(tmpdir: &Path, repo_root: &Path) -> Result<(), String> {
    let list = tmpdir.join(DEMANDED_LIST);
    let place = asked_place(repo_root, None, tmpdir)?;
    let head = place
        .repository
        .resolve_revision(&Revision::new(b"HEAD"))
        .map_err(|error| error.to_string())?;
    let now = WrittenFor::now(&place, &head)?;
    let is_new = !list.exists();
    if is_new {
        private_atomic_write(&list, "{\"read\": [], \"checks\": []}\n", tmpdir)
            .map_err(|error| error.to_string())?;
    } else {
        let read = list_in(&list)?.read;
        if let Some(why) = (!read.is_empty())
            .then(|| now.news_since(tmpdir, &place, &read))
            .transpose()?
            .flatten()
        {
            set_aside(tmpdir)?;
            now.keep(tmpdir)?;
            return Err(format!(
                "{} is due again, since {why}. Larch set it and the other lists aside as `*-before.*`",
                list.display()
            ));
        }
    }
    if let Err(why) = demanded_at(&place, &head, &list) {
        // What answers this refusal is written for the change as it is now.
        now.keep(tmpdir)?;
        if is_new {
            let _ = fs::remove_file(&list);
            return Err(format!("{} is missing", list.display()));
        }
        return Err(why);
    }
    startable(tmpdir, repo_root, &list)
}

/// What the lists of demanded checks were asked for.
#[derive(Deserialize, Serialize)]
struct WrittenFor {
    /// The commit whose instructions are accepted.
    at: String,
    /// The paths that the change touches.
    paths: BTreeSet<String>,
}

impl WrittenFor {
    fn now(place: &Place, head: &ObjectId) -> Result<Self, String> {
        let base = place.accepted_base(head)?;
        let paths = match &base {
            Some(base) => committed_paths(&place.repository, Some(&base.to_hex()))
                .map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        Ok(Self {
            at: base.as_ref().unwrap_or(head).to_hex(),
            paths: paths.into_iter().collect(),
        })
    }

    fn keep(&self, tmpdir: &Path) -> Result<(), String> {
        let text = serde_json::to_string(self).map_err(|error| error.to_string())?;
        private_atomic_write(&tmpdir.join(DEMANDED_FOR), &text, tmpdir)
            .map_err(|error| error.to_string())
    }

    /// What is new since the lists were asked for, that a demand may depend on. They
    /// name `read` as the instructions.
    fn news_since(
        &self,
        tmpdir: &Path,
        place: &Place,
        read: &[String],
    ) -> Result<Option<String>, String> {
        let before = fs::read_to_string(tmpdir.join(DEMANDED_FOR)).ok();
        let Some(before) = before.and_then(|text| serde_json::from_str::<Self>(&text).ok()) else {
            return Ok(Some("nothing tells which change it is for".to_owned()));
        };
        if before.at != self.at {
            let commit = |id: &str| {
                let revision = Revision::new(id);
                (place.repository.resolve_revision(&revision)).map_err(|error| error.to_string())
            };
            let (then, now) = (commit(&before.at)?, commit(&self.at)?);
            for file in (INSTRUCTIONS.into_iter()).chain(read.iter().map(String::as_str)) {
                if place.text_at(&then, file)? != place.text_at(&now, file)? {
                    return Ok(Some(format!("{file} has another text")));
                }
            }
        }
        let path = self.paths.symmetric_difference(&before.paths).next();
        Ok(path.map(|path| format!("the change touches other paths, such as {path}")))
    }
}

/// Keep the lists under other names, for the agent to start from. The first is the last
/// to go, so that a run that broke off here goes on.
fn set_aside(tmpdir: &Path) -> Result<(), String> {
    for list in [BY_HAND, MERGE_BY_HAND, DEMANDED_MERGE_LIST, DEMANDED_LIST] {
        let (name, extension) = list.split_once('.').unwrap_or((list, ""));
        match fs::rename(
            tmpdir.join(list),
            tmpdir.join(format!("{name}-before.{extension}")),
        ) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(format!("{list}: {error}"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Whether `checks run` starts each check of `list`.
fn startable(tmpdir: &Path, repo_root: &Path, list: &Path) -> Result<(), String> {
    for demand in list_in(list)?.checks {
        starts(repo_root, tmpdir, &demand, list)
            .map_err(|why| format!("{}: `{}`: {why}", list.display(), demand.words.join(" ")))?;
    }
    Ok(())
}

/// Whether what `list` names, if anything, passed by hand on the commit now
/// checked out. The file beside it says so: the commit's id, then each check that
/// passed there. So a new commit and a check that is added later are asked for.
fn by_hand(tmpdir: &Path, repo_root: &Path, list: &str) -> Result<(), String> {
    let list = tmpdir.join(list);
    let named = match fs::read_to_string(&list) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        text => text.map_err(|error| format!("{}: {error}", list.display()))?,
    };
    let head = head_of(repo_root)?.to_hex();
    let told = fs::read_to_string(list.with_extension("passed")).unwrap_or_default();
    let mut told = lines(&told);
    let there: Vec<&str> = if told.next() == Some(head.as_str()) {
        told.collect()
    } else {
        Vec::new()
    };
    let due: Vec<String> = lines(&named)
        .filter(|check| !there.contains(check))
        .map(|check| format!("`{check}`"))
        .collect();
    if due.is_empty() {
        return Ok(());
    }
    // What is due comes last, since a long detail is cut.
    Err(format!(
        "run by hand on {head} what {} names and is still due, then write that id and, below it, each check that passed there to the `.passed` file beside it. Due: {}",
        list.display(),
        due.join(", ")
    ))
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

/// Run what the repository's instructions demand before a push, on the commit
/// now checked out at `repo_root`.
///
/// # Errors
/// Why the push has to wait.
pub fn demanded_checks(tmpdir: &Path, repo_root: &Path) -> Result<(), Hold> {
    demanded_list(tmpdir, repo_root)?;
    asked_for(tmpdir, "by-hand", by_hand(tmpdir, repo_root, BY_HAND))?;
    run_list(tmpdir, repo_root, &tmpdir.join(DEMANDED_LIST))
}

/// The same for what they demand only before the merge.
///
/// # Errors
/// Why the merge has to wait.
pub fn demanded_merge_checks(tmpdir: &Path, repo_root: &Path) -> Result<(), Hold> {
    let list = tmpdir.join(DEMANDED_MERGE_LIST);
    let is_listed = list.exists();
    if is_listed {
        asked_for(tmpdir, "merge-list", startable(tmpdir, repo_root, &list))?;
    }
    asked_for(
        tmpdir,
        "merge-by-hand",
        by_hand(tmpdir, repo_root, MERGE_BY_HAND),
    )?;
    if !is_listed {
        return Ok(());
    }
    run_list(tmpdir, repo_root, &list)
}

/// The branch and the commit that are checked out.
fn checked_out(repo_root: &Path) -> Result<Head, Hold> {
    GixRepository::open(repo_root)
        .and_then(|repository| repository.head())
        .map_err(|error| Hold::Untold(error.to_string()))
}

fn run_list(tmpdir: &Path, repo_root: &Path, list: &Path) -> Result<(), Hold> {
    let records = || recorded(&tmpdir.join("checks")).map_err(Hold::Untold);
    let before = checked_out(repo_root)?;
    for demand in list_in(list).map_err(Hold::List)?.checks {
        #[rustfmt::skip]
        let mut arguments = vec![
            "checks".into(), "run".into(), "--once".into(),
            "--demanded".into(), list.into(), "--repo-root".into(), repo_root.into(),
            "--tmpdir".into(), tmpdir.into(), "--timeout-s".into(), DEMANDED_SECONDS.to_string().into(),
        ];
        if !demand.directory.is_empty() {
            arguments.extend(["--directory".into(), demand.directory.clone().into()]);
        }
        arguments.push("--".into());
        arguments.extend(demand.words.iter().map(Into::into));
        let check = demand.words.join(" ");
        let earlier = records()?.len();
        let output = delegate_larch_with_options(
            &arguments,
            &[(ChildEnvironment::ImplementTmpdir, tmpdir.into())],
            Duration::from_secs(DEMANDED_SECONDS + 60),
        )
        .map_err(|why| Hold::Untold(format!("`{check}`: {why}")))?;
        let said = String::from_utf8_lossy(output.stdout()).into_owned();
        let failed = |said: &str| {
            let evidence = tmpdir.join(DEMANDED_FAILURE);
            private_atomic_write(&evidence, said, tmpdir)
                .map_err(|error| Hold::Untold(error.to_string()))?;
            Err(Hold::Failed {
                check: check.clone(),
                evidence,
            })
        };
        // The record tells how the check ended. The exit status may be the check's
        // own, and so the same as one that larch refuses with.
        let state = records()?
            .into_iter()
            .nth(earlier)
            .map(|launch| launch.state);
        match state {
            None => {
                let why = String::from_utf8_lossy(output.stderr());
                return asked_for(tmpdir, "start", Err(format!("`{check}`: {}", why.trim())));
            }
            Some(CheckState::Ended(record)) => match record.end {
                // Also when larch can't read its output: a demanded command's own
                // word counts, unless larch saw a failure there, or that nothing ran.
                CheckEnd::Exited(0)
                    if record.verdict.is_success() || may_be_vouched(&record).is_ok() => {}
                CheckEnd::Cancelled | CheckEnd::Lost(_) => {
                    return Err(Hold::Untold(format!("`{check}` was stopped")));
                }
                _ => return failed(&said),
            },
            Some(_) => return Err(Hold::Untold(format!("`{check}` was stopped"))),
        }
        // What passed before it, and by hand, passed on another commit.
        if checked_out(repo_root)? != before {
            return failed(&format!(
                "`{check}` ended with 0, but another commit or branch is checked out since. Nothing was pushed or merged. Keep of its commits what belongs to the change, on the run's branch. The checks then run there.\n"
            ));
        }
        let changed = working_tree_paths(repo_root)
            .ok_or_else(|| Hold::Untold("the checkout's state can't be read".to_owned()))?;
        if !changed.is_empty() {
            return failed(&format!(
                "`{check}` ended with 0, but left changes that no commit holds. Commit what belongs to the change, and let Git ignore what the check only produces:\n{}\n",
                changed.join("\n")
            ));
        }
    }
    asked_for(tmpdir, "start", Ok(()))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{
        implement_child_seam::{clear_hooks, install_larch},
        programs::set_test_programs,
    };
    use larch_core::{ProcessOutput, ProcessStatus};
    use larch_test_support::{AnsweringRunner, ProcessOutputBuilder, git, git_try};
    use std::ffi::OsString;
    use tempfile::TempDir;

    pub fn output(code: i32, stdout: &str, stderr: &str) -> ProcessOutput {
        ProcessOutput::new(
            ProcessStatus::new(code == 0, Some(code)),
            stdout.into(),
            stderr.into(),
            false,
            false,
        )
    }

    /// What `checks run` leaves in `tmpdir` of a check that ended with `code`.
    pub fn ran(tmpdir: &Path, code: i32) {
        ran_as(
            tmpdir,
            code,
            if code == 0 { "unverified" } else { "failed" },
            true,
        );
    }

    fn ran_as(tmpdir: &Path, code: i32, verdict: &str, vouchable: bool) {
        let checks = tmpdir.join("checks");
        let number = (1..100)
            .find(|number| !checks.join(number.to_string()).exists())
            .expect("a number");
        let directory = checks.join(number.to_string());
        fs::create_dir_all(&directory).expect("record");
        let record = serde_json::json!({
            "schema_version": 1, "command": ["make", "test"], "repo_root": "/r",
            "working_directory": "/r", "head": "-", "started_at": 0, "seconds": 0,
            "end": {"exited": code}, "verdict": verdict,
            "why": "", "exit": 80, "log_complete": true, "stdout_bytes": 0, "stderr_bytes": 0,
            "tests": null, "warnings": 0, "vouchable": vouchable,
        });
        fs::write(checks.join("lock"), "").expect("lock");
        for name in ["start.json", "result.json"] {
            fs::write(directory.join(name), record.to_string()).expect("record");
        }
    }

    /// The value behind `name` in a command's arguments.
    pub fn value(arguments: &[OsString], name: &str) -> PathBuf {
        let at = arguments.iter().position(|word| word == name);
        arguments[at.expect("the option") + 1].clone().into()
    }

    /// A checkout on `feature/ship`, one commit ahead of the `main` of its `origin`, with
    /// `instructions` as its AGENTS.md.
    pub fn made_up(root: &Path, instructions: Option<&str>) -> PathBuf {
        let repo = root.join("repo");
        fs::create_dir(&repo).expect("repo");
        let origin = root.join("origin.git");
        let origin = origin.to_str().expect("a UTF-8 path");
        git(root, &["init", "--quiet", "--bare", origin]);
        git(&repo, &["init", "--quiet", "--initial-branch=main"]);
        git(&repo, &["config", "user.name", "Test"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        if let Some(text) = instructions {
            fs::write(repo.join("AGENTS.md"), text).expect("instructions");
        }
        fs::write(repo.join("code.py"), "one\n").expect("code");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "base"]);
        git(&repo, &["remote", "add", "origin", origin]);
        git(&repo, &["push", "--quiet", "origin", "main"]);
        git(&repo, &["checkout", "--quiet", "-b", "feature/ship"]);
        commit(&repo, "two\n");
        answer_git(root);
        repo.canonicalize().expect("real path")
    }

    /// Put the branch's changes on top of `main` as one commit.
    fn rebase(repo: &Path) {
        let code = fs::read_to_string(repo.join("code.py")).expect("code");
        git(repo, &["reset", "--quiet", "--hard", "main"]);
        commit(repo, &code);
    }

    /// Carry out the driver's own git commands in the test's process.
    fn answer_git(root: &Path) {
        let (root, origin) = (root.to_owned(), root.join("origin.git"));
        set_test_programs(Arc::new(AnsweringRunner::new(move |asked| {
            let line = asked.line();
            let (&"git", arguments) = line.split_first()? else {
                return None;
            };
            Some(match arguments {
                ["ls-remote", .., branch] => {
                    let head = git_try(&origin, &["rev-parse", branch]);
                    let said = head.map(|head| format!("{head}\t{branch}\n"));
                    ProcessOutputBuilder::success()
                        .stdout(said.unwrap_or_default())
                        .build()
                }
                // The tests move no `main`.
                ["fetch", ..] => ProcessOutputBuilder::success().build(),
                ["push", options @ .., remote, refspec] => {
                    let lease = options
                        .iter()
                        .find(|option| option.starts_with("--force"))?;
                    let (_, expected) = lease.rsplit_once(':')?;
                    let (_, branch) = refspec.split_once(':')?;
                    let there = git_try(&origin, &["rev-parse", branch]).unwrap_or_default();
                    assert_eq!(there, expected, "the lease");
                    asked.git(&["push", "--quiet", "--force", remote, refspec])
                }
                ["rebase", ..] => {
                    rebase(&root.join("repo"));
                    ProcessOutputBuilder::success().build()
                }
                _ => asked.git(arguments),
            })
        })));
    }

    pub fn commit(repo: &Path, code: &str) {
        fs::write(repo.join("code.py"), code).expect("code");
        git(repo, &["commit", "--quiet", "-am", "change"]);
    }

    fn places(instructions: Option<&str>) -> (TempDir, PathBuf, PathBuf) {
        let root = TempDir::new().expect("root");
        let repo = made_up(root.path(), instructions);
        let tmpdir = root.path().join("private");
        fs::create_dir(&tmpdir).expect("private directory");
        let tmpdir = tmpdir.canonicalize().expect("real path");
        (root, repo, tmpdir)
    }

    #[test]
    fn the_check_beside_ci_leaves_the_worktree_alone() {
        let (_root, repo, tmpdir) = places(None);
        assert!(Beside::start(&tmpdir, &repo).is_none(), "nothing is owed");
        let digest = tmpdir.join("digest.txt");
        fs::write(&digest, "code.py:1: a fault\n").expect("digest");
        for passes in [false, true] {
            owe_check(&tmpdir).expect("owed");
            // What the coder does meanwhile stays out of the check.
            fs::write(repo.join("code.py"), "in work\n").expect("work");
            let digest = digest.clone();
            install_larch(move |arguments, environment| {
                assert_eq!(arguments[..2], ["checks", "run-relevant"]);
                let checkout = value(arguments, "--repo-root");
                assert!(
                    environment.contains(&(ChildEnvironment::RepoRoot, checkout.clone().into()))
                );
                let code = checkout.join("code.py");
                assert_eq!(fs::read_to_string(&code).expect("code"), "two\n");
                fs::write(code, "formatted\n").expect("the check's own edit");
                Ok(if passes {
                    output(0, "RELEVANT_CHECKS_OK=true\n", "")
                } else {
                    output(
                        1,
                        &format!("STATUS=fail DIGEST_FILE={}\n", digest.display()),
                        "",
                    )
                })
            });
            let mut beside = Beside::start(&tmpdir, &repo).expect("the check");
            let fault = beside.fault().map(str::to_owned);
            drop(beside);
            assert_eq!(fault.is_none(), passes);
            assert!(passes || fault.as_deref() == Some("code.py:1: a fault\n"));
            assert_eq!(check_is_owed(&tmpdir, &repo), !passes, "a fault stays owed");
            assert_eq!(
                fs::read_to_string(repo.join("code.py")).expect("code"),
                "in work\n"
            );
            assert!(!tmpdir.join(BESIDE_CHECKOUT).exists());
            assert!(!repo.join(".git/worktrees/beside-ci-checkout").exists());
        }
        clear_hooks();
    }

    #[test]
    fn a_broken_check_beside_ci_stays_owed_and_starts_again() {
        let (_root, repo, tmpdir) = places(None);
        owe_check(&tmpdir).expect("owed");
        // A killed run left its checkout, of an older commit.
        let head = head_of(&repo).expect("head");
        add_checkout(&repo, &tmpdir.join(BESIDE_CHECKOUT), &head).expect("left over");
        commit(&repo, "three\n");
        install_larch(|_, _| Err("the process was cancelled".to_owned()));
        let mut beside = Beside::start(&tmpdir, &repo).expect("the check");
        let fault = beside.fault().expect("no result").to_owned();
        assert!(
            fault.contains("no result: the process was cancelled"),
            "{fault}"
        );
        assert!(check_is_owed(&tmpdir, &repo));
        install_larch(|arguments, _| {
            let code = value(arguments, "--repo-root").join("code.py");
            assert_eq!(fs::read_to_string(code).expect("code"), "three\n");
            Ok(output(0, "", ""))
        });
        let mut beside = Beside::start(&tmpdir, &repo).expect("the check again");
        assert_eq!(beside.fault(), None);
        assert_eq!(beside.fault(), None, "it stays passed");
        assert!(!check_is_owed(&tmpdir, &repo));
        // That says nothing of the next commit.
        commit(&repo, "rebased\n");
        assert!(check_is_owed(&tmpdir, &repo));
        clear_hooks();
    }

    #[test]
    fn a_check_beside_ci_that_says_nothing_has_not_passed() {
        let (_root, repo, tmpdir) = places(None);
        owe_check(&tmpdir).expect("owed");
        install_larch(|_, _| panic!("the worker is lost"));
        let mut beside = Beside::start(&tmpdir, &repo).expect("the check");
        let fault = beside.fault().expect("no result").to_owned();
        assert!(fault.contains("no result"), "{fault}");
        drop(beside);
        let (answer, answered) = channel();
        let answered = std::sync::Mutex::new(answered);
        install_larch(move |_, _| {
            let end = (answered.lock().expect("answer")).recv_timeout(Duration::from_mins(1));
            end.expect("an end");
            Ok(output(0, "", ""))
        });
        let mut beside = Beside::start(&tmpdir, &repo).expect("the check again");
        let soon = Duration::from_millis(1);
        assert_eq!(beside.fault_within(soon), None, "it still runs");
        let fault = beside.fault_by(soon).expect("no result in time").to_owned();
        assert!(fault.contains("no result"), "{fault}");
        answer.send(()).expect("end it");
        drop(beside);
        assert!(check_is_owed(&tmpdir, &repo));
        clear_hooks();
    }

    #[test]
    fn a_repository_without_instructions_needs_no_list() {
        let (_root, repo, tmpdir) = places(None);
        install_larch(|_, _| panic!("nothing is demanded"));
        demanded_checks(&tmpdir, &repo).expect("nothing holds the push");
        clear_hooks();
    }

    #[test]
    fn a_check_by_hand_holds_every_commit_that_it_has_not_passed_on() {
        type Checks = fn(&Path, &Path) -> Result<(), Hold>;
        let moments: [(&str, Checks); 2] = [
            (BY_HAND, demanded_checks),
            (MERGE_BY_HAND, demanded_merge_checks),
        ];
        for (name, checks) in moments {
            let (_root, repo, tmpdir) = places(None);
            let list = tmpdir.join(name);
            let passed = list.with_extension("passed");
            fs::write(&list, "cd api && make test\n").expect("the check");
            for change in ["three\n", "a repair\n"] {
                commit(&repo, change);
                let head = git(&repo, &["rev-parse", "HEAD"]);
                let hold = checks(&tmpdir, &repo).expect_err("not run on it");
                assert!(matches!(hold, Hold::List(why) if why.contains(&head)));
                fs::write(&passed, format!("{head}\ncd api && make test\n")).expect("passed");
                checks(&tmpdir, &repo).expect("nothing holds it");
            }
            // One that is added on the same commit is asked for alone.
            fs::write(&list, "cd api && make test\nmake lint | tee log\n").expect("one more");
            let hold = checks(&tmpdir, &repo).expect_err("the new one is due");
            assert!(
                matches!(hold, Hold::List(why) if why.ends_with(" Due: `make lint | tee log`"))
            );
        }
    }

    #[test]
    fn a_list_is_due_again_for_another_change_or_other_instructions() {
        let (_root, repo, tmpdir) = places(Some("For a schema run `make db`.\n"));
        let list = tmpdir.join(DEMANDED_LIST);
        let write = || {
            fs::write(&list, r#"{"read": ["AGENTS.md"], "checks": []}"#).expect("list");
            fs::write(tmpdir.join(MERGE_BY_HAND), "").expect("list");
            demanded_list(&tmpdir, &repo).expect("it is for this change");
        };
        let due = |why: &str| {
            let Err(Hold::List(said)) = demanded_list(&tmpdir, &repo) else {
                panic!("due again: {why}")
            };
            assert!(said.contains(why), "{said}");
            // It stays due until it is written again.
            let Err(Hold::List(said)) = demanded_list(&tmpdir, &repo) else {
                panic!("still due")
            };
            assert!(said.contains("is missing"), "{said}");
            // All four go together, and what was written stays at hand.
            assert!(tmpdir.join("demanded-before.json").exists());
            assert!(tmpdir.join("demanded-merge-by-hand-before.txt").exists());
            assert!(!tmpdir.join(MERGE_BY_HAND).exists());
        };
        demanded_list(&tmpdir, &repo).expect_err("it is missing");
        write();
        commit(&repo, "the same file\n");
        demanded_list(&tmpdir, &repo).expect("nothing new");
        fs::write(repo.join("schema.sql"), "").expect("schema");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "a CI repair"]);
        due("schema.sql");
        write();
        // What is left may have to be checked without its tests.
        fs::remove_file(repo.join("schema.sql")).expect("schema");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "without it"]);
        due("schema.sql");
        write();
        // A rebase brings another rule.
        git(&repo, &["checkout", "--quiet", "main"]);
        fs::write(repo.join("AGENTS.md"), "Always run `make db`.\n").expect("rules");
        git(&repo, &["commit", "--quiet", "-am", "rules"]);
        git(&repo, &["push", "--quiet", "origin", "main"]);
        git(&repo, &["checkout", "--quiet", "feature/ship"]);
        demanded_list(&tmpdir, &repo).expect("not its base yet");
        rebase(&repo);
        due("AGENTS.md has another text");
        write();
        // What an older larch or a broken write left is no answer.
        fs::write(tmpdir.join(DEMANDED_FOR), "{").expect("broken");
        due("nothing tells which change");
        write();
        fs::remove_file(tmpdir.join(DEMANDED_FOR)).expect("lost");
        due("nothing tells which change");
        fs::remove_file(tmpdir.join("demanded-list-refusals")).expect("another row");
        // A rule that moves before the list is written makes it due again too.
        fs::write(repo.join("late.sql"), "").expect("schema");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "another repair"]);
        fs::write(&list, r#"{"read": ["AGENTS.md"], "checks": []}"#).expect("list");
        fs::write(tmpdir.join(MERGE_BY_HAND), "").expect("list");
        due("late.sql");
    }

    /// The list of a repository that demands `make test`.
    const MAKE_TEST: &str = r#"{"read": ["AGENTS.md"], "checks": [{"rule": "AGENTS.md:1", "words": ["make", "test"]}]}"#;

    /// Run what is demanded, where `make test` ends with `code`, or isn't started.
    fn make_test_ends(tmpdir: &Path, repo: &Path, code: i32, is_started: bool) -> Result<(), Hold> {
        install_larch(move |arguments, _| {
            if is_started {
                ran(&value(arguments, "--tmpdir"), code);
            }
            assert_eq!(arguments[..3], ["checks", "run", "--once"]);
            assert!(arguments.ends_with(&["--".into(), "make".into(), "test".into()]));
            Ok(output(code, "what it said\n", "refused: no such line"))
        });
        demanded_checks(tmpdir, repo)
    }

    #[test]
    fn a_demanded_check_holds_the_push_until_it_ends_with_0() {
        let (_root, repo, tmpdir) = places(Some("Before each push run `make test`.\n"));
        let list = tmpdir.join(DEMANDED_LIST);
        // After three refusals in a row the run stalls, and may begin again.
        for refusal in 1..=5 {
            let hold = demanded_list(&tmpdir, &repo).expect_err("no list");
            assert_eq!(matches!(hold, Hold::Untold(_)), refusal == 4, "{hold:?}");
        }
        for text in [None, Some(r#"{"read": [], "checks": []}"#)] {
            if let Some(text) = text {
                fs::write(&list, text).expect("list");
            }
            let hold = demanded_checks(&tmpdir, &repo).expect_err("the rule was not read");
            assert!(matches!(hold, Hold::List(_)), "{hold:?}");
        }
        fs::write(&list, MAKE_TEST).expect("list");
        let ends = |code: i32, is_started: bool| make_test_ends(&tmpdir, &repo, code, is_started);
        ends(0, true).expect("passed");
        // What `make` exits with when a recipe fails, and larch when it refuses.
        let hold = ends(2, true).expect_err("failed");
        let Hold::Failed { check, evidence } = hold else {
            panic!("{hold:?}")
        };
        assert_eq!(check, "make test");
        assert_eq!(
            fs::read_to_string(evidence).expect("evidence"),
            "what it said\n"
        );
        assert!(matches!(ends(2, false), Err(Hold::List(why)) if why.contains("no such line")));
        // That others of the list start ends no row of refusals.
        let two = r#"{"read": ["AGENTS.md"], "checks": [{"rule": "AGENTS.md:1", "words": ["make", "lint"]}, {"rule": "AGENTS.md:1", "words": ["make", "test"]}]}"#;
        let one = fs::read_to_string(&list).expect("list");
        fs::write(&list, two).expect("list");
        install_larch(|arguments, _| {
            let starts = arguments.ends_with(&["make".into(), "lint".into()]);
            if starts {
                ran(&value(arguments, "--tmpdir"), 0);
            }
            Ok(output(i32::from(!starts), "", "refused"))
        });
        for refusal in 2..=4 {
            let hold = demanded_checks(&tmpdir, &repo).expect_err("one can't start");
            assert_eq!(matches!(hold, Hold::Untold(_)), refusal == 4, "{hold:?}");
        }
        fs::write(&list, one).expect("list");
        // An exit with 0 that is known to have shown nothing.
        for (verdict, vouchable, passes) in [
            ("nothing-ran", true, false),
            ("contradictory", true, false),
            ("incomplete", true, false),
            // Among lines that larch doesn't know stood a failure, or an empty run.
            ("unverified", false, false),
            ("unread", true, true),
            ("passed", false, true),
        ] {
            install_larch(move |arguments, _| {
                ran_as(&value(arguments, "--tmpdir"), 0, verdict, vouchable);
                Ok(output(0, "what it said\n", ""))
            });
            let end = demanded_checks(&tmpdir, &repo);
            assert_eq!(end.is_ok(), passes, "{verdict}: {end:?}");
            assert!(passes || matches!(end, Err(Hold::Failed { .. })), "{end:?}");
        }
        clear_hooks();
    }

    #[test]
    fn what_is_due_before_the_merge_holds_no_push() {
        let (_root, repo, tmpdir) = places(Some("Before each push run `make test`.\n"));
        let list = tmpdir.join(DEMANDED_LIST);
        demanded_list(&tmpdir, &repo).expect_err("no list");
        fs::write(&list, MAKE_TEST).expect("list");
        let later = tmpdir.join(DEMANDED_MERGE_LIST);
        demanded_merge_checks(&tmpdir, &repo).expect("nothing is due");
        fs::rename(&list, &later).expect("later");
        fs::write(&list, r#"{"read": ["AGENTS.md"], "checks": []}"#).expect("list");
        install_larch(|_, _| panic!("nothing is due before a push"));
        demanded_checks(&tmpdir, &repo).expect("pushed");
        install_larch(|arguments, _| {
            ran(&value(arguments, "--tmpdir"), 1);
            Ok(output(1, "", ""))
        });
        let hold = demanded_merge_checks(&tmpdir, &repo);
        assert!(matches!(hold, Err(Hold::Failed { .. })), "{hold:?}");
        // One that can't start is told at its own time.
        let text = fs::read_to_string(&later).expect("list");
        fs::create_dir(repo.join("api")).expect("api");
        let below = text.replace("]}]}", r#"], "directory": "api"}]}"#);
        fs::write(&later, below).expect("list");
        demanded_list(&tmpdir, &repo).expect("nothing holds the push");
        let hold = demanded_merge_checks(&tmpdir, &repo);
        assert!(matches!(hold, Err(Hold::List(why)) if why.contains("make test")));
        fs::rename(&later, &list).expect("before the push");
        let hold = demanded_list(&tmpdir, &repo);
        assert!(matches!(hold, Err(Hold::List(why)) if why.contains("make test")));
        fs::write(&list, &text).expect("list");
        clear_hooks();
    }

    /// A check leaves the checkout at the commit that it ran on, with nothing new.
    #[test]
    fn what_a_check_leaves_behind_holds_the_push() {
        let (_root, repo, tmpdir) = places(Some("Before each push run `make test`.\n"));
        demanded_list(&tmpdir, &repo).expect_err("no list");
        fs::write(tmpdir.join(DEMANDED_LIST), MAKE_TEST).expect("list");
        // It would stop the driver's next look at the checkout.
        fs::write(repo.join("coverage.xml"), "").expect("left over");
        let hold = make_test_ends(&tmpdir, &repo, 0, true);
        assert!(matches!(hold, Err(Hold::Failed { .. })), "{hold:?}");
        fs::remove_file(repo.join("coverage.xml")).expect("gone");
        // Nor does what it checked count for a commit that it makes.
        let (at, generated) = (repo.clone(), std::sync::Mutex::new(false));
        install_larch(move |arguments, _| {
            if !std::mem::replace(&mut *generated.lock().expect("made"), true) {
                commit(&at, "generated\n");
            }
            ran(&value(arguments, "--tmpdir"), 0);
            Ok(output(0, "", ""))
        });
        let hold = demanded_checks(&tmpdir, &repo).expect_err("another commit");
        let Hold::Failed { evidence, .. } = hold else {
            panic!("{hold:?}")
        };
        let evidence = fs::read_to_string(evidence).expect("evidence");
        assert!(evidence.contains("another commit"), "{evidence}");
        demanded_checks(&tmpdir, &repo).expect("checked on its own commit");
        clear_hooks();
    }
}
