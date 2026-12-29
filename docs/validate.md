# Validation on the Mac

`make validate` checks a commit of larch on a Mac and publishes a receipt for
its tree. It is for larch's own development: no release holds it, and installed
larch versions don't know it. The driver is `crates/larch-validate`.

## Commands

| Command | What it does |
|---|---|
| `make validate-tools` | Installs the pinned tools. Needed once, and again when a pin changes. |
| `make validate-quick` | For use while working. Runs the linters on the changed files, and at the same time Clippy and the build of the tests of the affected packages, then these tests. A failed linter ends the rest. One at a time in a clone. Gives no receipt. |
| `make validate` | Starts the full validation of `HEAD` in the background, or joins an equal one, and returns. |
| `make validate PR=<number>` | The same, and starts the receipt check of that pull request once the code passed. A failure is reported only by the worker below, if it runs, once it has confirmed it. |
| `make validate-watch` | Starts the worker that does this for your open pull requests, unless it runs. No other command starts it. |
| `make validate-wait` | Waits at most 150 s and says `WAIT`, `PASS` or `FAIL`. Call it again on `WAIT`. The first test that fails ends one wait at once: `WAIT ... failed already: <test>`. |

Run `make validate` before a branch's first push and after each later change to
its code. The checkout must be clean, since the receipt is for a commit.

For `make validate-quick`, a package is affected by its own files, by a file
outside `crates/` that its Rust files name, and by the packages it is built on.
`fixtures/`, `test_data/` and the workspace's own files affect every package. It
names the changed files for which it ran no test.

`FAIL` names the first check of the list below that the code failed and prints the
end of its log. `make validate-wait` then does the same for any other that failed
in that run. A pull request is told only of the first, since no second run has
confirmed the others.
`FAIL machine problem, no failed test` says that the Mac was the reason, and
nothing about the code. That is also said when a check was ended by a signal,
when a program could not be started (exit code 126, 127, or 128 and above), also
inside a recipe of `make`, when the pinned linters are missing, and when crates
or advisories could not be fetched. A `Cargo.lock` that is out of date and a
mistake in `deny.toml` are failures of the code.

`ARGS` passes options to `make validate`:

| Option | Meaning |
|---|---|
| `--progress DIR` | Also write a small new file into `DIR` at each step and at least every 5 minutes. A step owner of `/implement-epic` gives its step directory, where a new file renews its deadline. |
| `--deadline EPOCH` | When the asker needs the result, in seconds since 1970. Without it, 7,200 s after the request, which is how long installed larch versions wait for CI. |
| `--automatic` | For a caller with nobody there. Refused while the machine is not fit. |
| `--measure` | Run in full whatever receipt there is, and share the run with nobody. |
| `--threads N` | Run `N` tests at a time in all test programs together, in place of 16. One program runs 8 at most. |

## What it checks

Each step starts as soon as the steps it needs have passed, so most of them run
at the same time:

1. `gitleaks` over the commits that a push would add, and over the files.
   Nothing else starts before it has passed.
2. Every linter of CI, at CI's versions, with formatting. All of them run, so
   every lint problem shows at once.
3. The fetch of the crates, that `Cargo.lock` is up to date, and the fetch of the
   advisories.
4. Once the crates are there, Clippy and one build for coverage. Once the
   advisories are too, the dependency policy.
5. With that build, all at once: the policy scan, `agent-sync`, `contains-pins`,
   plugin and bootstrap validation, the shell harnesses, and all tests with the
   doctests.
6. After the policy scan and the tests, the 88% limit with CI's exclusions. The
   report counts only programs from this build. Cargo keeps earlier build
   artifacts and reuses them when their inputs match.

The list goes from cheap to dear. A failure stands in `progress` at once. It ends
the steps that come after it in the list, and starts none of them. Those before
it go on, since the first failed step of the list is the one that counts: so the
same code fails in the same step each time, whatever ends first. A step that was
ended so is not named as failed.

Two steps that run at the same time write no file of the other, but for coverage
profiles, which LLVM locks. Clippy and the coverage build have a build directory
each, and both compile incrementally. The compiler state of the coverage build
takes about 5 GB. Before each build, what was written last is kept up to 10,000 MiB,
and the rest is removed. The build then adds its own.
The tests wait for both, since some depend on time. The programs that run beside
the tests use a copy of larch in `target/validate/built/`, since Cargo replaces its own when
the tests start.

The test programs run side by side, the longest first and the small ones in the
gaps, so that the longest decides how long the tests take. Cargo says which
programs there are, and with which arguments and settings: it runs `cargo test`
with a runner that prints each start and starts nothing. The programs must be
those of the build, each once, and each must report that all its tests passed.
They start through the usual runner, in a process group each, and the worker
looks after them as after any step.

