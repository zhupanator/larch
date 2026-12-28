# Validation on the Mac

`make validate` checks a commit of larch on a Mac and publishes a receipt for
its tree. It is for larch's own development: no release holds it, and installed
larch versions don't know it. The driver is `crates/larch-validate`.

## Commands

| Command | What it does |
|---|---|
| `make validate-tools` | Installs the pinned tools. Needed once, and again when a pin changes. |
| `make validate-quick` | For use while working. Runs the linters on the changed files and prints their results before anything is compiled, then Clippy and the tests of the affected packages. Gives no receipt. |
| `make validate` | Starts the full validation of `HEAD` in the background, or joins an equal one, and returns. |
| `make validate PR=<number>` | The same, and starts the receipt check of that pull request once the code passed or failed. |
| `make validate-watch` | Starts the worker that does this for every open pull request, unless it runs. `make validate` and `make validate-quick` do so too. |
| `make validate-wait` | Waits at most 150 s and says `WAIT`, `PASS` or `FAIL`. Call it again on `WAIT`. |

Run `make validate` before a branch's first push and after each later change to
its code. The checkout must be clean, since the receipt is for a commit.

For `make validate-quick`, a package is affected by its own files, by a file
outside `crates/` that its Rust files name, and by the packages it is built on.
`fixtures/`, `test_data/` and the workspace's own files affect every package. It
names the changed files for which it ran no test.

`FAIL` names the first check that failed and prints the end of its log.
`FAIL machine problem, no failed test` says that the Mac was the reason, and
nothing about the code.

`ARGS` passes options to `make validate`:

| Option | Meaning |
|---|---|
| `--progress DIR` | Also write a small new file into `DIR` at each step and at least every 5 minutes. A step owner of `/implement-epic` gives its step directory, where a new file renews its deadline. |
| `--deadline EPOCH` | When the asker needs the result, in seconds since 1970. Without it, 7,200 s after the request, which is how long installed larch versions wait for CI. |
| `--automatic` | For a caller with nobody there. Refused while the machine is not fit. |
| `--measure` | Run in full whatever receipt there is, and share the run with nobody. |
| `--threads N` | Run `N` tests at a time in place of 8. |

## What it checks

It stops at the first failure, with what is cheap first:

1. Every linter of CI, at CI's versions, with formatting. All of them run, so
   every lint problem shows at once.
2. `gitleaks` over the commits that a push would add, and over the files.
3. Dependency policy and Clippy.
4. One build for coverage, which serves the policy scan, `agent-sync`,
   `contains-pins`, plugin and bootstrap validation, the shell harnesses, all
   tests with the doctests, and the 88% limit with CI's exclusions.

The checks don't see the caller's `LARCH_*`, `CARGO_*`, `RUST*`, `GIT_*`,
`LLVM_*`, `MAKE*`, `VALIDATE_*`, `HARNESS_*`, `SKIP` and `PRE_COMMIT*` settings.
`crates/larch-validate/src/checks.rs` lists the checks, and `pins.rs` the
versions and limits, which a test compares with CI's.

## The receipt

A receipt is the ref `refs/larch-validated/v1/<tree id>` on `origin`, which
points at the validated commit. GitHub accepts, lists and deletes such refs,
and they start no workflow. It is pushed after the checkout was found unchanged
and is then read back.

A tree that has a receipt is not checked again. Only the commits that a push
would add are still scanned for secrets, since the receipt covers the tree and
not the way to it. That scan takes a turn in the queue like any other run.

Raise `CONTRACT` in `pins.rs` when what is checked changes in a way that the
tree doesn't show. A receipt is removed once its commit is 14 days old, unless
an open pull request has that commit or its tree, or builds on it.

A receipt guards against forgetting, not against forging. See
[Workflow Trust and Mutations](security/workflow-trust-and-mutations.md).

## The check on a pull request

The workflow `receipt-check` looks for the receipt of a pull request's head and
reports the nine required checks that aren't secret scans, through GitHub's
checks API. It is started by hand or by the worker, on `main`, with the number
of the pull request, its head and the tip of `main`. It drops a request when one
of them has changed.

A missing receipt is reported nowhere, so the checks stay missing and nobody
starts to repair code that nothing is wrong with. A confirmed failure is
reported on `rust-coverage`, with the reason.

A receipt counts for the tree it names, and for clean merges of `main` after it
that bring no other validation and no other workflow. So GitHub can update a
branch without another run. Two changes that pass alone may still break
together. That is accepted: the run after the merge finds it.

When `main` has another validation or workflow than a pull request that is
ready, the check gives nothing and the worker lets GitHub update the branch. A
draft can't merge, so its own tree decides and nobody moves its branch. `main`'s
rule that a branch be up to date covers it once it is ready.

While pull request CI still gives these checks itself, the answer is only
recorded in the workflow's run, except for branches that start with
`receipt-proof/`. `REPORTED_HEADS` in `pins.rs` is the switch.

GitHub gives reported checks to the oldest CI run of a head. When CI ran again
at the same head, after a new label or a reopened pull request, they don't count
until the older run is deleted (`gh run delete`). The worker says so on the pull
request.

## The worker

It looks every 30 s at the operator's own open pull requests to `main`, none of
forks, and validates the heads that no receipt covers, one at a time: first
those that are ready, then the oldest. It uses `main`'s driver and a checkout of
its own, installs the tools that a head pins itself, and drops a head that was
replaced.

- A supervisor starts it again when it dies. There is one of each for a Mac.
- A failure of the code counts once it came twice. Then the check reports it.
- A problem of the Mac is told in a comment the first time it holds up a head,
  since whoever waits for the checks has a deadline. After three at one head the
  worker stops there. While the memory guard holds, it tries nothing and counts
  nothing.
- `~/.cache/larch-validate/watch/events.tsv` keeps the counts, and `worker.log`
  what it did. `LARCH_VALIDATE_WATCH=0` keeps a command from starting it.

## One at a time

All clones on the machine share one queue in `~/.cache/larch-validate/`, and
requests take turns in the order asked. Equal requests are joined: the same
commit, remote, contract and number of threads. A worker holds a file lock for
its whole life, so a dead one is noticed without trusting a pid, and the next
worker stops the programs that it left. A git or gh call that takes over 5
minutes is stopped with what it started and fails the request, so it can't hold
the queue.

Each request keeps its progress and logs in a directory of its own. The last 20
are kept.

## Protecting the Mac

When `fseventsd` passes 1 GB, the validation stops its own programs, gives no
receipt and lets nobody else start. It tries again once the memory has fallen
below 75% of that, at most three times, and waits 45 minutes at most in all. It
gives up earlier when the nearest deadline leaves no time for a run. Then every
waiting request ends as a problem of the machine, and `--automatic` requests
are refused until the memory has fallen.

`LARCH_VALIDATE_MEMORY_MB` sets another limit.
