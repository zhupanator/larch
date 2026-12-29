//! `audit-epic-run` fetches the commit of an installed release by its full id. Its
//! unit tests answer that fetch; here the installed `git` does it.

use std::path::Path;

use larch_adapters::{
    FetchMode, FetchRequest, GitCli, GitCliPolicy, GitRefspec, GitRemote, GixRepository, TokioProcessRunner,
    runtime::{Cancellation, LarchRuntime},
};
use larch_core::{RepositoryRead as _, Revision};
use larch_test_support::{RunFolder, git, git_try};

const HERE: &str = "refs/remotes/origin/snapshot";

fn fetch(repository: &Path, id: &str) -> bool {
    fetch_spec(repository, format!("{id}:{HERE}"))
}

fn fetch_spec(repository: &Path, spec: String) -> bool {
    let request = FetchRequest {
        remote: GitRemote::new("origin").expect("remote"),
        refspec: Some(GitRefspec::new(spec).expect("refspec")),
        quiet: true,
        no_tags: true,
        mode: FetchMode::Standard,
    };
    let runner = TokioProcessRunner::default();
    let policy = GitCliPolicy::new(repository.to_path_buf()).expect("policy");
    LarchRuntime::new().expect("runtime").block_on(async {
        GitCli::new(&runner, policy)
            .fetch(request, &Cancellation::new())
            .await
            .is_ok()
    })
}

#[test]
fn an_object_is_fetched_by_its_id_and_an_absent_one_is_refused() {
    let folder = RunFolder::new();
    let (upstream, here) = (folder.path().join("upstream"), folder.path().join("here"));
    for repository in [&upstream, &here] {
        std::fs::create_dir(repository).expect("folder");
        git(repository, &["init", "-q"]);
    }
    let commit = |message| {
        git(
            &upstream,
            &["commit", "-q", "--allow-empty", "-m", message],
        );
        git(&upstream, &["rev-parse", "HEAD"])
    };
    let first = commit("first");
    // No branch or tag of upstream names `first` itself.
    commit("second");
    git(&upstream, &["tag", "-a", "-m", "t", "tagged", &first]);
    let tag = git(&upstream, &["rev-parse", "tagged"]);
    let address = upstream.to_str().expect("a path");
    git(&here, &["remote", "add", "origin", address]);

    assert!(!fetch(&here, &"1".repeat(40)));
    git_try(&here, &["rev-parse", "--verify", HERE]).expect_err("nothing fetched");
    for id in [&first, &tag] {
        assert!(fetch(&here, id), "{id}");
        assert_eq!(&git(&here, &["rev-parse", "--verify", HERE]), id);
    }
}

/// The release commands fetch an id alone, and ask a repository that they opened
/// before.
#[test]
fn a_commit_fetched_without_a_name_is_found_by_an_opened_repository() {
    let folder = RunFolder::new();
    let (upstream, here) = (folder.path().join("upstream"), folder.path().join("here"));
    std::fs::create_dir(&upstream).expect("folder");
    git(&upstream, &["init", "-q"]);
    let commit = || {
        git(&upstream, &["commit", "-q", "--allow-empty", "-m", "commit"]);
        git(&upstream, &["rev-parse", "HEAD"])
    };
    let released = commit();
    git(folder.path(), &["clone", "-q", "upstream", "here"]);
    let newer = commit();

    let repository = GixRepository::discover(&here).expect("repository");
    let id = |name: &str| repository.resolve_revision(&Revision::new(name.as_bytes()));
    assert!(id(&newer).is_err());
    assert!(!fetch_spec(&here, "1".repeat(40)));
    assert!(fetch_spec(&here, newer.clone()));
    let [released, newer] = [&released, &newer].map(|name| id(name).expect(name));
    assert!(repository.is_ancestor(&released, &newer).expect("ancestry"));
    assert!(!repository.is_ancestor(&newer, &released).expect("ancestry"));
}
