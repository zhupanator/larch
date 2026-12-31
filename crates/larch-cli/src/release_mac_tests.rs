//! The run of all tests on this Mac that a release waits for.
//!
//! GitHub's CI tests on Linux alone. So `release cut` starts `release mac-tests`
//! beside the candidate's CI. It has `make validate` test the commit, and records a
//! pass under the commit's tree. `release merge-candidate` and `release stage` refuse
//! a tree without that record.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

use larch_adapters::GixRepository;
use larch_core::{RepositoryRead as _, Revision};

use crate::{
    child_credentials::{Needs, without_credentials},
    git_command_runtime::GitCommandRuntime,
    oos_commands::atomic_write,
    release_assets,
    release_common::commit_parents_and_tree_at,
    release_worktree::{Worktrees, release_cache_root},
};

/// Larch runs only there, so no other system can make this run.
pub const ON_MAC: bool = cfg!(target_os = "macos");
const NO_MAC: &str =
    "MAC_TESTS=none (this is no Mac, so a fault that only macOS shows is not found)";

const ASK: &[&str] = &["validate", "TESTS=all", "ASAP=1"];
/// Begins an answer that says nothing about the commit.
const NOT_JUDGED: [&str; 3] = [
    "FAIL machine problem",
    "FAIL the validation ended without a result",
    "UNKNOWN",
];
const WAIT: &[&str] = &["validate-wait", "TESTS=all"];

/// The passes that were recorded on this Mac.
struct Passes {
    directory: PathBuf,
}

impl Passes {
    fn of_this_user() -> Self {
        Self {
            directory: release_cache_root().with_file_name("release-mac-tests"),
        }
    }

    fn has(&self, tree: &str) -> bool {
        self.directory.join(tree).is_file()
    }

    fn record(&self, tree: &str, said: &str) -> Result<(), String> {
        fs::create_dir_all(&self.directory)
            .map_err(|error| error.to_string())
            .and_then(|()| atomic_write(&self.directory.join(tree), said))
            .map_err(|error| format!("the pass can't be recorded: {error}"))
    }

    fn require(&self, on_mac: bool, commit: &str, tree: &str) -> Result<(), String> {
        if !on_mac {
            eprintln!("{NO_MAC}");
            return Ok(());
        }
        if self.has(tree) {
            return Ok(());
        }
        Err(format!(
            "the Mac tests have not passed for the files of {commit}. Run the `## Mac tests` fences of /release with MAC_TESTS_COMMIT={commit}, then repeat this step."
        ))
    }
}

/// Refuse `commit` until all tests passed on this Mac for its tree.
pub fn require(repository: &GixRepository, commit: &str) -> Result<(), String> {
    let commit = repository
        .resolve_revision(&Revision::new(commit.as_bytes()))
        .map_err(|error| error.to_string())?
        .to_hex();
    let (_, tree) = commit_parents_and_tree_at(repository, &commit)?;
    Passes::of_this_user().require(ON_MAC, &commit, &tree)
}

/// Run all tests for `commit`, unless its tree has a pass already.
pub fn run(commit: &str) -> Result<(), String> {
    if !ON_MAC {
        println!("{NO_MAC}");
        return Ok(());
    }
    if !release_assets::is_commit(commit) {
        return Err("invalid commit".to_owned());
    }
    let root = std::env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|error| error.to_string())?;
    let repository = GixRepository::open(&root).map_err(|error| error.to_string())?;
    let (_, tree) = commit_parents_and_tree_at(&repository, commit)?;
    let passes = Passes::of_this_user();
    if passes.has(&tree) {
        println!("MAC_TESTS=passed before for these files");
        return Ok(());
    }
    // Always the same place: `make validate` names its build folder after it, so the
    // crates that larch uses need no new build at the next release.
    let worktree = root.join("target/mac-tests");
    let git = GitCommandRuntime::for_repository(&root)?;
    Worktrees {
        repo_root: &root,
        runtime: &git.runtime,
        cancellation: &git.cancellation,
        runner: &git.runner,
    }
    .keep_at(&worktree, commit)?;
    let began = Instant::now();
    let answer = answer(commit, &mut |goal| make(&worktree, goal));
    println!("MAC_TESTS_SECONDS={}", began.elapsed().as_secs());
    passes.record(&tree, &answer?)?;
    println!("MAC_TESTS=passed");
    Ok(())
}

/// Whether `make` made a goal, and what it said.
type Told = io::Result<(bool, String)>;

/// Make `goal`. What `make` says is also in this command's log.
fn make(worktree: &Path, goal: &[&str]) -> Told {
    let output = without_credentials(Command::new("make"), Needs::Nothing) // lint-subprocess-via-runner: ok the Makefile owns how larch is validated
        .arg("--silent")
        .args(goal)
        .current_dir(worktree)
        .output()?;
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    print!("{said}");
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    Ok((output.status.success(), said))
}

