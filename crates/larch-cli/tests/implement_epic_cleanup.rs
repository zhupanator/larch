//! `larch implement-epic clean` with the installed `git` and `tar`: what its unit
//! tests, which start no program, can't show (#10148).
#![cfg(unix)]

use crate::implement_epic_stop_jobs::{Sandbox, wait_until};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// What `program` prints in `directory`, and whether it succeeded.
fn ran(directory: &Path, program: &str, arguments: &[&OsStr]) -> (bool, String) {
    let output = Command::new(program) // lint-subprocess-via-runner: ok the installed programs are what these tests compare with
        .args(arguments)
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect(program);
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    (output.status.success(), text)
}

/// What `git <line>` prints in `clone`, its words split at spaces, and whether
/// it succeeded.
fn tried(clone: &Path, line: &str) -> (bool, String) {
    let who = "-c user.name=t -c user.email=t@example.invalid -c maintenance.auto=false";
    let words: Vec<&OsStr> = who
        .split(' ')
        .chain(line.split(' '))
        .map(OsStr::new)
        .collect();
    ran(clone, "git", &words)
}

fn git(clone: &Path, line: &str) -> String {
    let (ended_well, text) = tried(clone, line);
    assert!(ended_well, "git {line}: {text}");
    text
}

/// The clone `name` of the dropped step `s5`, with one commit, which is on its
/// remote branch.
fn pushed(sandbox: &Sandbox, name: &str) -> PathBuf {
    let clone = sandbox.step("s5").join("clones").join(name);
    fs::create_dir_all(&clone).expect("clone");
    larch_test_support::git(&clone, &["init", "-q", "-b", "main"]);
    fs::write(clone.join(".gitignore"), "/notes\n").expect("file");
    fs::write(clone.join("a.txt"), "one\n").expect("file");
    larch_test_support::git(&clone, &["add", "-A"]);
    larch_test_support::git(&clone, &["commit", "-q", "-m", "one"]);
    larch_test_support::git(&clone, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    clone
}

/// The lines of `clean` for `s5`, with these variables in its environment.
fn cleaned(sandbox: &Sandbox, environment: &[(&str, PathBuf)]) -> Vec<String> {
    let mut command = sandbox.larch();
    command
        .args(["implement-epic", "clean", "--step", "s5", "--run"])
        .arg(sandbox.run());
    for (name, value) in environment {
        command.env(name, value);
    }
    let output = command.assert().success().get_output().stdout.clone();
    let text = String::from_utf8(output).expect("utf8");
    text.lines().map(str::to_owned).collect()
}

/// The archive that `clean` saved `clone` in, for `why`.
fn saved(sandbox: &Sandbox, lines: &[String], clone: &Path, why: &str) -> PathBuf {
    let place = sandbox.step("s5").join("leftover");
    let archive = place.join(clone.file_name().expect("name")).join("clone.tar.gz");
    let line = format!("saved {} {} {why}", clone.display(), archive.display());
    assert!(lines.contains(&line), "{lines:?}");
    assert!(!clone.exists(), "{lines:?}");
    archive
}

/// `tar -xzf` gives a saved clone back as the documentation says, and git finds
/// in it a stash, a staged, a changed, an untracked and an ignored file, and
/// with `conflict` a merge that conflicts.
#[test]
fn tar_gives_a_saved_clone_back_and_git_reads_all_of_its_work() {
    for conflict in [false, true] {
        let sandbox = Sandbox::new();
        sandbox.drop_s5();
        let clone = pushed(&sandbox, "s5-1");
        fs::write(clone.join("a.txt"), "stashed\n").expect("file");
        git(&clone, "stash -q");
        fs::write(clone.join("staged.txt"), "staged\n").expect("file");
        git(&clone, "add staged.txt");
        if conflict {
            fs::write(clone.join("a.txt"), "mine\n").expect("file");
            git(&clone, "commit -q -a -m mine");
            git(&clone, "checkout -q -b other HEAD~1");
            fs::write(clone.join("a.txt"), "theirs\n").expect("file");
            git(&clone, "commit -q -a -m theirs");
            git(&clone, "checkout -q main");
            assert!(!tried(&clone, "merge -q other").0, "no conflict");
            assert_ne!(git(&clone, "ls-files --unmerged"), "");
        }
        fs::write(clone.join("staged.txt"), "staged, then changed\n").expect("file");
        fs::write(clone.join("new.txt"), "untracked\n").expect("file");
        fs::create_dir(clone.join("notes")).expect("notes");
        fs::write(clone.join("notes/mine"), "ignored\n").expect("file");
        let work = |clone: &Path| {
            [
                "status --porcelain=v2 --ignored",
                "diff",
                "diff --cached",
                "stash list -p",
                "log --all --format=%H%x20%D",
                "ls-files --stage",
            ]
            .map(|line| git(clone, line))
        };
        let before = work(&clone);
        for told in &before {
            assert_ne!(told, "");
        }
        let archive = saved(
            &sandbox,
            &cleaned(&sandbox, &[]),
            &clone,
            "uncommitted changes",
        );
        let back = sandbox.path("back");
        fs::create_dir(&back).expect("back");
        let line = [OsStr::new("-xzf"), archive.as_os_str()];
        assert!(ran(&back, "tar", &line).0, "tar");
        assert_eq!(work(&back.join("s5-1")), before);
    }
}

/// What a job in a clone writes when it is asked to end is saved with the rest.
#[test]
fn clean_saves_what_a_stopped_job_writes_last() {
    let sandbox = Sandbox::new();
    sandbox.drop_s5();
    let clone = pushed(&sandbox, "s5-1");
    let ready = sandbox.path("ready");
    let script = "cd \"$0\"; trap 'echo late > late.txt; exit 0' TERM; : > \"$1\"; while :; do sleep 0.1; done";
    let words = [
        "/bin/sh",
        "-c",
        script,
        clone.to_str().expect("utf8 path"),
        ready.to_str().expect("utf8 path"),
    ];
    sandbox.start("s5", "writer", &words);
    wait_until("the job's trap", || ready.exists());
    assert_eq!(git(&clone, "status --porcelain"), "");
    // On a busy machine the shell may need long for its last words.
    let lines = cleaned(&sandbox, &[("LARCH_TEST_IMPLEMENT_EPIC_STOP_GRACE_S", "60".into())]);
    assert_eq!(lines[0], "stopped s5 writer", "{lines:?}");
    let archive = saved(&sandbox, &lines, &clone, "uncommitted changes");
    let back = sandbox.path("back");
    fs::create_dir(&back).expect("back");
    let line = [OsStr::new("-xzf"), archive.as_os_str()];
    assert!(ran(&back, "tar", &line).0, "tar");
    let late = fs::read_to_string(back.join("s5-1/late.txt")).expect("late");
    assert_eq!(late, "late\n");
}

/// The git that `clean` starts looks at the clone, whatever repository the
/// caller's variables name: in that one a file is changed and staged.
#[test]
fn clean_asks_git_of_the_clone_whatever_the_environment_names() {
    let sandbox = Sandbox::new();
    sandbox.drop_s5();
    let other = sandbox.path("other");
    fs::create_dir(&other).expect("other");
    git(&other, "init -q");
    fs::write(other.join("a.txt"), "other\n").expect("file");
    git(&other, "add a.txt");
    fs::write(other.join("a.txt"), "changed\n").expect("file");
    let (clean, edited) = (pushed(&sandbox, "clean"), pushed(&sandbox, "edited"));
    fs::write(edited.join("a.txt"), "edit\n").expect("file");
    let lines = cleaned(
        &sandbox,
        &[
            ("GIT_DIR", other.join(".git")),
            ("GIT_WORK_TREE", other.clone()),
            ("GIT_INDEX_FILE", other.join(".git/index")),
        ],
    );
    saved(&sandbox, &lines, &edited, "uncommitted changes");
    assert!(!clean.exists(), "{lines:?}");
    assert!(!sandbox.step("s5").join("leftover/clean").exists());
}

/// A clone that a linked worktree depends on stays, and the worktree works.
#[test]
fn a_clone_with_a_linked_worktree_stays_for_it() {
    let sandbox = Sandbox::new();
    sandbox.drop_s5();
    let clone = pushed(&sandbox, "s5-1");
    let linked = sandbox.path("linked");
    git(
        &clone,
        &format!("worktree add -q --detach {}", linked.display()),
    );
    let lines = cleaned(&sandbox, &[]);
    let kept = format!("kept {} .git/worktrees/linked ties", clone.display());
    assert!(lines.iter().any(|line| line.starts_with(&kept)), "{lines:?}");
    assert!(clone.join(".git/HEAD").is_file());
    assert_eq!(git(&linked, "status --porcelain"), "");
}