A failed test is told before the end: every few seconds the worker looks at what
the programs have said, and writes `failed already: <test>` into `progress`, once
for each program. The first of these lines ends one `make validate-wait` at once,
once for each request in a clone, unless the result is there already. It is a hint
to begin the repair. Only the end of the run is its result.

A failed program ends no other. Together they are one step, `tests-and-doctests`,
which fails with the last of them. Its log names the programs that passed, shows
the end of each failed one, and closes with the names of the failed tests. The
whole output of a program is in a log of its own beside it.

The runner's list stays in the worker's memory. It holds only the settings that
`SETTINGS` in `crates/larch-validate/src/suite.rs` names: paths, names and how to
build, no login.

The checks don't see the caller's `LARCH_*`, `CARGO_*`, `RUST*`, `GIT_*`,
`LLVM_*`, `MAKE*`, `VALIDATE_*`, `HARNESS_*`, `SKIP` and `PRE_COMMIT*` settings.
`crates/larch-validate/src/checks.rs` lists the checks, and `pins.rs` the
versions and limits, which a test compares with CI's.

Nor do they get a credential. `crates/larch-core/data/credential-names.mk` lists
the variables that hold one. `make` gives none of them to any recipe, whatever
the goal, and stops if one is on its command line. So `gh` needs its own login:
if you have only a variable, `unset GH_TOKEN GITHUB_TOKEN` and run
`gh auth login` once. The driver gives them to no check, test, build or installer
either. Started directly, as the receipt check on GitHub does, it leaves
`GH_TOKEN` and `GITHUB_TOKEN` to `gh` and to the calls of `git` that ask the
remote.

## What covers macOS

