//! Black-box parity fixtures for the migrated `push rebase` and
//! `push checkpoint-probe` commands. Each mutation case runs `git fsck`.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command as StdCommand,
};

use assert_cmd::Command;
use larch_test_support::{RunFolder, git, installed_git, prepared};

fn larch() -> Command {
    Command::cargo_bin("larch").expect("larch binary should build")
}

/// Set a hostile interactive editor, after the last step of a setup: the
/// trivial-conflict test's `git rebase --continue` must stay non-interactive via
/// the command's own `GIT_EDITOR=true`, not a fixture escape hatch. `false` fails
/// if ever invoked.
fn refuse_editor(repo: &Path) {
    git(repo, &["config", "core.editor", "false"]);
}

/// A repository with one commit of `file.txt` on `main`.
fn init_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    commit(&repo, "file.txt", "base\n", "init");
    repo
}

/// Write a file and commit it.
fn commit(repo: &Path, path: &str, contents: &str, message: &str) {
    write(repo, path, contents);
    git(repo, &["add", path]);
    git(repo, &["commit", "-m", message]);
}

fn write(repo: &Path, path: &str, contents: &str) {
    let path = repo.join(path);
    fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
    fs::write(path, contents).expect("write file");
}

/// Add a bare `origin` and publish `main` to it.
fn publish_main(root: &Path, repo: &Path) {
    git(root, &["init", "--bare", "-b", "main", "origin.git"]);
    let bare = root.join("origin.git");
    git(
        repo,
        &["remote", "add", "origin", bare.to_str().expect("UTF-8")],
    );
    git(repo, &["push", "origin", "main"]);
}

/// The setups that several tests start from. Each is built once and copied.
#[derive(Debug)]
enum Setup {
    /// One commit on `main`.
    Main,
    /// `main` published to `origin`, and `topic` with one commit, checked out.
    Topic,
    /// `topic` and the published `main` change `file.txt` differently.
    Conflict,
    /// `larch-logs/run.md` on the published `main`, which is checked out.
    Log,
}

fn setup(setup: &Setup) -> (RunFolder, PathBuf) {
    let (folder, ()) = prepared(&format!("{setup:?}"), |root| {
        let repo = init_repo(root);
        match setup {
            Setup::Main => {}
            Setup::Topic => {
                publish_main(root, &repo);
                git(&repo, &["checkout", "-b", "topic"]);
                commit(&repo, "topic.txt", "topic\n", "topic work");
            }
            Setup::Conflict => {
                publish_main(root, &repo);
                git(&repo, &["checkout", "-b", "topic"]);
                commit(&repo, "file.txt", "topic\n", "topic edit");
                git(&repo, &["checkout", "main"]);
                commit(&repo, "file.txt", "upstream\n", "upstream edit");
                git(&repo, &["push", "origin", "main"]);
                git(&repo, &["checkout", "topic"]);
            }
            Setup::Log => {
                commit(&repo, "larch-logs/run.md", "base\n", "seed log");
                publish_main(root, &repo);
            }
        }
    });
    let repo = folder.path().join("repo");
    (folder, repo)
}

/// Commit `main.txt` on `main`, publish it and go back to `topic`.
fn advance_main(repo: &Path) {
    git(repo, &["checkout", "main"]);
    write(repo, "main.txt", "main\n");
    git(repo, &["add", "main.txt"]);
    git(repo, &["commit", "-m", "main work"]);
    git(repo, &["push", "origin", "main"]);
    git(repo, &["checkout", "topic"]);
}

