//! Asks the installed `git` again each question whose answer the unit tests use
//! (`larch_test_support::RecordedGit`).

use std::{
    fs,
    io::Write as _,
    path::Path,
    process::{Command, Output, Stdio},
};

use larch_test_support::{
    CLONE_FROM_A_BROKEN_LENDER, CLONE_OF_BROKEN_SETTINGS, CLONE_OF_NOTHING, RunFolder,
    check_recorded_git, git, listed_tests, recorded_groups, wrong_marks,
};

/// The installed `git`, with the identity and the date of the one in process.
fn installed(directory: &Path, arguments: &[&str], input: &str) -> Output {
    let mut command = Command::new("git"); // lint-subprocess-via-runner: ok the installed git is what the recorded answers are compared with
    command
        .args(arguments)
        .current_dir(directory)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", directory)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        // Which branches a title leaves out differs between versions.
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "merge.suppressDest")
        .env("GIT_CONFIG_VALUE_0", "main")
        .env("GIT_CONFIG_KEY_1", "merge.suppressDest")
        .env("GIT_CONFIG_VALUE_1", "master")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for who in ["AUTHOR", "COMMITTER"] {
        command
            .env(format!("GIT_{who}_NAME"), "Larch Fixture")
            .env(format!("GIT_{who}_EMAIL"), "fixture@example.invalid")
            .env(format!("GIT_{who}_DATE"), "2001-02-03T04:05:06Z");
    }
    let mut child = command.spawn().expect("the installed git");
    let mut stdin = child.stdin.take().expect("its input");
    stdin.write_all(input.as_bytes()).expect("its input");
    drop(stdin);
    child.wait_with_output().expect("the installed git")
}

#[test]
fn the_installed_git_still_gives_each_recorded_answer() {
    let groups = recorded_groups();
    assert_ne!(groups, [""; 0], "the groups");
    for group in groups {
        check_recorded_git(&group, RunFolder::new().path(), installed);
    }
}

#[test]
fn a_clone_of_a_repository_with_broken_settings_says_all_this() {
    let folder = RunFolder::new();
    let at = folder.path();
    git(at, &["init", "-q", "broken"]);
    fs::write(at.join("broken/.git/config"), "no config\n").expect("settings");
    let from = at.join("broken").display().to_string();
    let output = installed(
        at,
        &["clone", "--shared", "--no-checkout", &from, "replay"],
        "",
    );
    assert_eq!(output.status.code(), Some(128));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        CLONE_OF_BROKEN_SETTINGS
    );
}

#[test]
fn a_clone_of_nothing_says_all_this() {
    let folder = RunFolder::new();
    let at = folder.path().display().to_string();
    let gone = format!("file://{at}/gone");
    let output = installed(folder.path(), &["clone", &gone, "repo"], "");
    assert_eq!(output.status.code(), Some(128));
    let said = String::from_utf8_lossy(&output.stderr).replace(&at, "");
    assert_eq!(said, CLONE_OF_NOTHING);
}

/// Unpack every object of the repository `git_directory`, and delete the file
/// `x\n`.
fn lose(git_directory: &Path) {
    let packs = git_directory.join("objects/pack");
    let aside = git_directory.join("aside");
    fs::rename(&packs, &aside).expect("aside");
    fs::create_dir(&packs).expect("packs");
    for entry in fs::read_dir(&aside).expect("aside") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|kind| kind == "pack") {
            let mut command = Command::new("git"); // lint-subprocess-via-runner: ok the installed git unpacks what its own clone packed
            let unpacked = command
                .args(["unpack-objects", "-q"])
                .current_dir(git_directory)
                .stdin(fs::File::open(&path).expect("pack"))
                .status();
            assert!(unpacked.expect("git").success());
        }
    }
    let object = "objects/58/7be6b4c3f93f93c489c0111bba5596147a26cb";
    fs::remove_file(git_directory.join(object)).expect("the object");
}

/// larch's clone beside another one (#10100), with the arguments that the unit
/// tests of `/implement-epic` see it send: it copies the objects the other has,
/// so it works where the server lost one, and then needs the other no more. The
/// other is a sibling, or of another run. A sibling that lost one fails it, and a
/// plain clone beside it is whole.
#[test]
fn a_clone_copies_the_objects_that_another_has() {
    for (lender, broken) in [
        ("s1-1", false),
        ("another run/steps/s7/clones/s7-1/.git", false),
        ("s1-1", true),
    ] {
        let folder = RunFolder::new();
        let at = folder.path();
        let must = |directory: &Path, arguments: &[&str]| {
            let output = installed(directory, arguments, "");
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "git {arguments:?}: {said}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        git(at, &["init", "-q", "source"]);
        let source = at.join("source");
        fs::write(source.join("fmt.txt"), "x\n").expect("file");
        git(&source, &["add", "."]);
        git(&source, &["commit", "-q", "-m", "one"]);
        must(at, &["clone", "-q", "--bare", "source", "served.git"]);
        // An address that git fetches from by its protocol, not by copying files.
        let url = format!("file://{}", at.join("served.git").display());
        must(at, &["clone", &url, "s1-1"]);
        lose(&if broken {
            at.join("s1-1/.git")
        } else {
            at.join("served.git")
        });
        // A sibling is named by its folder, another run's by its whole path.
        let other = at.join(lender);
        let named = if lender == "s1-1" {
            lender.to_owned()
        } else {
            let run = other.parent().expect("its clone");
            fs::create_dir_all(run.parent().expect("clones")).expect("clones");
            fs::rename(at.join("s1-1"), run).expect("another run's");
            other.display().to_string()
        };
        fs::create_dir(at.join("s1-2")).expect("claimed");
        let line = [
            "clone",
            "--reference-if-able",
            &named,
            "--dissociate",
            &url,
            "s1-2",
        ];
        let output = installed(at, &line, "");
        let said = String::from_utf8_lossy(&output.stderr);
        if broken {
            assert_eq!(output.status.code(), Some(128));
            assert_eq!(said, CLONE_FROM_A_BROKEN_LENDER);
            must(at, &["clone", &url, "s1-3"]);
            must(&at.join("s1-3"), &["fsck", "--connectivity-only"]);
            continue;
        }
        assert!(output.status.success(), "{said}");
        fs::remove_dir_all(other).expect("the other goes");
        let clone = at.join("s1-2");
        assert!(!clone.join(".git/objects/info/alternates").exists());
        must(&clone, &["fsck", "--connectivity-only"]);
        assert_eq!(must(&clone, &["show", "HEAD:fmt.txt"]), "x\n");
    }
}

/// `docs/validate.md`, "Which tests run where".
#[test]
fn each_marked_test_is_one_of_this_executable() {
    let wrong = wrong_marks("larch-test-support/recorded_git", &listed_tests(&[]));
    assert_eq!(wrong, [""; 0], "test-sets.tsv: ignored, or no test");
}
