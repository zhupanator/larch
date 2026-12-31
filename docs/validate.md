# Validation on the Mac

`make validate` checks a commit of larch on a Mac and publishes a receipt for
its tree. It leaves the slowest tests to GitHub, see [Which tests run
where](#which-tests-run-where). It is for larch's own development: no release holds it, and installed
larch versions don't know it. The driver is `crates/larch-validate`.

## Commands

| Command | What it does |
|---|---|
| `make push-check` | For every push. Runs side by side the linters on the changed files, larch's own rules (`lint all`) over the whole repository, and, while the Mac has room, Clippy and the fast tests of the changed crates. It takes no [turn](#one-at-a-time) and waits for nobody. At the end it names all faults together. See [Before a push](#before-a-push). |
| `make validate-tools` | Installs the pinned tools. Needed once, and again when a pin changes. |
| `make validate-quick` | For use while working. Runs the linters on the changed files, and at the same time Clippy and the build of the tests of the affected packages. These tests start once they are built, beside Clippy, their programs [side by side](#side-by-side-in-a-quick-run). A failed linter ends the rest. When it passes, its last line says how many unit and integration tests there were. One at a time in a clone. Before it compiles it waits for its [turn](#one-at-a-time). Gives no receipt. |
| `make validate` | Starts the full validation of `HEAD` in the background, or joins an equal one, and returns. |
| `make validate TESTS=all PR=<number>` | The same with all tests, and starts the receipt check of that pull request once the code passed. A failure is told only by `make validate-wait TESTS=all`. With fewer tests it starts no check. |
| `make validate-wait` | Waits at most 150 s and says `WAIT`, `PASS` or `FAIL`. Call it again on `WAIT`. The first test that fails ends one wait at once: `WAIT ... failed already: <test>`. `UNKNOWN`: the queue, which keeps the last 20 results, has none for this clone any more, and its commit has no receipt of its own. Ask again. `make` ends with 2 then as after `FAIL`, so read the word. |

Nobody has to run a validation or a quick run before a push: GitHub's CI judges what
`make push-check` leaves out, before the merge. Use them while the Mac is idle. If it isn't, push.

For `make validate` the checkout must be clean when you ask, since the receipt is for a commit. After
that you can go on in it at once, edit, commit and switch: the validation runs in a
folder of its own. `make validate-wait` answers for the commit that was asked. When the
clone is at another one by then, it says so and never `PASS`.

That folder is `~/.cache/larch-validate/trees/<clone>-<hash of its path>/tree`, a small
repository of its own on no branch. Of the clone's settings it takes only the addresses of
`origin`, without a password or token in them. `make validate` puts the asked commit into its
request, so an amend or a rebase in the clone loses nothing. Each validation brings the folder
to its commit and keeps its `target`, so a build after a change is as short as in the clone. It
is not below the clone, since Cargo would read the clone's `.cargo/config.toml` too. Edit
nothing in there: an edit during a validation, also if it was taken back, ends it with
`FAIL ... was edited during the validation`. In its top directory, and in one with a
`Cargo.toml`, a new file is seen only while it is there, since the checks write into them.

The folder takes about 15 GB. `make validate-clean` removes that of this clone, in a turn of
the queue. The next validation builds from nothing then. When a clone is gone, the next
validation of any clone removes its folder. The first pass in a folder removes
`target/llvm-cov-target` there and in the clone, where older ones built with coverage. So a
branch from before that builds from nothing again.

`TESTS=all` goes with `make validate`, `make validate-wait` and `make validate-quick`.
A wait without it answers only for a run without it.

For `make validate-quick`, a package is affected by its own files, by a file
outside `crates/` that its Rust files name, and by the packages it is built on.
`fixtures/`, `test_data/` and the workspace's own files affect every package. It
names the changed files for which it ran no test.

`FAIL` names the first check of the list below that the code failed and prints the
end of its log. `make validate-wait` then does the same for any other that failed
in that run.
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
| `--measure` | Run in full whatever receipt there is, and share the run with nobody. |
| `--threads N` | Give all test programs together `N` places in place of 20. The three longest run `N` tests at a time each, and 8 at most, the others half as many. All together can run more than `N`. |

## Before a push

`make push-check` looks at the files as they are in the clone, so commit first. Each part goes
to its end though another has failed. Repair what it names, all at once, and push. What it
leaves out or doesn't finish is no reason to wait: CI runs everything again. It scans for no
secrets.

- **Linters**: those that take files get the changed ones, the others look at the whole
  repository. The pinned linters are for Macs. On Linux run `SKIP=cargo-clippy pre-commit
  run --from-ref origin/main --to-ref HEAD` instead of all this.
- **Policy scan**: it takes the newest built larch that has the rules of this clone, which are the
  files of `crates/larch-lint` and the names of credentials in `crates/larch-core`: one of this
  clone, one that a validation of any clone on this Mac has kept, or the shared one in
  `~/.cache/larch-validate/push/larch`. The first push-check of a clone that has built larch with
  the rules and version of main puts it there. It goes before the others, since macOS checks each
  new program at its first start. `make rust-check` and the commit hook drive Clippy with it
  too, where it fits.
  If there is none, it builds larch after the tests, when the Mac has room. Without room the
  findings of one with other rules are advice, and the end says that the rules were not checked.
- **Main**: how many commits main is ahead, and whether they change the same crates. Then
  merge main first, since CI checks what comes of both. This is no fault.
- **Clippy** of the changed crates and all their tests. It goes on past a lint, so it also finds
  what is wrong in the code that is built on it.
- **Tests**: the unit tests of the changed crates, built with incremental compilation, as for
  Clippy. First those of the changed files, by the name of the module. Then, for 20 s, the others but for
  `implement_epic_commands`, which take longer than all others together. The
  [slow ones](#which-tests-run-where) are left to GitHub.

larch-cli counts as changed when a crate that it is built on is. Linters and policy scan end
after 60 s each and get none of the developer's logins. Clippy and the tests with their build end
after 120 s, in a clone that has never built them after 300 s.

There is room for Clippy and the tests if

- fewer runs than `LARCH_PUSH_RUNS` compile, over all clones. The default is one for every
  10 GB of memory above 24 GB, and 5 at most;
- macOS is not short of memory, and the disk has 40 GB free;
- the load average of the last minute is at most twice the number of processors, where each
  run that began in the last 30 s counts for 4 more. Other work counts by that too. Up to
  the number of processors the tests get 8 threads, else 4. Up to three times the
  number there is room for Clippy alone.

Without room both are left out, and the command says why. Each run adds a line with its room,
times and faults to `~/.cache/larch-validate/push-checks.tsv`. After
a run it removes old builds, the oldest first: state of the compiler beyond 10 GB in each of its
two folders below `target/push` and in `target/debug`, and there larch's own programs and
libraries beyond 15 GB. It does nothing in a folder in which Cargo builds or, for the last, a
test runs.

## What a quick run leaves out

- It has no policy scan, no shell harnesses and no check of the dependencies.
- It scans for no secrets.

A review need not wait for the validation. Start both on the same commit, where the reviewers
can read it in a local clone. The review holds for the pushed head only if that is the same
commit.

## What it checks

Each step starts as soon as the steps it needs have passed, so most of them run
at the same time:

1. `gitleaks` over the commits that a push would add, and over the files.
   Only the fetch of the crates and the removal of old compiler state run
   beside it. Nothing else starts before it has passed.
2. Every linter of CI, at CI's versions, with formatting. All of them run, so
   every lint problem shows at once.
3. The fetch of the crates, that `Cargo.lock` is up to date, and the fetch of the
   advisories.
4. Once the crates are there and the scans have passed, Clippy, and after the
   removal one build of all tests. Once the advisories are there too, the
   dependency policy.
5. With that build, all at once: the policy scan, `agent-sync`, `contains-pins`,
   plugin and bootstrap validation, the shell harnesses, and the tests that
   were asked for with the doctests. The harness `test-prompt-text` is left out: it
   compiles and runs Rust tests that are among all tests.

It measures no coverage, and there is no option for it. GitHub's `rust-coverage` does,
before a merge.

The list goes from cheap to dear. A failure stands in `progress` at once. It ends
the steps that come after it in the list, and starts none of them. Those before
it go on, since the first failed step of the list is the one that counts: so the
same code fails in the same step each time, whatever ends first. A step that was
ended so is not named as failed.

Two steps that run at the same time write no file of the other. Clippy and the build of
the tests have a build directory each, and both compile incrementally. The build of the
tests is in `target/all-features`. Its compiler state takes
about 5 GB. Before each build, what was written last is kept up to 10,000 MiB,
and the rest is removed. The build then adds its own.
rustc reads and checks larch's own crates with 8 threads in this build and in the
build of `make validate-quick`. This is an unstable part of rustc, as in CI. So such a
call of the compiler ends after 240 s, and a failed build is repeated without it. `FRONT_END_THREADS`
in `checks.rs` turns it off. Both builds keep their output apart from that of a plain
`cargo test`: after a change, each kind compiles for itself, and the second one takes up to
7 GB in `target`. So use `make validate-quick` or `make quick RUN='cargo test ...'`, which
share theirs where the packages and features are the same.
The tests wait for both builds, since some depend on time. The programs that run beside
the tests use the larch in `target/validate/built/`, since Cargo replaces its own when
the tests start. The tests then get that file back if it is the same byte for byte.

macOS checks a new program at its first start: about 5 s for the largest, and one program
after another for the whole Mac. So the step `first-starts` starts each new test program
once while the rest still compiles, as far as it gets, and a larch that hasn't changed
stays the same file.

The test programs run side by side, the longest first and the small ones in the
gaps. They share 20 places. The doctests start beside them at once. A
program takes about as many as it keeps processors busy: the table `NEEDS` in
`suite.rs` says how many, and one that isn't in it takes 4. Cargo says which
programs there are, and with which arguments and settings: it runs `cargo test`
with a runner that prints each start and starts nothing. The programs must be
those of the build, each once, and each must report that all its tests passed but
for those that the run leaves out.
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

### Side by side in a quick run

`make validate-quick` runs the test programs of the affected packages in the same way. Alone it
has the 16 places. Quick runs that share a turn divide them, but each has at least 8, which is
what the largest program takes. It says which programs fail, and not which pass: that
is in `target/validate/quick/tests.log`, and the output of each program is beside it until
the next run. `make quick RUN='cargo test ...'` stays plain Cargo, one program after another.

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

## Which tests run where

GitHub runs all tests for each pull request that changes more than documentation,
and after its merge. A Mac leaves out the slowest, those that take more than about
0.22 s of processor time there. A few of them stay, since they alone run much code.

`crates/larch-validate/test-sets.tsv` is the one place of these marks. A line has
the program (Cargo's package and target), the full name of the test, `github` or
`mac`, and the reason. The list is sorted. A line with `mac` changes nothing: it
says why an expensive test stays on the Mac, because of macOS itself, because it
catches a likely mistake, or because it covers much code.

- A test needs a mark when it is slow and can't be made cheap. Make it cheap
  first: give it the state in place of the steps that lead to it, or move the logic
  and its test to `larch-core`. GitHub fails an unmarked unit test of `larch-cli` above
  [5 s of processor time](rust-testing.md#heavy-unit-tests).
- What decides on merging, approvals, review evidence, credentials, and which
  processes are stopped, keeps a cheap test on the Mac.
- A test that exists only on macOS can't be left to GitHub, whose Linux wouldn't run
  it.
- Before another program gets marks, give it a test
  `each_marked_test_is_one_of_this_executable`, and name it in `the_list_is_right`
  in `sets.rs`. A new package also goes into `MARKED` in `quick.rs`, and into
  `SLOW_OF` there with the files whose change runs its slow tests.
- After a rename, change the list. `each_listed_test_is_one_of_this_executable` and
  `each_marked_test_is_one_of_this_executable` fail on GitHub too when a mark names
  no test, or an ignored one. Only a `mac` line without a test passes there, since
  Linux may not have the test. Two pull requests can pass alone and still leave such
  a mark on `main`, as any two changes can break together. Then every validation
  fails until the list is repaired.

`TESTS=all` leaves out none. On a Mac, that is for a change that needs macOS to
judge it. A program gets the full name of each test that it is to leave out, and
must then report just as many as left out. So every name was a test's, and all
others ran.

`make validate-quick` also runs the slow integration tests of `larch-cli` in a
changed file, and in one named after a changed command: a change in
`src/git_commands.rs` runs all of `tests/git.rs` and `tests/git_*.rs`. A change
in `crates/larch-adapters/src/git/` or `crates/larch-test-support/` runs all slow
tests of that package, and one in `test_data/git-answers/` those of
`larch-test-support`.

## What covers macOS

Larch ships only for macOS, and GitHub's CI, the run after a merge included, is on
Linux. So whoever changes code that behaves differently on macOS runs its tests by name on
a Mac before the merge. To run fewer, put the name of a test or a smaller module in the
place of the names after `--`:

| Change | Tests |
|---|---|
| Starting, listing and stopping processes, pipes, open files | `cargo test -p larch-adapters --lib -- process`, `cargo test -p larch-adapters --test integration -- process_identity`, `cargo test -p larch-core --lib -- process_identity` |
| Background jobs and their end | `cargo test -p larch-cli --test integration -- bgjob`, `cargo test -p larch-cli --test integration -- implement_epic_stop_jobs`, `cargo test -p larch-cli --lib -- caffeinate_wrap` |
| Locks of Git and of the launcher | `cargo test -p larch-cli --test integration -- a_stale_index_lock_is_removed_without_lsof a_second_launch_waits_for_the_lock` |
| Certificates | `cargo test -p larch-adapters --lib -- certificates` |
| Reading files again, exclusive rename | `cargo test -p larch-core --lib -- reread publish`, `cargo test -p larch-cli --lib -- a_lock_taken_forgets` |
| Installation, `scripts/larch.sh`, Bash 3.2 | `cargo test -p larch-cli --test integration -- clean_install patch_launcher session_setup` |
| Hooks and other shell scripts | the `make test-<name>` of the script, if it has one, else its tests in `crates/larch-cli/tests/clean_install.rs` |
| Anything else under `cfg(target_os = "macos")` | the tests beside it |

`make validate` on a Mac runs all of these but the tests that the list gives to GitHub. No workflow uses a Mac: the operator removed the
one that tested each merge on GitHub's Macs, since GitHub often had none for it
(#10215).

No Mac tests:

- What nobody ran there. Nothing enforces it: CI's checks are enough to merge.
- What only a test left to GitHub shows, unless somebody runs `TESTS=all`,
  as `/release` does for the files that it releases.
- The merged state, when the tested branch lacked the tip of `main`. To test it,
  run `make validate` on `main` afterwards.
- Another Mac than the developer's: an older macOS, a system without the
  developer's programs and settings, or one with System Integrity Protection off.
- The whole suite with each test in a process of its own, as `cargo nextest` runs
  it. `make validate` uses `cargo test`, where the tests of a program share a
  process. CI's `nextest` is on Linux.
- The whole suite with default features. `make validate` turns all features on.
- The coverage of the code that only a Mac compiles. GitHub measures its own on Linux.

## The receipt

A receipt is the ref `refs/larch-validated/v2-<tests>/<tree id>` on `origin`, which
points at the validated commit. `<tests>` is `mac` or `all`, as `TESTS` was. GitHub accepts, lists and deletes such refs,
and they start no workflow. It is pushed after the folder was found unchanged
and is then read back.

A tree that has a receipt of the same tests, or of all, is not checked again. Only the commits that a push
would add are still scanned for secrets, since the receipt covers the tree and
not the way to it. That scan takes a turn in the queue like any other run.

Raise `CONTRACT` in `pins.rs` when what is checked changes in a way that the
tree doesn't show. A receipt is removed once its commit is 14 days old, unless
an open pull request has that commit or its tree, or builds on it.

A receipt guards against forgetting, not against forging. See
[Workflow Trust and Mutations](security/workflow-trust-and-mutations.md).

## The check on a pull request

The workflow `receipt-check` looks for the receipt of a pull request's head and
reports eight required checks through GitHub's checks API: all but the two secret scans
and `rust-coverage`. Only a receipt of all tests counts. A branch from before #10286 pushes
a receipt without `-all`, which counts no more: update the branch and validate it
again. The job is started by hand or by
`make validate TESTS=all PR=<number>`, on `main`, with the number
of the pull request, its head and the tip of `main`. It drops a request when one
of them has changed.

No receipt can stand for `rust-coverage`, since `make validate` measures no coverage, and
one with `v1` in its name, from when it did, counts no more. That
check stays required, and only GitHub's own job gives it.

A missing receipt is reported nowhere, so the checks stay missing and nobody
starts to repair code that nothing is wrong with.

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
gives nothing until the branch is updated. That holds for a draft too, since the
checks that it gets stay when it becomes ready.

A branch need not be up to date with `main`, so checks that were given would stay
good at an unchanged head after `main` got another validation. Each push to
`main` therefore starts the job `receipt-recall` of the `CI` workflow. Where a
receipt gives the checks and `main` now asks for an update, it sets
`rust-gate` back to waiting, which blocks the merge and starts no fixer. It
leaves every other pull request alone. The job tries three times. If one is left,
it names it and fails, so the `CI` run of `main` is red, and the next push tries
again. One can be left when CI ran more than once at the head, see below. A
branch update helps too, since the new head has no checks.

Until that job is done, such a pull request can still merge. The job took 22 s
in its first run, once it had a runner. The check looks at `main` again right
before it gives the last of the eight, `rust-gate`, and right after. If its
runner dies between these two, an outdated check can stay until the next push.
The result is then the same as if it had merged just before the push. The full
run after the merge covers it, on Linux.

`.github/pull-request-checks` on `main` says who gives the eight checks: `ci`, its
own jobs, or `receipt`, this check. Only `main`'s copy counts, so no branch can
choose. While it says `ci`, the answer is only recorded in the workflow's run,
except for branches that start with `receipt-proof/`. There the check reports, for
a receipt alone; CI's own jobs give them as well while the branch has them.

GitHub gives reported checks to the oldest CI run of a head, and only those in
the newest run count. CI runs again at the same head after a
reopened pull request. Until #10070, that needs a person: delete the older run
that holds the checks (`gh run delete`), and start the check again.

### Before the switch

`.github/pull-request-checks` must not say `receipt` before all of this holds
(#10070):

- A missing, failed, cancelled or skipped receipt check blocks a merge on GitHub.
  The installed release takes the reported checks and starts no fix for a missing
  one.
- `make validate` passed three times in a row without a false failure.
- The switch can be reverted without a person and without a bypass.
- `rust-coverage` still runs on each pull request, and blocks a merge when it fails or is
  missing. The switch to receipts can't replace it.
- No job of the eight names is left on a pull request, not even skipped, since
  GitHub lets a required check that was skipped pass.
- CI can't run twice at one head, or the eight come in another way.
- What CI's jobs check and `make validate` doesn't still runs after each merge.

These can follow, since each ends in a missing check, which blocks a merge: eight
requests at once within 7,200 s, a killed worker, and a stop by the guard, after
which the installed release goes on waiting.

## The watcher that was removed

A worker once validated the heads of the developer's own open pull requests on the
Mac. It is gone, since GitHub's CI tests them too (#10056). A branch from before that still
starts its supervisor through `make validate`, `make validate-quick` or
`make validate-watch`, unless `LARCH_VALIDATE_WATCH` is `0`. The
supervisor takes its worker from `main`, where the target `validate-watch-worker`
ends it at once. Until it can fetch `main`, it tries again every 30 s.

## One at a time

All clones on the machine share one queue in `~/.cache/larch-validate/`, for
validations, quick runs and heavy runs. The lowest class goes first, and within a
class the order asked:

| Class | Asked with | For whom |
|---|---|---|
| 1 | `make validate REPAIR=1` | The repair of a red `main`, and nothing else. |
| 2 | `make heavy CLEAN=1 ...` | A clean-up, which is stopped after about 60 s. See [Heavy runs](heavy-runs.md). |
| 3 | `make validate ASAP=1` | Only what the operator asks to have early: every validation of an `/implement --asap` or `/implement-epic --asap` run, and nothing else on an agent's own judgment. |
| 4 | `make validate-quick`, `make quick RUN=...` | Every quick run that has something to compile, and [smaller commands](heavy-runs.md#smaller-commands-that-compile-or-test). |
| 5 | `make validate` | Every other validation. |
| 6 | `make heavy ...`, `make validate ARGS=--measure` | Heavy runs and measurements. |

- `REPAIR=1` and `ASAP=1` also go with `make validate-quick`.
- Up to 4 quick runs share a turn. Nothing else runs beside them. Four at once took
  about 190 s, and one after the other 312 s.
- `REPAIR=1` wins over `ASAP=1`. Mark nothing as urgent on your own judgment: once
  everything is, the classes are worth nothing.
- What has begun is never broken off for a more urgent request.
- A quick run is stopped 15 minutes after its turn began, and a validation once its checks
  have run for 15 minutes, with all that it started. So a test that hangs doesn't stop
  everybody. The run fails, and names what still ran. The time in which the Mac sleeps
  doesn't count. The longest sound run took 4 minutes, but one with a small `--threads`
  can need more than 15.
- After 10 minutes of waiting a validation counts as class 4, and after 30 minutes
  a heavy run or measurement does. So no quick run or validation that is asked later
  goes before it. Classes 1 to 3 still can.
- While a validation waits, no heavy run or measurement follows directly on another
  one, however long it has waited: the first validation goes before it. Clean-ups and
  quick runs between the two don't count. The rule is new, so a request of an older
  larch-validate can still go by the old order.
- `make validate-wait` says the class of the request and of all that stand before it.
- A request of a larch-validate from before the classes is passed by nobody, and
  passes nobody. So never do two run at once.
- The quick run of a clone from before quick runs had turns knows no queue. It runs
  beside whatever has begun, and slows it. Merge `main` into such a branch.
- A clone that has the classes but no turns for quick runs takes one for a
  validation.

`make validate-quick` ends only when its run has ended, and the wait for its turn can
take many minutes. An agent runs it as a background job, never in the foreground with a
limit of a few minutes: the limit would end it while it waits, and its place would be
lost. In `/implement-epic` it is a check that runs as a job. Its linters run while it waits, and a
failed one ends it, so that it leaves the queue. It says `waiting for its turn as a
quick run, 2 before it: ...` when that changes and once a minute, and `its turn has
come after 95 s` before it compiles. When
the command is ended or killed, its worker stops what it started and leaves the queue
within seconds. A run with nothing to compile takes no place.

Equal requests are joined: the same commit, remote, contract, tests and number of
threads. While it waits, the joined one gets the more urgent class of the two.

A clone can go on to a later commit while its request waits. The next `make
validate` puts that commit in the place of the earlier one, with the more urgent
class of the two, and `make validate-wait` says so at once. This is done for the same clone and branch, until
the turn comes, unless somebody else asked for the earlier commit too. A
measurement and a commit on no branch keep their place for themselves.

A worker holds a file lock for
its whole life, so a dead one is noticed without trusting a pid, and the next
worker stops the programs that it left. That also holds for one that wrote its
result but could not stop its programs: the next begins once that worker is dead
and they are stopped. A git or gh call that takes over 5
minutes is stopped with what it started and fails the request, so it can't hold
the queue.

Each request keeps its progress and logs in a directory of its own. The last 20
to end are kept, however many wait. Those of quick runs go first: their logs are in
the clone, in `target/validate/quick`.

## Protecting the Mac

When `fseventsd` passes 1 GB, the validation stops its own programs, gives no
receipt and lets nobody else start. It tries again once the memory has fallen
below 75% of that, at most three times, and waits 45 minutes at most in all. It
gives up earlier when no time for a run is left within 7,200 s of the first
request, which is how long installed larch versions wait for CI. Then every
waiting request ends as a problem of the machine.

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
`~/.cache/larch-validate/fseventsd.log` keeps the lines of all runs.