Larch ships only for macOS, and GitHub's CI, the run after a merge included, is on
Linux. So `make validate` on a Mac before the merge is what tests larch there. It
runs all tests of the workspace. No workflow uses a Mac: the operator removed the
one that tested each merge on GitHub's Macs, since GitHub often had none for it
(#10215).

No Mac tests:

- A merge that nobody validated. Nothing enforces `make validate`: CI's checks are
  enough to merge until the switch of #10070.
- The merged state, when the validated branch lacked the tip of `main`. To test it,
  run `make validate` on `main` afterwards.
- Another Mac than the developer's: an older macOS, a system without the
  developer's programs and settings, or one with System Integrity Protection off.
- The whole suite with each test in a process of its own, as `cargo nextest` runs
  it. `make validate` uses `cargo test`, where the tests of a program share a
  process. CI's `nextest` is on Linux.
- The whole suite in a build without coverage, or with default features.
  `make validate` measures coverage and turns all features on.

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

When `main` has moved, a confirmed failure is dropped like any other request. So
the worker starts the check again until it sees the answer.

A missing receipt is reported nowhere, so the checks stay missing and nobody
starts to repair code that nothing is wrong with. A confirmed failure is
reported on `rust-coverage`, with the reason.

A receipt counts for the tree it names, and for clean merges of `main` after it
that bring no other validation and no other workflow. So GitHub can update a
branch without another run. Two changes that pass alone may still break
together. That is accepted: the run after the merge finds it, unless it breaks
only on macOS, since that run is on Linux.

`VALIDATION` in `pins.rs` lists what counts as the validation: the workflows, the
Makefile, the driver, the settings of the linters and the scripts that a step
starts to judge the code. `Cargo.toml`, `crates/larch-lint` and all else that is
validated are left out. A changed rule in them counts as code, whose clash with a
branch the run after the merge finds.

When `main` has another validation or workflow than a pull request, the check
gives nothing and the worker lets GitHub update the branch. That holds for a
draft too, since the checks that it gets stay when it becomes ready. So a branch
can move under the author of a draft: pull before you push.

A branch need not be up to date with `main`, so checks that were given would stay
good at an unchanged head after `main` got another validation. Each push to
`main` therefore starts the job `receipt-recall` of the `CI` workflow. Where a
receipt gives the checks and `main` now asks for an update, it sets
`rust-coverage` back to waiting, which blocks the merge and starts no fixer. It
leaves every other pull request alone. The job tries three times. If one is left,
it names it and fails, so the `CI` run of `main` is red, and the next push tries
again. One can be left when CI ran more than once at the head, see below. A
branch update helps too, since the new head has no checks.

Until that job is done, such a pull request can still merge. The check on a pull
request, which builds the same program, takes about half a minute once it has a
runner; the job itself has not been measured yet. The check looks at `main` again
right before it gives the last of the nine, `rust-coverage`, and right after. If
its runner dies between these two, an outdated check can stay until the next push. The result is then the same as
if it had merged just before the push. The full run after the merge covers it, on
Linux.

`.github/pull-request-checks` on `main` says who gives the nine checks: `ci`, its
own jobs, or `receipt`, this check. Only `main`'s copy counts, so no branch can
choose. While it says `ci`, the answer is only recorded in the workflow's run,
except for branches that start with `receipt-proof/`. There the check reports, for
a receipt alone; CI's own jobs give the nine as well while the branch has them. The run also says whether CI agrees, and names each check that
differs. A failure is compared on `rust-coverage` alone, since it gives no answer
on the others, whatever step failed.
The worker starts the workflow for a comparison once CI's newest run for the pull
request has ended, and names the check suite of that run. Runs started by hand or
for another pull request don't count. A later run, or the same one started again,
gets a comparison of its own. `make validate PR=<number>` names no run, so that
start only records the answer.

GitHub gives reported checks to the oldest CI run of a head, and only those in
the newest run count. CI runs again at the same head after a new label or a
reopened pull request. Until #10070, that needs a person: once the worker sees
the checks in another run than the pull request's newest, it names that run on
the pull request (`gh run delete`), waits, and then starts the check again. It
knows them by their title, so a run whose own jobs passed is never named.

### Before the switch

`.github/pull-request-checks` must not say `receipt` before all of this holds
(#10070):

- A missing, failed, cancelled or skipped receipt check blocks a merge on GitHub.
  The installed release takes the reported checks and starts no fix for a missing
  one.
- `make validate` passed three times in a row without a false failure.
- The switch can be reverted without a person and without a bypass.
- No job of the nine names is left on a pull request, not even skipped, since
  GitHub lets a required check that was skipped pass.
- CI can't run twice at one head, or the nine come in another way.
- What CI's jobs check and `make validate` doesn't still runs after each merge.

These can follow, since each ends in a missing check, which blocks a merge: eight
requests at once within 7,200 s, a killed worker, and a stop by the guard, after
which the installed release goes on waiting.

## The worker

`make validate-watch` alone starts it, and it runs until it is stopped. It runs
the whole validation on this Mac for each of your open pull requests that has no
receipt, though GitHub's CI tests them too. To stop it, end the supervisor first, since that starts the
worker again:

```bash
lsof -t ~/.cache/larch-validate/watch/supervisor | xargs kill
lsof -t ~/.cache/larch-validate/watch/worker | xargs kill
```

A worker that is still being built holds no lock yet, so run the second line
again a minute later. A validation that the worker started goes on to its end.

It looks every 30 s at the operator's own open pull requests to `main`, none of
forks. It has one checkout for the heads, so it asks for one validation at a
time, in the order in which it found the heads without a receipt. Of those found
in one look, the ones that are ready come first, then the oldest. While one runs,
it goes on with what needs none for the others: it starts checks, lets GitHub
update branches and delivers failures.

It runs the head's own `make validate --automatic`, so a head is judged by the
driver and the tools that it pins itself. A head without this worker in its
driver is told to merge `main`. A head that was replaced is dropped.

- A supervisor starts it again when it dies. There is one of each for a Mac.
- A failure of the code counts once the same step failed twice, also when the
  worker died right after the second one. Then the worker
  starts the check with it, up to three times at most, until `rust-coverage` is
  seen as failed at the head. It never validates that head again.
- Each thing is tried three times at a head: installing its tools, starting its
  validation, a start that leaves no request for this head, a validation that ends
  without an answer, and starting the check.
  Then a comment gives the last output, and nothing more happens at this head.
- A problem of the Mac is told in a comment the first time it holds up a head,
  since whoever waits for the checks has a deadline. A validation gets that
  deadline too: 7,200 s after the head was found. While the memory guard holds,
  nothing is tried and nothing counted.
- `~/.cache/larch-validate/watch/events.tsv` keeps the counts and the order, and
  `worker.log` what it did. With `LARCH_VALIDATE_WATCH=0`,
  `make validate-watch` starts nothing. In an older checkout it also keeps
  `make validate` and `make validate-quick` from starting the worker.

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

When `fseventsd` once grew past the limit here, it went on growing and its memory
didn't fall for over an hour, so restart the Mac then. Others report the same,
and guess that it comes after a number of clean-ups since the service started, at
very roughly 150 million of its context switches. Apple has confirmed neither
(#10207). So a validation writes the switches and the memory into its `progress`,
before its checks and at the end, and into its result. That memory is the
footprint that `top` shows. The limit above goes by the resident size from `ps`,
so the two can differ. From 80 million switches on it advises to restart the Mac
at the next convenient moment. This is a hint: no validation fails or waits
because of the count, and a look that takes over 5 s is given up. A request that ends before its turn has no such line.
`~/.cache/larch-validate/fseventsd.log` keeps the lines of all runs. What the
worker writes on a pull request leaves them out.
