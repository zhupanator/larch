//! The claim on the repair of a red default branch, in the ref of a repository
//! that only a push can change (#10537), with the installed `git`.

use larch_adapters::gitlab::claim_ref::CLAIMS;
use larch_core::red_main::claim::{CLAIM_REF, ClaimWrite};
use std::{path::Path, process::Command, thread};

fn installed_git(folder: &Path, arguments: &[&str]) -> String {
    let mut git = Command::new("git");
    let output = git.current_dir(folder).args(arguments).output();
    let output = output.expect("git");
    assert!(output.status.success(), "{arguments:?}: {output:?}");
    String::from_utf8(output.stdout).expect("text")
}

fn project() -> (tempfile::TempDir, String) {
    let root = tempfile::tempdir().expect("a folder");
    installed_git(root.path(), &["init", "-q", "--bare"]);
    let url = format!("file://{}", root.path().display());
    (root, url)
}

#[test]
fn of_two_writers_one_wins_and_the_record_goes() {
    let (root, url) = project();
    let read = || (CLAIMS.read)(&url).expect("a read");
    let write = |before: Option<&str>, after| (CLAIMS.write)(&url, before, after);
    assert_eq!(read(), None);
    assert_eq!(write(None, Some("{\"one\": 1}")), Ok(ClaimWrite::Written));
    let first = read().expect("a record");
    assert_eq!(first.text.trim_end(), "{\"one\": 1}");
    // Whoever read no record, or an older one, has lost.
    assert_eq!(write(None, Some("other")), Ok(ClaimWrite::Lost));
    let before = Some(first.commit.as_str());
    assert_eq!(write(before, Some("two")), Ok(ClaimWrite::Written));
    assert_eq!(write(before, Some("late")), Ok(ClaimWrite::Lost));
    assert_eq!(write(before, None), Ok(ClaimWrite::Lost));
    let second = read().expect("a record");
    assert_eq!(second.text.trim_end(), "two");
    assert_eq!(write(Some(&second.commit), None), Ok(ClaimWrite::Written));
    assert_eq!(write(Some(&second.commit), None), Ok(ClaimWrite::Gone));
    assert_eq!(read(), None);
    assert_eq!(installed_git(root.path(), &["for-each-ref", CLAIM_REF]), "");
}

#[test]
fn of_writers_at_the_same_moment_one_wins() {
    let (root, url) = project();
    let write = |before: Option<&str>, after: &str| (CLAIMS.write)(&url, before, Some(after));
    let mut before = None;
    for round in 0..3 {
        let old = before.as_deref();
        let texts: Vec<_> = (0..4).map(|own| format!("{round} of {own}")).collect();
        let ends: Vec<_> = thread::scope(|scope| {
            let write = &write;
            let mut all = Vec::new();
            for text in &texts {
                all.push(scope.spawn(move || write(old, text)));
            }
            all.into_iter().map(|one| one.join().expect("a writer")).collect()
        });
        let won: Vec<_> = (0..4).filter(|own| ends[*own] == Ok(ClaimWrite::Written)).collect();
        assert_eq!(won.len(), 1, "{ends:?}");
        let now = (CLAIMS.read)(&url).expect("a read").expect("a record");
        assert_eq!(now.text.trim_end(), texts[won[0]]);
        before = Some(now.commit);
    }
    // And no other ref was made.
    let refs = installed_git(root.path(), &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs.trim_end(), CLAIM_REF);
}

#[test]
fn a_project_that_takes_no_such_push_is_told_from_a_failure() {
    let (root, url) = project();
    installed_git(
        root.path(),
        &["config", "receive.hideRefs", "refs/larch-repair"],
    );
    let write = (CLAIMS.write)(&url, None, Some("one"));
    assert!(matches!(write, Ok(ClaimWrite::Refused(_))), "{write:?}");
    let gone = (CLAIMS.read)("file:///nowhere/at/all");
    assert!(gone.is_err());
}

/// Git makes no commit of an empty text. No server was asked.
#[test]
fn a_commit_that_fails_here_is_no_refusal() {
    let (_root, url) = project();
    let write = (CLAIMS.write)(&url, None, Some(""));
    let failed = write.expect_err("a failure");
    assert!(failed.detail.contains("can't commit the claim"), "{failed:?}");
}

/// A failure that may pass is no refusal, whatever the project's address holds.
#[test]
fn a_ref_that_is_locked_for_a_moment_is_no_refusal() {
    let root = tempfile::tempdir().expect("a folder");
    let project = root.path().join("403/protected-denied.git");
    std::fs::create_dir_all(&project).expect("a folder");
    installed_git(&project, &["init", "-q", "--bare"]);
    let url = format!("file://{}", project.display());
    let lock = project.join(format!("{CLAIM_REF}.lock"));
    std::fs::create_dir_all(lock.parent().expect("a folder")).expect("a folder");
    std::fs::write(&lock, "").expect("a lock");
    let write = || (CLAIMS.write)(&url, None, Some("one"));
    let failed = write().expect_err("a failure");
    assert!(failed.detail.contains("[remote rejected]"), "{failed:?}");
    std::fs::remove_file(&lock).expect("no lock");
    assert_eq!(write(), Ok(ClaimWrite::Written));
}
