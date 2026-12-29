//! `rebalance-tests` pushes a branch only when `origin` has none of that name. Its
//! unit tests answer the push; here the installed `git` keeps the lease.

use std::fs;

use larch_adapters::{
    ForceWithLease, GitCli, GitCliPolicy, GitPushTarget, GitRef, GitRefspec, GitRemote,
    PushRequest, TokioProcessRunner,
    runtime::{Cancellation, LarchRuntime},
};
use larch_test_support::{RunFolder, git, git_try};

#[test]
fn a_push_that_expects_no_branch_refuses_one_that_is_there() {
    let folder = RunFolder::new();
    let (work, origin) = (folder.path().join("work"), folder.path().join("origin.git"));
    let address = origin.to_str().expect("a path");
    git(folder.path(), &["init", "-q", "--bare", address]);
    fs::create_dir(&work).expect("work");
    git(&work, &["init", "-q"]);
    git(&work, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&work, &["remote", "add", "origin", address]);
    git(&work, &["checkout", "-q", "-b", "topic"]);

    let push = || {
        let name = "refs/heads/topic";
        let request = PushRequest {
            remote: GitPushTarget::Configured(GitRemote::new("origin").expect("remote")),
            refspecs: vec![GitRefspec::new(format!("{name}:{name}")).expect("refspec")],
            force_with_lease: Some(ForceWithLease::ExpectingAbsent {
                reference: GitRef::new(name).expect("ref"),
            }),
            set_upstream: true,
            prune: false,
        };
        let runner = TokioProcessRunner::default();
        let policy = GitCliPolicy::new(work.clone()).expect("policy");
        LarchRuntime::new().expect("runtime").block_on(async {
            GitCli::new(&runner, policy)
                .push(request, &Cancellation::new())
                .await
        })
    };
    let there = || git_try(&origin, &["rev-parse", "--verify", "refs/heads/topic"]);

    there().expect_err("a new branch");
    push().expect("no branch there");
    let first = there().expect("pushed");
    git(&work, &["commit", "-q", "--allow-empty", "-m", "second"]);
    // The branch would fast-forward. Only the lease refuses it.
    push().expect_err("a branch there");
    assert_eq!(there().expect("the branch"), first);
}