/// Ask for the validation and wait for its answer: what it says of the pass, or why there
/// is none. An equal request that waits or runs is joined, and a receipt of these files
/// is taken. After an answer that judges nothing it asks once more.
fn answer(commit: &str, make: &mut dyn FnMut(&[&str]) -> Told) -> Result<String, String> {
    let mut make = |goal| make(goal).map_err(|error| format!("make can't be started: {error}"));
    // Another start of this command can have moved the worktree to its commit.
    let of_this = |said: &str| {
        said.starts_with(&format!("PASS {commit} "))
            || said.starts_with("PASS ")
                && said.lines().any(|line| line == format!("judged {commit}"))
    };
    let mut again = true;
    let why = loop {
        let (taken, mut said) = make(ASK)?;
        if !taken {
            break said;
        }
        let passed = loop {
            let (well, answer) = make(WAIT)?;
            said = answer;
            if !(well && said.starts_with("WAIT ")) {
                break well;
            }
        };
        if passed && of_this(&said) {
            return Ok(said);
        }
        if !(again && NOT_JUDGED.iter().any(|start| said.starts_with(start))) {
            break said;
        }
        again = false;
    };
    Err(format!("the Mac tests did not pass. {}", why.trim_end()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKED: &str = "started the validation of 1\nnow run `make validate-wait TESTS=all` until it says PASS or FAIL\n";
    const PASS: &str = "PASS in 175 s with TESTS=all, with a receipt at c1\njudged c1\n";
    const FAIL: &str = "FAIL tests-and-doctests failed, see a.log\ntest one::two ... FAILED\n";
    const MACHINE: &str = "FAIL machine problem, no failed test: fseventsd grew\n";
    const BUSY: &str = "WAIT 1 waiting for its turn as an urgent validation, 2 before it\n";

    /// The answer when `make` says these one after another, and how often it was asked anew.
    fn told(says: &[&str]) -> (Result<String, String>, usize) {
        let mut says = says.iter();
        let mut asked = 0;
        let told = answer("c1", &mut |goal| {
            asked += usize::from(goal == ASK);
            let said = *says.next().expect("one more call");
            let made = ["started", "WAIT", "PASS"]
                .iter()
                .any(|word| said.starts_with(word));
            Ok((made, said.to_owned()))
        });
        assert_eq!(says.next(), None, "all was needed");
        (told, asked)
    }

    #[test]
    fn only_a_pass_of_the_commit_is_one_and_what_judges_nothing_is_tried_twice() {
        let dead = "FAIL the validation ended without a result, see worker.log\n";
        let unknown = "UNKNOWN the queue has cleared away what was asked here\n";
        let kept = "PASS c1 has a receipt with TESTS=all\n";
        let other = "PASS in 175 s with TESTS=all, with a receipt at c1\njudged c2\n";
        for (says, passes, asked) in [
            (&[ASKED, PASS][..], true, 1),
            (&[ASKED, kept], true, 1),
            (&[ASKED, BUSY, BUSY, PASS], true, 1),
            (&[ASKED, MACHINE, ASKED, PASS], true, 2),
            (&[ASKED, dead, ASKED, PASS], true, 2),
            (&[ASKED, unknown, ASKED, BUSY, PASS], true, 2),
            (&[ASKED, MACHINE, ASKED, MACHINE], false, 2),
            (&[ASKED, MACHINE, ASKED, FAIL], false, 2),
            (&[ASKED, BUSY, FAIL], false, 1),
            (&[ASKED, other], false, 1),
            (&[ASKED, ""], false, 1),
            // The pinned tools are missing, say.
            (&["FAIL a tool is missing\n"], false, 1),
        ] {
            let (told, times) = told(says);
            assert_eq!((told.is_ok(), times), (passes, asked), "{says:?}: {told:?}");
        }
        let failed = answer("c1", &mut |goal| Ok((goal == ASK, PASS.to_owned())));
        assert!(failed.is_err(), "{failed:?}");
    }

    #[test]
    fn a_failure_names_the_test() {
        let why = told(&[ASKED, FAIL]).0.expect_err("a failure");
        assert!(why.contains("test one::two ... FAILED"), "{why}");
        let nothing = answer("c1", &mut |_| Err(io::Error::other("no make")));
        let nothing = nothing.expect_err("no make");
        assert!(nothing.contains("no make"), "{nothing}");
    }

    #[test]
    fn a_pass_counts_for_its_tree_alone_and_only_a_mac_asks_for_one() {
        let home = tempfile::tempdir().expect("home");
        let passes = Passes {
            directory: home.path().join("passes"),
        };
        let refused = passes.require(true, "c1", "t1").expect_err("no pass");
        assert!(refused.contains("MAC_TESTS_COMMIT=c1"), "{refused}");
        assert_eq!(passes.require(false, "c1", "t1"), Ok(()));

        passes.record("t1", PASS).expect("record");
        assert_eq!(passes.require(true, "c2", "t1"), Ok(()));
        assert!(passes.require(true, "c2", "t2").is_err());
    }
}