fn assert_fsck_clean(repo: &Path) {
    let output = StdCommand::new("git")
        .args(["fsck", "--no-dangling"])
        .current_dir(repo)
        .output()
        .expect("git fsck should run");
    assert!(
        output.status.success(),
        "git fsck failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn rebase_in_progress(repo: &Path) -> bool {
    repo.join(".git/rebase-merge").is_dir() || repo.join(".git/rebase-apply").is_dir()
}

#[test]
fn rebase_rejects_flag_combinations_and_detached_head() {
    let (_root, repo) = setup(&Setup::Main);

    // Base-label validation runs before any flag or git work.
    larch()
        .args(["push", "rebase", "--base-remote", "bad remote"])
        .current_dir(&repo)
        .assert()
        .code(3)
        .stdout("REBASE_ERROR=base_remote contains unsupported characters\n");
    // Flag-combination precedence, exit 3 with the exact operator message.
    larch()
        .args(["push", "rebase", "--skip-if-pushed"])
        .current_dir(&repo)
        .assert()
        .code(3)
        .stdout("REBASE_ERROR=--skip-if-pushed is only valid with --no-push\n");
    larch()
        .args(["push", "rebase", "--keep-on-conflict"])
        .current_dir(&repo)
        .assert()
        .code(3)
        .stdout("REBASE_ERROR=--keep-on-conflict is only valid with --no-push\n");
    larch()
        .args(["push", "rebase", "--continue", "--no-push"])
        .current_dir(&repo)
        .assert()
        .code(3)
        .stdout(
            "REBASE_ERROR=--continue --no-push requires --keep-on-conflict to safely handle nested conflicts\n",
        );
    larch()
        .args([
            "push",
            "rebase",
            "--no-push",
            "--skip-if-pushed",
            "--continue",
        ])
        .current_dir(&repo)
        .assert()
        .code(3)
        .stdout("REBASE_ERROR=--skip-if-pushed cannot be used with --continue\n");
    // Unknown flag → argparse-style exit 3 with no KV output.
    larch()
        .args(["push", "rebase", "--bogus"])
        .current_dir(&repo)
        .assert()
        .code(3)
        .stdout("");

    // Detached HEAD is reported before any fetch.
    git(&repo, &["checkout", "--detach", "HEAD"]);
    refuse_editor(&repo);
    larch()
        .args(["push", "rebase", "--no-push"])
        .current_dir(&repo)
        .assert()
        .code(3)
        .stdout("REBASE_ERROR=Not on a branch (detached HEAD)\n");
}

#[test]
fn rebase_no_push_skips_when_branch_is_already_fresh() {
    let (_root, repo) = setup(&Setup::Topic);
    refuse_editor(&repo);

    larch()
        .args(["push", "rebase", "--no-push"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("SKIPPED_ALREADY_FRESH=true\n");
    assert_fsck_clean(&repo);
}

#[test]
fn rebase_no_push_replays_nonconflicting_work_on_advanced_main() {
    let (_root, repo) = setup(&Setup::Topic);

    advance_main(&repo);
    refuse_editor(&repo);

    larch()
        .args(["push", "rebase", "--no-push"])
        .current_dir(&repo)
        .assert()
        .success()
        .stdout("");
    installed_git(
        &repo,
        &["merge-base", "--is-ancestor", "origin/main", "HEAD"],
    );
    assert_eq!(
        fs::read_to_string(repo.join("topic.txt")).expect("topic survives"),
        "topic\n"
    );
    assert_fsck_clean(&repo);
}

#[test]
fn rebase_pushes_a_rebased_branch_with_a_force_with_lease() {
    let (_root, repo) = setup(&Setup::Topic);
    refuse_editor(&repo);

    larch()
        .args(["push", "rebase"])
        .current_dir(&repo)
        .assert()
        .success()
        .stdout("");

    let local = StdCommand::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&repo)
        .output()
        .expect("read local head");
    let remote = StdCommand::new("git")
        .args(["ls-remote", "--heads", "origin", "topic"])
        .current_dir(&repo)
        .output()
        .expect("read remote head");
    let local = String::from_utf8(local.stdout).expect("local head UTF-8");
    let remote = String::from_utf8(remote.stdout).expect("remote head UTF-8");
    assert!(
        remote.starts_with(local.trim()),
        "remote topic must name the rebased local head: {remote}"
    );
    assert_fsck_clean(&repo);
}

#[test]
fn rebase_updates_an_existing_remote_branch_after_main_advances() {
    let (_root, repo) = setup(&Setup::Topic);
    git(&repo, &["push", "origin", "topic"]);

    advance_main(&repo);
    refuse_editor(&repo);

    larch()
        .args(["push", "rebase"])
        .current_dir(&repo)
        .assert()
        .success()
        .stdout("");

    let remote = StdCommand::new("git")
        .args(["ls-remote", "--heads", "origin", "topic"])
        .current_dir(&repo)
        .output()
        .expect("read remote topic");
    let local = StdCommand::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&repo)
        .output()
        .expect("read local topic");
    assert!(
        String::from_utf8(remote.stdout)
            .expect("remote topic UTF-8")
            .starts_with(
                String::from_utf8(local.stdout)
                    .expect("local topic UTF-8")
                    .trim()
            ),
        "remote topic must advance to the rebased local head"
    );
    assert_fsck_clean(&repo);
}

/// Somebody takes a commit off the branch, or deletes it, while it is rebased here.
#[test]
fn a_branch_that_others_put_back_or_deleted_stays_so() {
    let (root, repo) = setup(&Setup::Topic);
    git(&repo, &["push", "origin", "topic"]);
    let bare = root.path().join("origin.git");
    let first = installed_git(&bare, &["rev-parse", "topic"]);
    commit(&repo, "more.txt", "more\n", "more work");
    installed_git(&repo, &["push", "-q", "origin", "topic"]);
    let pushed = installed_git(&bare, &["rev-parse", "topic"]);
    // What came by a pull counts as what was pushed from here.
    let other = root.path().join("other");
    let paths = [&bare, &other].map(|path| path.to_str().expect("a UTF-8 path"));
    installed_git(root.path(), &["clone", "-q", "-b", "topic", paths[0], paths[1]]);
    let theirs = |name: &str, how: &str| {
        commit(&other, name, "theirs\n", "their work");
        installed_git(&other, &["push", "-q", "origin", "topic"]);
        installed_git(&repo, &["pull", "-q", how, "origin", "topic"]);
        installed_git(&bare, &["rev-parse", "topic"])
    };
    let pulled = theirs("theirs.txt", "--ff-only");
    commit(&repo, "mine.txt", "mine\n", "my work");
    let taken_in = theirs("again.txt", "--rebase");
    // A push from another local branch hides nothing of it.
    installed_git(&repo, &["checkout", "-q", "-b", "side", &taken_in]);
    commit(&repo, "side.txt", "side\n", "side work");
    installed_git(&repo, &["push", "-q", "origin", "side:topic"]);
    installed_git(&repo, &["checkout", "-q", "topic"]);
    advance_main(&repo);
    let refused = |state: &str, commit: &str| {
        for (arguments, code) in [(["push", "rebase"], 2), (["push", "force"], 1)] {
            let refused = larch().args(arguments).current_dir(&repo).output();
            let refused = refused.expect("push");
            let said = String::from_utf8([refused.stdout, refused.stderr].concat());
            let said = said.expect("UTF-8");
            assert_eq!(refused.status.code(), Some(code), "{said}");
            assert!(said.contains(state) && said.contains(&commit[..12]), "{said}");
        }
    };
    for (from, back) in [(&taken_in, &pulled), (&pulled, &pushed), (&pushed, &first)] {
        installed_git(&bare, &["update-ref", "refs/heads/topic", back]);
        refused("back from", from);
        assert_eq!(installed_git(&bare, &["rev-parse", "topic"]), *back);
    }
    installed_git(&bare, &["update-ref", "-d", "refs/heads/topic"]);
    refused("others deleted", &first);
    assert_eq!(installed_git(&bare, &["branch", "--list", "topic"]), "");

    // Who goes on from there may push.
    installed_git(&bare, &["update-ref", "refs/heads/topic", &first]);
    commit(&repo, "repair.txt", "repair\n", "a repair");
    let repair = installed_git(&repo, &["rev-parse", "HEAD"]);
    refused(&pushed[..12], &repair);
    installed_git(&repo, &["fetch", "-q", "origin", "topic"]);
    installed_git(&repo, &["reset", "-q", "--hard", "FETCH_HEAD"]);
    installed_git(&repo, &["cherry-pick", &repair]);
    larch().args(["push", "rebase"]).current_dir(&repo).assert().success();
    let subjects = installed_git(&bare, &["log", "--format=%s", "topic"]);
    assert_eq!(subjects, "a repair\ntopic work\nmain work\ninit");
    // Nor does the end of an earlier branch hold up a new one of its name.
    installed_git(&bare, &["update-ref", "-d", "refs/heads/topic"]);
    git(&repo, &["checkout", "main"]);
    installed_git(&repo, &["merge", "-q", "--ff-only", "topic"]);
    installed_git(&repo, &["branch", "-q", "-D", "topic"]);
    git(&repo, &["checkout", "-b", "topic"]);
    commit(&repo, "new.txt", "new\n", "new work");
    larch().args(["push", "rebase"]).current_dir(&repo).assert().success();
}

/// Somebody pushes to the branch while a rebase of it isn't pushed yet. Each command
/// is a process of its own, as in a run that was held back or resumed.
#[test]
fn what_others_push_during_a_rebase_stays() {
    let (root, repo) = setup(&Setup::Topic);
    git(&repo, &["push", "origin", "topic"]);
    let bare = root.path().join("origin.git");
    let there = || installed_git(&bare, &["rev-parse", "topic"]);
    let push = |arguments: &[&str]| {
        let output = larch()
            .env("LARCH_TEST_PUSH_WITHOUT_PAUSE", "1")
            .arg("push")
            .args(arguments)
            .current_dir(&repo)
            .output()
            .expect("push");
        let said = [output.stdout, output.stderr].concat();
        (output.status.code(), String::from_utf8(said).expect("UTF-8"))
    };
    advance_main(&repo);
    installed_git(root.path(), &["clone", "-q", "-b", "topic", "origin.git", "theirs"]);
    let theirs = root.path().join("theirs");
    commit(&theirs, "theirs.txt", "theirs\n", "their work");
    installed_git(&theirs, &["push", "-q", "origin", "topic"]);
    let their = there();

    let held = push(&["rebase", "--no-push"]);
    assert_eq!(held, (Some(0), String::new()));
    for (arguments, code) in [
        (&["force"][..], 1),
        (&["rebase"], 2),
        (&["force", "--expected-remote-oid", &their], 1),
    ] {
        let (ended, said) = push(arguments);
        assert_eq!(ended, Some(code), "{said}");
        assert!(said.contains(&their[..12]), "{said}");
        assert!(said.contains("git pull --rebase origin topic"), "{said}");
        assert_eq!(there(), their);
    }

    installed_git(&repo, &["pull", "-q", "--rebase", "origin", "topic"]);
    let (ended, said) = push(&["rebase"]);
    assert_eq!(ended, Some(0), "{said}");
    assert_eq!(there(), installed_git(&repo, &["rev-parse", "HEAD"]));
    let subjects = installed_git(&bare, &["log", "--format=%s", "topic"]);
    assert_eq!(subjects, "their work\ntopic work\nmain work\ninit");
    assert_fsck_clean(&repo);
}

#[test]
fn rebase_continue_requires_an_active_rebase() {
    let (_root, repo) = setup(&Setup::Main);
    refuse_editor(&repo);

    larch()
        .args([
            "push",
            "rebase",
            "--continue",
            "--no-push",
            "--keep-on-conflict",
        ])
        .current_dir(&repo)
        .assert()
        .code(3)
        .stdout("REBASE_ERROR=--continue called but no rebase is in progress\n");
}

#[test]
fn rebase_no_push_skip_if_pushed_detects_published_branch() {
    let (_root, repo) = setup(&Setup::Topic);
    git(&repo, &["push", "origin", "topic"]);
    refuse_editor(&repo);

    larch()
        .args(["push", "rebase", "--no-push", "--skip-if-pushed"])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stdout("SKIPPED_ALREADY_PUSHED=true\n");
    assert_fsck_clean(&repo);
}

#[test]
fn rebase_no_push_reports_conflict_and_aborts_without_keep() {
    let (_root, repo) = setup(&Setup::Conflict);
    refuse_editor(&repo);

    larch()
        .args(["push", "rebase", "--no-push"])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout("CONFLICT_FILES=file.txt\n");
    // Without --keep-on-conflict the rebase is aborted, leaving a clean tree.
    assert!(!rebase_in_progress(&repo), "rebase should be aborted");
    assert_fsck_clean(&repo);
}

#[test]
fn checkpoint_probe_routes_nontrivial_conflict_and_keeps_rebase() {
    let (_root, repo) = setup(&Setup::Conflict);
    refuse_editor(&repo);

    larch()
        .args([
            "push",
            "checkpoint-probe",
            "4.r",
            "commit (impl)",
            "--base-remote",
            "origin",
            "--base-ref",
            "main",
        ])
        .current_dir(&repo)
        .assert()
        .code(1)
        .stdout(
            "REBASE_RC=1\nREBASE_OUTCOME=conflict\nROUTE=conflict\nCONFLICT_FILES=file.txt\nCHECKPOINT_NEXT=load-routing\n",
        )
        .stderr("→ rebase-probe: 4.r commit (impl)\n");
    // --keep-on-conflict leaves the rebase in progress for the conflict handoff.
    assert!(
        rebase_in_progress(&repo),
        "rebase should be kept in progress"
    );
    assert_fsck_clean(&repo);
}

#[test]
fn checkpoint_probe_auto_resolves_trivial_larch_logs_conflict() {
    let (_root, repo) = setup(&Setup::Log);
    // topic changes the log (trivial) plus a source file (preserved on continue).
    git(&repo, &["checkout", "-b", "topic"]);
    fs::write(repo.join("larch-logs/run.md"), "topic\n").expect("write log");
    fs::write(repo.join("src.txt"), "topic-src\n").expect("write src");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-m", "topic work"]);
    git(&repo, &["checkout", "main"]);
    fs::write(repo.join("larch-logs/run.md"), "upstream\n").expect("write log");
    git(&repo, &["commit", "-am", "upstream log"]);
    git(&repo, &["push", "origin", "main"]);
    git(&repo, &["checkout", "topic"]);
    refuse_editor(&repo);

    let assert = larch()
        .args([
            "push",
            "checkpoint-probe",
            "4.r",
            "commit (impl)",
            "--base-remote",
            "origin",
            "--base-ref",
            "main",
        ])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stderr("→ rebase-probe: 4.r commit (impl)\n");
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    assert!(
        stdout.starts_with(
            "REBASE_RC=0\nREBASE_OUTCOME=ok\nROUTE=continue\nCHECKPOINT_NEXT=continue\n"
        ),
        "unexpected routing rows: {stdout}"
    );
    // The phantom probe tail composes onto the success output.
    assert!(
        stdout.contains("PHANTOM_STATUS="),
        "missing phantom tail: {stdout}"
    );
    // checkout --ours during a rebase keeps origin/main's log; the source change survives.
    assert!(!rebase_in_progress(&repo), "rebase should complete");
    assert_eq!(
        fs::read_to_string(repo.join("larch-logs/run.md")).expect("read log"),
        "upstream\n"
    );
    assert_eq!(
        fs::read_to_string(repo.join("src.txt")).expect("read src"),
        "topic-src\n"
    );
    assert_fsck_clean(&repo);
}

#[test]
fn checkpoint_probe_removes_a_trivial_file_deleted_upstream_and_skips_the_empty_commit() {
    let (_root, repo) = setup(&Setup::Log);

    git(&repo, &["checkout", "-b", "topic"]);
    fs::write(repo.join("larch-logs/run.md"), "topic\n").expect("write topic log");
    git(&repo, &["commit", "-am", "topic log"]);
    git(&repo, &["checkout", "main"]);
    fs::remove_file(repo.join("larch-logs/run.md")).expect("remove log");
    git(&repo, &["commit", "-am", "remove upstream log"]);
    git(&repo, &["push", "origin", "main"]);
    git(&repo, &["checkout", "topic"]);
    refuse_editor(&repo);

    let assert = larch()
        .args([
            "push",
            "checkpoint-probe",
            "4.r",
            "commit (impl)",
            "--base-remote",
            "origin",
            "--base-ref",
            "main",
        ])
        .current_dir(&repo)
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(
        stdout.starts_with(
            "REBASE_RC=0\nREBASE_OUTCOME=ok\nROUTE=continue\nCHECKPOINT_NEXT=continue\n"
        ),
        "unexpected routing rows: {stdout}"
    );
    assert!(!repo.join("larch-logs/run.md").exists());
    assert!(!rebase_in_progress(&repo), "rebase should finish");
    assert_fsck_clean(&repo);
}

#[test]
fn rebase_honors_branch_push_remote_when_publishing_a_new_branch() {
    let (root, repo) = setup(&Setup::Topic);
    git(root.path(), &["init", "--bare", "fork.git"]);
    let fork = root.path().join("fork.git");
    git(
        &repo,
        &["remote", "add", "fork", fork.to_str().expect("fork path")],
    );
    git(&repo, &["config", "branch.topic.pushRemote", "fork"]);
    refuse_editor(&repo);

    larch()
        .args(["push", "rebase"])
        .current_dir(&repo)
        .assert()
        .success()
        .stdout("");
    let fork_ref = StdCommand::new("git")
        .args(["ls-remote", "--heads", "fork", "topic"])
        .current_dir(&repo)
        .output()
        .expect("read fork topic");
    assert!(
        !fork_ref.stdout.is_empty(),
        "topic must be pushed to its configured push remote"
    );
    assert_fsck_clean(&repo);
}

#[test]
fn checkpoint_probe_forked_target_defaults_to_upstream() {
    let (root, repo) = setup(&Setup::Main);
    // Publish to an `upstream` remote only; `--forked-target true` selects it.
    git(root.path(), &["init", "--bare", "upstream.git"]);
    let upstream = root.path().join("upstream.git");
    git(
        &repo,
        &[
            "remote",
            "add",
            "upstream",
            upstream.to_str().expect("upstream path"),
        ],
    );
    git(&repo, &["push", "upstream", "main"]);
    git(&repo, &["checkout", "-b", "topic"]);
    write(&repo, "topic.txt", "topic\n");
    git(&repo, &["add", "topic.txt"]);
    git(&repo, &["commit", "-m", "topic work"]);
    refuse_editor(&repo);

    let assert = larch()
        .args([
            "push",
            "checkpoint-probe",
            "7.r",
            "commit (review)",
            "--forked-target",
            "true",
        ])
        .current_dir(&repo)
        .assert()
        .code(0)
        .stderr("→ rebase-probe: 7.r commit (review)\n");
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    assert!(
        stdout.starts_with(
            "REBASE_RC=0\nSKIPPED_ALREADY_FRESH=true\nREBASE_OUTCOME=skipped\nROUTE=continue\nCHECKPOINT_NEXT=continue\n"
        ),
        "forked target should resolve upstream/main as already fresh: {stdout}"
    );
    assert_fsck_clean(&repo);
}

#[test]
fn checkpoint_probe_rejects_malformed_positionals() {
    let (_root, repo) = setup(&Setup::Main);
    refuse_editor(&repo);

    for args in [
        vec!["push", "checkpoint-probe", "only-one"],
        vec!["push", "checkpoint-probe", "a", "b", "c"],
        vec![
            "push",
            "checkpoint-probe",
            "a",
            "b",
            "--forked-target",
            "maybe",
        ],
    ] {
        larch()
            .args(&args)
            .current_dir(&repo)
            .assert()
            .code(2)
            .stdout("");
    }
}
