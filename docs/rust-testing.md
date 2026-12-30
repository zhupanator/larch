# Rust Testing

Rust tests must be deterministic, offline by default, and safe under Cargo's
parallel test runner. Use `larch-test-support` from integration tests and from
crate-local tests where the dependency graph permits it.

## Shared fixtures

- `TestWorkspace` owns a temporary root. It rejects absolute paths and dot
  segments, rejects symlink traversal, creates parents, and removes the root
  on drop.
- `write_program` installs a fake program: a hard link to one shared script, with
  the program's own text beside it, in `<path>.text`. A shell harness sources
  `crates/larch-test-support/isolation/write-program.sh` for the same. A test
  whose subject is an updated executable calls `replace_program`.
- `install_script` installs a script with its own text in the file, for one that a
  test compares or that Git keeps. It is a hard link to one read-only file for
  each text, so keep the test's own paths out of the text and let the script find
  them by its `$0`. Never write or `chmod` through the link. Begin it with
  `#!/bin/bash`: on macOS `/bin/sh` starts a second shell, which takes longer.
- `link_program` installs a program that Cargo built, `larch` above all, as a
  symbolic link. No test copies one, unless a regular file is its subject:
  macOS checks each new or changed executable file when it first runs, which
  takes seconds for `larch`, also after a hard link to it is made.
- `TestEnvironment` builds a complete child environment without changing the
  test process. Call `env_clear` before applying its iterator to a command.
- `TestClock` implements the core wall, monotonic, and async clock ports.
  Sleeps advance injected time without waiting.
- `FakeProcessHost` is a process table with a clock of its own, which sleeps and
  slow probes move. `bgjob wait` takes its limits and pauses from the host, so a
  test reaches the end of a wait at once. `bindings::set_test_host` gives a host
  to `implement-epic wait` on the test's thread.
- `ENV_TEST_PATIENCE_S` shortens, for one command of a debug build, how long
  `bgjob` and a session's cleanup look again at a job they can't verify. A test
  sets it when its subject is what the command says once it gives up.
- `programs::set_test_watchdog` lets a program that `implement-epic` or
  `audit-epic-run` starts with one given time limit run out of it after a
  moment. `Reply::overruns` does the same for a program answered in the test's
  process.
- A test waits for an event, not for a time: `until_another_waits` holds a
  review call until another one waits for it. A test that still spends a second
  or more on the machine's clock says why, at the wait.
- `run_to_limit` lets a call's time limit pass once a fake is up, and
  `run_past_limit` does so for a call that itself needs time before that.
  `run_without_time` shows that a call ends without waiting for a time of its
  runtime. `run_with_time_while` lets time pass only where a call must wait, so
  that its other limits can't pass. How busy the machine is changes nothing in such a test. A limit in
  real time only ends a test that hangs.
- `programs::set_test_programs` gives a runner to all commands of larch on the
  test's thread, `git` included. `AnsweringRunner` is one that starts nothing: a
  test matches each whole command line and gives its output. A command without an
  answer fails the test with its line. A thread that starts programs runs a
  `programs::handed_on`, and `programs::joined` takes its panic on to the test.
- `commands::answering` does the same for the few programs that larch starts without
  its runner, such as the operator's editor: its closure gets the command and gives
  what the program prints. Outside tests, `commands::output` and `commands::status`
  are those of the command itself.
- `locks::stand_ins::StandIn` is a live process that only tests have, for a lock, a
  ticket or an account in use. Its number is above any of the machine's, and
  `gone_pid` is one that has ended.
- `FakeProcessRunner` records typed requests and returns queued outcomes.
  `ProcessOutputBuilder` creates byte-exact success and failure results.
- `VendorProcessHarness` links the Cargo-built fake `claude`, `codex`, and
  `cursor` binaries into a private complete `PATH`. `VendorScript` replays ordered
  stdout and stderr chunks, bounded inter-chunk delays, an exit code, or a
  never-exit process. A never-exit script may spawn a chain of at most two
  descendants in separate process groups and record their PIDs so timeout tests
  can prove the complete process tree stopped. Recorded contracts load through
  `VendorContractFixture`.
- `HttpResponseBuilder` creates in-memory responses and rejects invalid status
  codes, header names, and header line injection.
- `GitRepository::builder` creates an owned repository through installed Git.
  `GitFixture` names the shared unborn, detached, refs, changes, conflict,
  non-UTF-8 path, special-file, attributes and filters, sparse-checkout,
  submodule, linked-worktree, hooks and signing, remotes, and corruption states.
  Select `GitObjectFormat::Sha1` or `GitObjectFormat::Sha256`. Match
  `GitFixtureError::Skip` and print its `FixtureCapability` and reason when the
  host lacks a feature. Never turn a capability skip into an unreported early
  return.
- `RunLogTree::builder` creates isolated run-log staging, cache, pending, and
  object-store doubles. `RunLogFixture` names the historical and durability
  corpora used by reporting parity tests.
- `DesignSession::builder` creates isolated design sessions with env files,
  plan wire, clarify/pause bodies, and design run-log staging.
  `DesignFixture` names absent, partial, conflicting, and committed states for
  the #7680 design migration.

Never call `set_current_dir`, `set_var`, or `remove_var` in a test. Do not use a
shared fixed path, port, clock, response queue, or mutable static. Give each
test its own fixture and let Cargo run it in parallel. Cursor config isolation
uses `CursorConfigContext`, which returns a private directory and a
`ChildEnvironment::CursorConfigDir` override for the child request; it must not
mutate `CURSOR_CONFIG_DIR` in the test process.

## Git oracle and semantic snapshots

Git fixtures may invoke installed Git as a test oracle. `GitRepository` finds
the executable once, then clears the child environment and supplies an owned
home, temp directory, config, identity, dates, locale, and path. The path
contains the installed Git directory, the fixture helper directory, and only
the discovered system directories required by Git's shell helpers:
`basename`, `sed`, and `uname`. This keeps Homebrew and `/usr/local` Git
portable without inheriting the full ambient path. Commands set only the child
working directory. Fixture code must not change the test process environment
or working directory. Product crates must still use the closed Git interfaces
described in `ARCHITECTURE.md`; the fixture API does not authorize a production
arbitrary-argument Git runner.

Repository read differential tests exercise the public `RepositoryRead` port
through `GixRepository`. Compare typed IDs, ref targets, config provenance,
URLs, worktree records, and error classes with parsed Git oracle results. Path
comparisons may normalize filesystem aliases such as macOS `/var` and
`/private/var`, but the adapter result must retain its original path bytes.
For status and change sets, compare staged, unstaged, untracked, ignored, and
unmerged paths plus change kinds, modes, IDs, conflict stages, and flags. Cover
pathspec and case configuration, filters and CRLF, sparse indexes, submodules,
non-UTF-8 paths, symlinks, executable bits, and configured rewrite behavior.
An unsupported semantic must return its typed error instead of dropping data.

Use `SemanticSnapshot::capture` after each implementation runs against its own
equivalent repository. Supply the operation's public result through
`ExecutionSnapshot`. Compare the typed snapshots first. Use
`SemanticSnapshot::render` only for a checked-in review artifact. The
`larch-git-snapshot-v1` format captures:

- exit class and bounded public stdout and stderr;
- object IDs and types, refs, reflogs, index stages and modes, index flags,
  and byte-preserving untracked and ignored paths;
- worktree bytes, modes, symlinks, linked-worktree records, operation-state
  files, relevant config, and hook or helper transcripts;
- an independent `git fsck --full --no-dangling` result.

Each byte field stores at most 1 MiB plus its full length, truncation state,
and deterministic checksum. Each filesystem section stores at most 4,096
entries and records section truncation. Rendered paths and bytes use lowercase
hex. Capture replaces the owned temporary root with `<ROOT>` and redacts
credential-bearing config and URL user information. Do not add normalization
for object IDs, modes, paths, repository state, or other semantic values.

Snapshot reviews must explain every changed semantic field. Update a checked-in
render only after both implementations produce the intended state. Test
success, injected failure, interruption, and corruption separately. A failed
Git probe remains snapshot data so corrupt repositories stay comparable.

Normal Git tests remain offline. Use local repositories for remotes and
submodules. Use fixture scripts for hooks, filters, credential helpers,
askpass, signing programs, and other child tools. Store their bounded
transcripts under `GitRepository::transcript_root`; never use live credentials
or a remote URL that can resolve to a service. Run the named fixture matrix on
macOS and Linux. Capability skips must name the missing feature and host error
in test output.

The final ownership gate runs in the same cross-platform Rust lane. Focused
coverage is `cargo test --locked --package larch-lint --test integration git_ownership::`.
It injects direct process creation, arbitrary Git arguments, `gix` bypasses,
duplicate owners, a new CLI exception, non-atomic command state, and inventory
drift. The adapter and CLI suites supply the SHA-1/SHA-256, case, path, filter,
hook, credential, worktree, interruption, recovery, and `git fsck` fixtures.

## Prepared git repositories

A test that needs a git repository copies a prepared one, so it starts no `git`
to build it (#10056). `test_data/git/<scenario>/` holds `repository.tar` and
`manifest.txt`, which lists the refs, commits, files with their modes, index,
status and settings of each repository in the archive. Review a change of an
archive by its manifest.

- `GitRepository::stored(StoredGit::<scenario>)` gives a test its own copy of the
  part `repo`, and `StoredGit::unpack` of any other part.
  `GitRepository::builder(GitFixture::Refs)` uses a stored repository too, for
  SHA-1 and for SHA-256.
- An archive holds only files and folders. Unpacking refuses a path that leaves
  the folder, and never links a file or writes over one. `@WORKSPACE@` in a
  stored file becomes the folder of the test.
  On macOS a process writes each part once and copies it by one `clonefile`, where
  the volume can and the folder isn't there yet. The files then have the dates of
  the first copy; only those with `@WORKSPACE@` are written for each test.
- `make store-git` writes every archive with the installed `git`, and
  `make check-stored-git` compares them with new ones. CI runs the check in
  the first of the `rust-full-other-shards`, for pull requests in full mode and
  after each merge. No test runs either.
- `test_data/git/changes/` also holds `answers.txt`: what `git` answered about
  its commits, merge bases, merges and conflicts when it was stored. A test of
  code that asks whether two heads make the same change takes these answers. One
  test compares larch's own reading of the repository with them, and
  `make check-stored-git` compares them with the installed `git`.
- Two runs give the same bytes, with another version of `git` too: the settings
  of a config are sorted, names and dates are fixed, objects are stored
  without compression, and the index holds no dates or inodes, as after
  `git read-tree`. Logs, hooks, locks and settings for the host's file system are
  left out.

To add a scenario, add it to `StoredGit` and its commands to `generate` in
`crates/larch-test-support/src/stored_git.rs`, create its two files empty, since
the build includes them, and run `make store-git`.

`real_trees` in `crates/larch-cli/src/implement_epic_commands/tests/` holds the
tests that prove with recorded answers of `git` that larch recognizes the same
change after a merge or a rebase. `tests/checks_same.rs` has the installed one
fetch and replay. A new
behavior of the comparison gets a case in `stored_git/changes.rs` and one such
test; a new caller of it gets the recorded answers.

### Repositories built in process

`larch_test_support::git(directory, arguments)` carries out a `git` command in the
test's process through libgit2, so a unit test builds its repositories without a
program (#10145). It takes the arguments of the command line and panics when the
command fails; `git_try` returns a `Result`. Commands that read return what `git`
prints; the others return nothing of what `git` tells a person. It writes real
repositories, which larch and the installed `git` read.

- It is for the simple commands of a setup, and no second `git`. A test whose
  subject is what `git` does runs the real one, as an integration test.
- It carries out a closed list of forms, and panics on any other: `init`, `config`
  to set, add or unset a value, `add`, `commit`, `checkout`, `branch`, `tag`, `reset`, `merge`,
  `clone`, `fetch`, `push`, `remote`, `update-ref`, `symbolic-ref` to
  set one, `update-index`, `rev-parse`, `ls-files`, `status --porcelain`, and
  `worktree` to add, list and remove a detached one, each with the switches that its code in
  `crates/larch-test-support/src/in_process_git/` names.
- A new form needs a contract in `crates/larch-test-support/tests/in_process_git.rs`,
  which runs it with the installed `git` (2.38 or later) too and compares refs,
  ids, index, settings, the log of `HEAD` and files. The names and dates in that
  log aren't those of `git`.
- Every commit has one identity, unless the repository's settings or `-c` name
  another, and one date, so the same commands give the same ids each time.
  `commit_now` commits as of now, for a test of how old a commit is.
- It refuses a command under a setting of the repository that it doesn't know, and
  under attributes, except `* text=auto eol=lf` where nothing has a carriage return.
- Conflicts, hooks, filters, signing, locks, SHA-256, partial and
  shallow clones and networks stay with the real `git` in an integration test, or
  with a stored repository. `merge_conflicts` only tells whether two commits
  conflict. A test that needs a merge that somebody resolved runs
  `merge -s ours --no-commit <commit>`, writes the files and commits them.
- `init` and `clone` leave out the samples of `git`: hooks, a description and an
  empty `info/exclude`.

`index_info` puts entries into the index as `git update-index --index-info` does.
`GitRepository::in_process(fixture)` gives a `GitFixture` that every later command
of the test changes in process too; `GitRepository::builder` gives one for the
installed `git`.

A unit test also answers the `git` calls of larch itself. `AskedCommand::git`
carries out what a command would have changed. An answer is for one whole command
line, or hands the line that larch gave to the in-process `git`, so that a wrong
command has its wrong effect. What such an answer relies on in `git` is held by a
test of the installed one, in the `*_git.rs` files of `crates/larch-cli/tests/`:
`recorded_git.rs` has it give the answers that only print.

`prepared(key, build)` builds a setup once in a process and gives each test a
private copy, on macOS as one `clonefile` of the whole folder. Give the key all
that `build` uses: two setups with one key are one setup. In a copy, addresses in
the repositories' settings and logs lead into the copy, its index knows its files,
and all objects are in one pack. Return ids from `build`, never paths. A file outside the repositories' own that names the
folder is refused. Don't prepare what a test asks of loose objects or of the dates
of a repository's files, since a copy has others.

An integration test builds its setup with the in-process `git` too: under nextest
each test is a process, so `prepared` saves no start of a program there. A step
that the in-process `git` doesn't have goes to `installed_git(directory,
arguments)`, which reads no settings but the repository's. Write what names the test's own folder,
such as an environment file, after `prepared` returned, and install a program there
with `write_program`.

`RunFolder` is a folder of a test in place of `tempfile::TempDir`. On a managed Mac
each deleted file costs as much as a new one, up to a millisecond, so dropping it
deletes nothing. `run-test.sh --clean` and the first process of the next run remove
the folders of all ended processes, killed ones too, without anybody waiting for
it. They are in `larch-test-runs-<uid>` of the temporary folder, outside the
checkout. A test whose subject is deletion deletes its own.

### larch's own git calls in a unit test

`RecordedGit::new(group)` is an `ExternalProcessRunner` that starts nothing (#10148).
A test of `/implement-epic` gives it to its thread with
`set_test_programs(Arc::new(RecordedGit::new(GROUP)))`, and larch's `git` commands
then run in process:

- What only moves commits, refs and files (`clone`, `fetch`, `checkout`, `add`,
  `commit`, `push`, `config`, `ls-remote`, `diff --name-only`) is carried out like
  `git(…)`. The forms that larch alone uses are in `in_process_git/larchs.rs`, with
  contracts like the others.
- What larch judges by (`merge`, `merge-tree`, `merge-file`, `range-diff` and `diff`
  of two files, commits or trees) is answered with what the installed `git` gave:
  `test_data/git-answers/<group>.json` holds each command with the ids of all that
  `git` reads for it, its exit code and its output. After a merge, the whole index,
  the files with conflicts, `MERGE_HEAD`, `MERGE_MSG`, the tree and the parents must
  be the recorded ones.
- Any other program, form or command without an answer panics and names what was
  asked.

`recorded_merge(group, directory, arguments)` makes a merge that conflicts as a setup,
under the same comparison.

`crates/larch-test-support/tests/recorded_git.rs` makes the recorded commits again and
asks the installed `git` each question again, so an answer that `git` no longer gives
fails there. To record new answers, alternate these two until the first asks nothing
new, since a test stops at its first question without an answer:

```bash
export LARCH_UPDATE_RECORDED_GOLDENS=1
cargo test -p larch-cli --lib implement_epic_commands::tests::rows::
cargo test -p larch-test-support --test recorded_git
```

The first keeps its questions in `target/git-questions/`, and the second answers them
and writes the files. Review an answer like any expected value: it says what `git`
does, not what larch should do with it.

### Stored answers of git in a whole run

The `whole_run` tests of `/implement-epic` give each verb's thread a process
runner (`programs.rs`) that answers Codex and Claude in the test's process and
`git` through `whole_run/recorded.rs`. No scenario starts `git`. The patched copy
that scenario j builds has the fixture of `larch patch`, whose worktrees are made
in process:

- `test_data/git/whole-run.txt` holds what the installed `git` said and wrote
  for each request (#10146). The key of a request is its arguments, the
  repositories, or the part of them that the command reads (`read_by`), and the
  objects that git finds in them. Paths of the run are tokens there, and commits
  have a fixed date.
- A request without a stored answer fails the test with the `git` command. If a
  scenario or larch asks something new on purpose, run
  `make store-whole-run-git`. It runs the scenarios with the installed `git` and
  writes the file.
- `make check-whole-run-git` runs them so too, and compares: an answer that
  differs, is missing or is no longer asked for fails, and so do two answers to
  one request. CI collects the answers in the three parts of
  `rust-full-whole-run-git` and compares them all in `rust-coverage`, for pull
  requests and after each merge, and in `rust-partial`. How
  git packs and compresses objects depends on its version, so objects are
  compared by their names and contents.
- The lines are sorted by their keys. After a merge conflict in the file, keep
  the lines of both sides, and then store the answers anew.
- The tests' own reads of commits go through `GixRepository`.

## Run-log fixtures and reporting parity

`larch-test-support` owns offline run-log corpora for the #7683 reporting
migration. `RunLogTree::builder` creates an isolated temporary root with
staging (`larch-logs/<skill>/<run-id>/`), cache, pending-publication, and a
local object-store double. Named `RunLogFixture` values cover absent, partial,
corrupt, checkpoint, interrupted, committed, archive-pending, batch-corpus,
token/timing/progress, credential-bearing transcript, and historical shapes
the tolerant reader still accepts: manifest v1, lifecycle schema v1, and the
legacy panel-prompt-sizes TSV header.

`RunLogSnapshot::capture` builds one bounded semantic snapshot of a run-log
tree: relative paths, modes, byte content or digests, ordering, durability
markers, and the supplied `ExecutionSnapshot`. Capture replaces the temporary
root with `<ROOT>` and redacts credential-bearing lines and URL userinfo.
`ReportSnapshot::capture` records exact machine fields from JSON reports plus
normalized prose from final-summary, final-report, and run-statistics files,
including RFC3339 timestamp substitution.

Use `ReportingParityOracle` to compare two run-log or report snapshots and
report only differing channels. Prefer typed snapshot equality in tests; use
`render` only for checked-in review artifacts (`larch-run-log-snapshot-v1`,
`larch-report-snapshot-v1`). Snapshot reviews must explain every changed
semantic field. Test success, injected failure, interruption, and corruption
separately so those states stay distinguishable.

Token extraction has a second, narrower oracle. `crates/larch-core/tests/
fixtures/token_scan/` holds ledger and transcript inputs beside the recorded
output of the retired owner over exactly those inputs, and
`tests/token_scan.rs` asserts full JSON equality against them. Treat those
records as reviewed contract fixtures: an intentional contract change updates
the inputs and expected reports together. Scanning stays streaming: the scan
reads one run at a time and both ledgers and transcripts line by line, so peak
memory is bounded by the largest single run and not by corpus size, as
`larch_core::report`'s token-scan module documents.

Token pricing uses the same differential shape. `crates/larch-core/tests/
fixtures/token_cost/` holds two recorded case files: `argv-cases.json` pairs
pricing flags and a rate environment with the reviewed `KEY=value` block
and cost line, and `record-cases.json` pairs a raw token report with the flags
`token_cost_argv` derived from it, the resulting block, and the `price_run` cost
fields. `tests/token_cost.rs` asserts string and value equality against both,
including the blended fallback a negative bucket forces. Every case stores its
own inputs. Update both files together for an intentional pricing-contract
change, and review every changed number. `flags.json` records the closed
count-flag set so the Rust grammar cannot drift wider or narrower.

`LocalObjectStore` is a filesystem double for the documented object-store
operations (`preflight_prefix`, `list`, `upload_create`, `metadata`,
`download`). It stays offline, rejects unsafe keys, and never contacts a
network endpoint. Fixture code must not call `set_current_dir`, `set_var`, or
`remove_var`.

## Issue fixtures and parity

`larch-test-support` owns the offline issue-domain fixtures for #7682.
`IssueGraph::builder` creates an owned graph under a private temporary root;
the named `Absent`, `Partial`, `Conflicting`, and `Committed` cases cover
plain and wire-bearing bodies, comments, labels, sub-issue trees, blocked-by
edges, OOS manifests, tracking records, and epic proposals.

`IssueGraphSnapshot::capture` records bounded, stable issue semantics:
numbers, titles, bodies, states, labels, comments, and both edge sets. It
redacts credentials and replaces owned roots and repository slugs with stable
markers. `IssueStdoutSnapshot::capture` preserves ordered `KEY=value` fields
while separately normalizing prose; both channels receive the same identity
normalization and credential redaction. Use `IssueParityOracle` to compare
either kind of snapshot and report only changed channels. Test absent, partial,
conflicting, committed, failure, and interruption shapes independently. Review
every changed semantic field before accepting a parity result.

`IssueServiceStub` replays a bounded queue of recorded HTTP exchanges on an
ephemeral loopback listener. It supports exact-route pagination, 429
rate-limit responses, 409 conflicts, interrupted connections, and mixed batch
outcomes while recording redacted requests. It is an offline adapter fixture,
not a production GitHub client or a permission to make network calls. Always
finish the stub so unconsumed exchanges fail the test.

`larch-core` reaches these fixtures through a dev-dependency on
`larch-test-support`, which itself depends on `larch-core`. Cargo permits that
cycle because it exists only in the dev graph, and no release build links the
fixture crate. Add issue-domain golden bytes to the graph fixtures rather than
re-declaring wire bodies in each crate's tests.

## Design fixtures and parity

`larch-test-support` owns the offline design-domain fixtures for #7680.
`DesignSession::builder` creates an owned session under a private temporary
root. Named `DesignFixture` values cover absent, partial, conflicting, and
committed shapes with PID-keyed `current-design-env-$PPID.sh` files, step result
envs, issue bodies carrying plan blocks, named blocks, clarify threads, and
pause pointers per `docs/issue-anchored-plan.md`, plan-grammar documents, and
design run-log staging trees under `larch-logs/design/<run-id>/`.

`DesignSessionSnapshot::capture` records bounded, stable session semantics:
state, ppid, issue number, repository slug, run id, and redacted file entries.
It replaces owned roots, design tmpdirs, repository slugs, run ids, and issue
numbers with stable markers, and redacts credential-bearing lines and GitHub
tokens. `DesignStdoutSnapshot::capture` preserves ordered `KEY=value` fields
while separately normalizing prose. Use `DesignParityOracle` to compare either
kind of snapshot and report only changed channels. Review every changed
semantic field before accepting a parity result.

`DesignGithubScenario` builds recorded `IssueServiceExchange` queues for the
design clarify round-trip, pause save/load path, and label mutation-conflict
retry. It starts the existing loopback `IssueServiceStub`; it is not a second
GitHub client and never contacts a non-loopback address. Always finish the stub
so unconsumed exchanges fail the test. Fixture code must not call
`set_current_dir`, `set_var`, or `remove_var`.

`larch_core::design` owns the plan-grammar and plan-quality analysis core
ported in #8575: heading and trailer parsing, M1/M2 validation with injected
tracked paths, optional metadata, size-trigger assessment, and plan-command
extraction. Golden parity for command extraction reuses
`fixtures/plan-commands/parse-plan-commands`. Later command leaves
register CLI verbs; this core stays network-free and filesystem-bounded.

`larch_core::debate` owns the debate protocol vocabulary ported in #8597:
wire constants and enums, lexical validators, slot-ledger row grammar with
exact rejection-reason tokens, concession citation classification, and reason
normalization plus fingerprints. Leaf #8598 adds the state half: round-state
assembly, point resolution, stalemate detection, adjudication records, and the
proposal transition machine. Inline tests cover the executable-contract cases,
including the transition and stalemate rejection tokens, and pin golden
fingerprint fixtures for byte parity. `larch_core::debate` is the sole owner.
This core is network-free and
filesystem-free.

Leaf #8599 ports the state store. `larch_core::debate::state` owns canonical
JSON, strict duplicate-rejecting parsing, payload fingerprints, schema
versioning, every encode and decode codec, and the pure `decode_state` and
`encode_state` pair with an exit-code-bearing `StateError`. The effectful
`load_state`, `write_state`, and the `O_NOFOLLOW` flock live in
`larch_cli::debate_state`, reusing the `larch-adapters` trusted-root
confinement and the `analysis_state` lock precedent. Integration tests in
`crates/larch-cli/tests/debate_state.rs` load recorded legacy state fixtures
under `crates/larch-cli/tests/fixtures/debate_state/` (`state-v2.json`,
`state-v2-active.json`, and `state-v1.json`), assert a byte-identical schema-2
round trip and the schema-1 migration to the current schema, and cover the lock
refusing a non-regular or symlinked path plus the stale-fingerprint exit code.
Run `cargo test -p larch-core debate` and `cargo test -p larch-cli
debate_state`.

## Test boundaries

- Unit tests live in a crate-local `#[cfg(test)]` module. They cover private
  logic through injected ports. Use an owned workspace if filesystem state is
  part of the behavior; never use the ambient working directory.
- Integration tests live directly under a crate's `tests/` directory. They
  cover the public crate boundary and may use owned filesystem fixtures.
- `larch-cli`, `larch-lint`, `larch-core`, and `larch-adapters` each expose one
  Cargo integration target named `integration`. Their `tests/main.rs` roots use
  `automod` to compile every other top-level Rust file as a module. Add new test
  modules beside the existing files. Run a whole module with
  `cargo test --locked --package <package> --test integration <module>::`.
  Cargo matches any part of a test's name, so a module whose name ends the same
  way runs too.
- Golden tests compare complete user-facing or wire-format bytes under
  `fixtures/`. Update goldens only for an intentional, reviewed contract
  change. Keep the update switch opt-in and disabled in CI. The runner of
  [the environment of a test](#the-environment-of-a-test) passes on only the
  switches it lists. `LARCH_WRITE_V2_BRIEFS=1 cargo test -p larch-cli --lib
  brief` writes the filled briefs of `/implement-epic` again.
- Property tests cover parsers, codecs, path rules, and other broad input
  spaces. Fix the generator seed in failure output and keep shrinking enabled.
  A property test complements named boundary examples; it does not replace
  them.
- Live-smoke tests exercise a real remote service or vendor executable. Mark
  them ignored by default, require an explicit opt-in, and never run them in
  normal pull-request CI.

Normal unit, integration, golden, property, and coverage runs cannot access an
external network. Use injected HTTP responses. A transport adapter test may
bind an ephemeral loopback port when it must exercise socket framing; it cannot
resolve DNS or contact a non-loopback address.

Do not depend on an installed executable unless the test covers an approved
executable compatibility boundary. The process adapter may invoke Git.
`VendorProcessHarness` may invoke its Cargo-built fake vendors. Everything else
uses `FakeProcessRunner`. The tests of who judges GitHub's certificates
(`crates/larch-adapters/src/github/certificates/tests.rs`) also call `openssl`, for
an authority that is new for each run: the LibreSSL of macOS or a current OpenSSL. Real Claude, Codex, Cursor, service credentials, and
remote endpoints belong only in explicit live-smoke runs.
Tests that need vendor process timing use `VendorProcessHarness` with
`TokioProcessRunner`. Never append the ambient `PATH`; a missing fake must fail
with `ProcessErrorKind::Spawn` even when a real vendor executable is installed.

### Programs in unit tests

A unit test of `larch-cli` starts no program. It answers larch's calls through
`set_test_programs` (`crates/larch-cli/src/programs.rs`). Where what a program
does is the subject, write an integration test.

`crates/larch-unit-test-starts` holds that. It counts each start in the unit test
executable, by larch's own runner, by `std::process::Command` or by anything else in it
that calls the system's functions. It stops no start, but the whole run ends
with status 101 when a program was started that isn't allowed, and says which:

```text
larch-unit-test-starts: <test or thread> started git, which isn't on its list
```

`starts.tsv` there lists the exceptions: the test, its mode, the program, the
number of starts and the reason. `self` is the test executable. The list is a debt
that only shrinks. The number is exact, so the run also fails when a listed test
starts fewer: lower the number, or remove the line and the allowance. `0-1` is for a
number that the test can't fix, with that as its reason. A test fails too when the list
names one that isn't there. A listed test begins with

```rust
let _starts = larch_unit_test_starts::starting_programs();
```

and may start its programs until that value is dropped, also from threads it
makes afterwards. No other test that runs at the same time shares it, and neither does
a thread that was there before. What a thread of the test starts later isn't
allowed. A value that is forgotten or put away ends with the test's thread, and
fails the run. A test that starts programs only at times names that mode, as in
`starting_programs_when("<mode>")`; `-` in the list means no mode. A test that
runs itself again has the mode `child` there, by
`starting_programs_here_or_in_child`. Before you add a line, try to answer the
program.

The guard is C, as the recorder of [the count](test-program-starts.md) is, since it
stands in for functions of the C library, and larch forbids `unsafe` Rust. It is a
dev-dependency, and tests hold that no release has it
(`crates/larch-test-support/tests/dependencies.rs`,
`crates/larch-cli/tests/unit_test_starts.rs`).

It protects from accidents, not from intent. It doesn't see:

- what an allowed program starts itself;
- a start inside another shared library, such as `system()` or `popen()` of the
  C library;
- `git` in a run with `LARCH_COLLECT_GIT`, whose purpose is to ask the installed one
  ([the stored answers](#stored-answers-of-git-in-a-whole-run)): there it is let
  through, and nothing else is;
- a start that a thread left behind makes once the process has begun to end;
- the unit tests of other crates;
- which test asked, where a thread serves several tests, as in a runtime that they
  share: it has the allowance of the test that made it. While that test runs, a start
  that another test asks of this thread counts for it, and passes if it is listed;
- the program of `fexecve`, and of `execveat` without a name, on Linux: the line says
  `a file that is open`;
- an `exec` that fails more than a second after its call, while nobody waits for it
  any more: it counts as a start;
- the `/bin/cp` that `larch-test-support` starts on Linux to write the scripts of
  tests, whichever test comes first. It gets a name of its own as argument zero,
  and any other `cp` counts. Linux runs no file that is open for writing, and
  the forked child of another thread can hold one open that the test wrote itself;
- the full name of a test that isn't on the list, when many tests share a
  process: Linux keeps 15 bytes of a thread's name and macOS 63. The program's
  name is whole otherwise. Run the tests with `cargo nextest`, or one alone, for the
  test's name.

`larch lint rule subprocess-via-runner` covers the source of every crate: each
start there needs the runner or a reason on its line. Outside tests it also has to
withhold the caller's credentials, by `without_credentials` in larch-cli. A file that
reads the whole environment has to be listed in the rule. It also refuses the names
of threads that the guard takes for its orders. It doesn't see a start that a
dependency makes, one hidden in a macro's own syntax, or `exec()` in a file that names
neither `CommandExt` nor `MetadataCommand`. In a file that names both, each
`.exec()` counts as `CommandExt`'s, which no test may call; write
`MetadataCommand::exec(&command)` for the other one.
[The count of starts](test-program-starts.md) sees integration tests too.

### Heavy unit tests

A unit test of `larch-cli` runs on every Mac unless `crates/larch-validate/test-sets.tsv`
leaves it to GitHub. On a Mac, calls that name a file queue up over all processes, so a
test that makes thousands of them delays all others. In a full run each shard counts
these calls in every unit test (`crates/larch-unit-test-starts/src/files.c`), and
`heavy-tests`, which it compiles itself, compares the counts with the marks. A partial
run of a pull request counts nothing: there the run after the merge judges. A test without a line there

- fails the shard above 6,000 opens or 3,000 changes, if it is above them again when the
  shard runs it a second time, alone. Changes are the calls that ask to create, rename,
  link or remove a file or folder, also those that fail.
- is named in a warning above 4,000 opens, 2,000 changes or 2.2 s of processor time.

Give such a test the state that it needs in place of the steps that lead there, or
test the logic in `larch-core`. A test that has to be heavy gets [a line](validate.md#which-tests-run-where):
`github`, or `mac` with the reason why it stays on the Mac.

The marks themselves follow the processor time on a Mac, not these counts. The counts don't
see:

- a test that computes for long and opens little, except by the warning;
- calls that `rustix` makes on Linux, which don't go through the C library;
- calls and processor time of other programs, and of a test that runs itself again without its environment.

### Time of a test that goes through the launcher

`/usr/bin/time` misses a part of the time of a test that goes through
`scripts/larch.sh`. macOS forgets the processor time of a process's finished children
when it goes on as another program with `exec`, which the script does at its end: 15 to
30 ms a start, and about 100 ms where it checks the installation of a run. To see it,
put `times >> <file>` before `exec "$candidate"` in `run_binary` of your own checkout,
for the measurement alone, and add every second line of the file, the children's. Add no
other time: `time` sees the rest of the script and the larch that follows it. On
2026-12-29 `time` reported 133 s of processor time for the integration tests and missed
another 12 s, 5 s of them in `implement_epic_installation`. None of the 167 unmarked
tests in the files that lose time needed a mark because of it.

### One process for many tests

`make rust-test` runs every test of the workspace with plain `cargo test`: one
process for each test program, eight tests at a time (`RUST_TEST_THREADS=<n>`
changes that). Pull request CI still runs them with `cargo nextest`, one process
for each test, so a test must pass both ways.

Tests that share a process never change its environment, working directory or
signal handling, and never write to its home. A test that needs one of these to
be its own starts `larch` or itself as a child, and says why at the test.

Don't count tests by adding up the `test result` lines of a run. Some tests run
other tests and print their results too.

### The environment of a test

Cargo starts every test through the runner that `.cargo/config.toml` names,
`crates/larch-test-support/isolation/run-test.sh`. The shards on GitHub, which start
a process for each test, use `run-test` of `larch-test-support` in its place: it does
the same without a shell. Both follow one list, `isolation/environment.txt`, of what is
set, passed on and made, and start no test when they can't do all of it, or when a
stand-in or the list's last line is missing. To change what a test gets, change the
list. `crates/larch-test-support/tests/run_test.rs`
starts both among planted credentials and compares the whole environment and the
folders. The compiled one never gives a test the developer's environment, as the
script does for a live test, and leaves all that is made to the end of the job.

The test, and every program it starts, gets:

- a new, empty `HOME` below `target/test-home`. The tests
  of one process share it, so none can write to it: a test that needs a home
  makes one and passes it to what it tests. The first process of a run removes
  the homes of ended processes, and so does
  `run-test.sh --clean`, which `make rust-test` calls at its end. A validation
  removes the folders of tests by `--clean-folders`, which ends when they are gone;
- only the variables that the list sets or keeps. Your accounts, your keys and every
  `*_TOKEN` stay out, and so do `LARCH_*` settings but the few that it names. The
  real `CARGO_HOME` and `RUSTUP_HOME` come in, since tests run Cargo. So do the
  families that the list keeps, as `CARGO*`: a secret under such a name, other than
  a token, would reach a test. A new switch for tests must be added there;
- a `USER` and `LOGNAME` of its own process, since larch names locks and caches
  in `/tmp` by the user;
- an empty `GIT_TEMPLATE_DIR`, so `git init` and `git clone` make no `hooks` and
  no `info` folder. The 16 samples took a third of the processor time of
  `git init`. A test that writes a hook or an exclude file makes its folder;
- `maintenance.auto=false` in `GIT_CONFIG_COUNT` and the two variables beside it,
  so a commit, fetch or merge starts no upkeep. A test that sets
  `GIT_CONFIG_COUNT` itself replaces this, and a test of the upkeep must. Git reads
  it since 2.31. It has no effect on the receiving side of a local push, where
  Git clears `GIT_CONFIG_COUNT`, nor on the Git that larch's own commands start;
- an `SSL_CERT_FILE` with one authority that no server has a certificate of.
  larch's clients of GitHub and Octocrab's default connector trust it alone, in
  place of the system's certificates, so none of them gets an answer from the real
  GitHub. Octocrab's connector would also take over a tenth of a second on a Mac
  to load those for each client, even one that only reaches a local server without
  TLS. The clients of `reqwest` don't read it on a Mac, and load nothing when they
  are built;
- a `PATH` on which refusing stand-ins for `claude`, `codex` and Cursor's
  executables come first. They exit with 97. So does the one for `gh`, except that
  it tells larch, which asks it for a login, that there is none.

Never start a built test executable directly: it then has your home and
accounts, and one test's call went to the real Cursor by the operator's own
account instead of the fake one (#10100). A test of `/implement-epic` that uses
the shared `World` refuses to run so.

Cargo reads that configuration only in the checkout, so start Cargo there, not
with `--manifest-path` from elsewhere. Elsewhere the tests don't build:
`larch-test-support` requires a variable that the same file sets. So every crate
whose tests can launch a vendor must have `larch-test-support` as a
dev-dependency. That refusal is checked by hand, since a test of it would build
`larch-core` again in a target directory of its own: from another directory,
with `RUSTUP_TOOLCHAIN` set to the channel of `rust-toolchain.toml`,
`cargo check --manifest-path <checkout>/crates/larch-test-support/Cargo.toml`
must fail and say to start Cargo inside the checkout.

A test binary you start by hand is outside this promise: it runs in your own
environment. Don't start one. `cargo run` isn't changed.

A shell harness that runs a larch command which can start a vendor starts itself
again through the same runner. Its rule in the Makefile runs it through
`crates/larch-test-support/isolation/no-vendor.sh`, which fails when it starts an
installed vendor program. `crates/larch-cli/tests/harness_vendors.rs` lists these
harnesses, and fails when one is missing there or runs in another way.

A live-smoke test keeps your own environment when it runs with `--ignored` and
its `LARCH_LIVE_…=1` switch.

### Flushes to disk

A build with debug assertions doesn't wait until the disk has a file. The tests
are built so by default, for coverage too, and so is the `larch` that they start.
They write to folders that are deleted seconds later, so the wait protects
nothing, and it took most of their time on a Mac (#10131). Only the wait is left
out: the temporary file, its mode, the rename and all handling of errors stay.

`crates/larch-core/src/durable.rs` is the one place that flushes, and `clippy.toml`
refuses `sync_all` and `sync_data` elsewhere. The one exception is the writer of
the command registry in `larch-lint`, which is built without `larch-core`. A test
shows that code asks for a flush with `durable::flushes_asked`.

A release build always flushes, also in tests run with `--release`. That is
decided when it is compiled, so no variable or file can turn it off later. A
release passes `durable::RELEASE_ARGUMENTS`, so that Cargo's configuration can't
either. `crates/larch-core/tests/durable.rs` builds the module so to prove it.
Don't use a debug build of larch for work that must outlast a crash of the Mac.

## Coverage and CI

Coverage is CI-only. The required Rust jobs currently divide ownership as
follows:

- `rust-lint` runs format and Clippy with dev/test debug output disabled. In full
  mode a pull request starts from main's compile state, and every event checks
  once more from nothing when a check fails; that result counts. Partial mode
  checks the selected packages once, without a state.
- `rust-deny` runs the locked all-feature dependency policy in parallel.
- Three jobs, `rust-full-unit-programs`, `rust-full-integration-programs` and
  `rust-full-other-programs`, build the coverage-instrumented test programs:
  the unit tests of `larch-cli`, its integration tests with `larch` itself, and
  the other crates. They run on machines of their own, since rustc works on one
  crate with little more than one core, and start before the selection has
  decided. Each uploads a nextest archive for the jobs of its own run. In
  every mode `contains-pins`, `agent-sync` and `test-harnesses` run `larch` from
  them. In partial and skip mode no shard of the tests runs, but the required
  checks still ask for the success of the builds.
- The three matrices of shards, `rust-full-policy`, `rust-full-whole-run-git`,
  `rust-full-report-programs` and `rust-full-doctests` are the other full-mode producers; `rust-partial` and
  `rust-skip` are the mutually exclusive alternatives. `rust-coverage` is the
  stable required aggregate and full-mode coverage gate. Under `if: always()`,
  it validates the selected mode and the results of the jobs that add to the
  coverage, then passes only when they succeed and the alternatives are skipped.
  `rust-gate` independently validates `rust-lint`, `rust-deny`, and all
  producers, without waiting for `rust-coverage`. Both checks are required, so a
  red producer or too low a coverage blocks the merge. The selected producer
  also runs the bootstrap integration consumer before `rust-coverage` reports
  success.
- Three matrices own the full locked-workspace test coverage, one for each build,
  so that its tests start as soon as it is there: `rust-full-shards` for the unit
  tests of `larch-cli`, `rust-full-integration-shards` and
  `rust-full-other-shards`. Their cells compile no test program. They fetch the archive
  of their build with a limit of one minute, and once more without a limit if
  that is not enough. The action `rust-test-programs` checks its commit and
  checksums. Each cell then runs, with the action `rust-test-shard`, one `--partition slice:N/COUNT` of the archive's
  tests and uploads its coverage counters. In
  `rust-full-report-programs` the action `rust-test-programs` joins the three archives, and fails
  when a target of the workspace that has tests is in no archive or in two. That
  job works beside the shards and prepares the last one, `rust-coverage`: it
  keeps the sections with the coverage map of each program, LLVM's two programs,
  and the call of `llvm-cov` that cargo-llvm-cov makes. It fails unless the kept
  sections give the same report as the whole programs, for the counters of one
  small run. A job that no check needs,
  `rust-toolchain`, packs the toolchain once; the jobs above unpack it beside the
  test programs, or let rustup install it. `rust-full-doctests` compiles and runs the
  doctests. It starts from main's compile state of the
  integration tests, which has the same crates as libraries, when one is there. It
  uses the parallel front end, as the builds above do. A failed compilation is
  tried once more without both, a failed doctest never.
  `rust-full-policy` needs `larch` alone, so it starts before the
  cells. It runs the single `larch lint all` scan, plugin projection validation
  and the bootstrap integration checks, and uploads its counters and per-rule
  timing artifacts. `rust-full-whole-run-git` makes
  [the stored answers of git](#stored-answers-of-git-in-a-whole-run) anew. It
  adds nothing to the coverage.
  `rust-coverage` requires the counters of each cell and of the policy scan,
  makes one report of them over all test programs, requires lines of every
  crate in it, and applies the 88% line threshold to its `LF`/`LH` totals.
  Until December 2026 each cell made a report of its own, and LCOV merged the
  five. The change of measure lowered the figure by about one point on nearly
  the same code and tests, from 91.05% (418,652 of 459,795 lines) to 89.95% (428,382 of 476,249):
  one report over all programs knows more lines, and most of the added ones run,
  but not all. No coverage was lost, and main's run after each merge has always
  measured it this way.
  In a `merge_group` run, `rust-full-cache-candidates` stages what the trusted
  main publisher may take for its caches. It compiles the whole workspace in one
  directory for that. The publisher asks for its success, and may promote a
  candidate only after its SHA becomes the current `main` SHA, then rewrites and
  revalidates its `refs/heads/main` provenance.
  The composed full mode is the only path that enforces full-workspace
  coverage. The
  `merge_group` `checks_requested` trigger runs the same full, read-only path
  for a merge-queue candidate. Manual dispatches and merge-queue runs use the
  full shard and policy path, and so does a push to `main`, which also runs the
  trusted cache publication. Pull requests use that full path when selection is `full` or
  selection cannot prove a narrower path.
- `rust-partial` and `rust-skip` may be the selected producer only for pull
  requests. `rust-partial` runs the selector-proven package closure without a
  misleading full-workspace coverage threshold. `rust-skip` runs no
  pull-request Rust binary; it validates and uses the exact trusted-main policy
  executable instead. Both producers retain repository policy, plugin
  projection validation, and direct bootstrap integration. Full, partial, and
  skip each run `scripts/test-rust-integration-consumer.sh` with the selected
  executable and then run the findings-classification contract. The harness
  requires an explicit mode and rejects default profile files in the temporary
  client repository.
- All coverage phases write to `larch-%4m.profraw`: the processes of one
  executable share four files and merge their counters into them under a lock.
  Each shard then merges its files into one, and `rust-coverage` merges those.
  With a file for each process, the report took one to four minutes to read
  them.
- `rust-coverage-benchmark` runs only when a manual dispatch sets
  `coverage_profile_benchmark=true`. Its matrix keeps the profile sweep out of
  the protected production path and does not publish production integration
  output.
- `rust-coverage-target-cache-benchmark` runs only when a manual dispatch on
  `main` sets `coverage_target_cache_benchmark=true`. It runs beside the normal
  cache-off full shard and policy path as the control, uses the same coverage
  action and profile, and uploads a uniquely named verification artifact.

### After each merge

Every push to `main` starts the `CI` workflow, which runs every check on Linux for
that commit:

- the same `rust-full` jobs and `rust-coverage` as for a pull request: all tests
  and doctests, the stored answers of git, the policy scan, plugin validation,
  bootstrap integration, findings classification, and the line floor;
- `test-harnesses`, `agent-sync` and `contains-pins`, also as for a pull request, with
  the `larch` of the integration build;
- `after-merge`, which calls `.github/workflows/after-merge.yaml`: the linters,
  format, Clippy, dependency policy, and both secret scans over the full history;
- `receipt-recall` ([Validation on the Mac](validate.md)).

Beside it, the same push starts `Main from nothing`
(`.github/workflows/main-from-nothing.yaml`). It compiles the tests and doctests from
nothing and runs all of them, in the same shards, to show a fault of
[main's compile state](linting.md). It also compiles `larch` in the plain profile and
runs the harnesses, the check of generated files and the pins with it, since `CI` has
only the `larch` built for the coverage. And it runs Clippy, since in `CI` that may
start from the dependencies of an earlier commit when a manifest has just changed. It
makes no coverage report, and scans neither the policy nor for secrets.

- No merge and no check waits for it.
- By the rule of this repository, a red one makes `main` red until a later one is
  green. `larch ci main-health` and `larch red-main` read both workflows.
- Each commit has a run of its own, and the next merge cancels none.
- A shard with failed tests uploads `failed-tests-<shard>` here too.
- To see that it finds a fault, start it by hand on a branch that has one.

The caches are still published by `main-cache-publication.yaml`, and the compile
state by `main-compile-state.yaml`.

- Each commit has a concurrency group of its own, so the next merge cancels
  no run.
- In `Main from nothing`, `build` compiles `larch` in the plain profile. The jobs that
  use it refuse it when it is missing, when its checksum differs, or when it is of
  another commit.
- The builds of the test programs start from [main's compile state](linting.md), as
  in a pull request, but only from one that was finished before this commit was
  made, so of an earlier commit. Without one they start from nothing. That takes
  about a minute longer. A run that is made again mostly has none, since the newest
  state is then of its own commit or a later one.
  `Main from nothing` never reads a state, and would show a fault of it.
- The floor holds for the tests alone here. In a pull request the lines that the
  policy scan executes count too.
- A job runs its later checks even when an earlier one failed, and a red shard
  runs its other tests, so one run names everything that is wrong.
- A shard with failed tests uploads `failed-tests-<shard>`, in a pull request too: a file
  `failed-tests.tsv` with a line for each failed test, its test program, a tab and
  its name.

The jobs of `CI` belong to one run, so `larch ci main-health` reads their result as
that of any push run of `CI`. It reads the push runs of `Main from nothing` too,
where a repository has that workflow, and so does `larch red-main`. Its newest
run with a result decides: `main` is red from a failed run until a later one
succeeds. A run that is under way or missing holds nothing up. The list of these
workflows is `WORKFLOWS` in `crates/larch-core/src/red_main.rs`. What installed
versions do with it:

- `/implement --merge` waits up to 600 s for the run of the newest commit on
  `main` before it merges, and for the run of its own merge commit after that. A
  run that is still pending then ends the step as stalled. Run the step again
  once the run has ended.
- When `main` is red before the merge, the merge stops with `main-ci-fail`, and
  the repair goes on the feature branch. When the merge commit is red, the
  failed jobs run again once. If they fail again, the run stops with
  `postmerge-main-ci-fail` for the
  [emergency repair](workflow-lifecycle.md#main-health-gate-and-post-merge-push-watch).
- `/implement-epic` waits up to one hour for the merge commit's run in its
  `post-merge` check, and treats a red run as a bug.
- `/release` does not read this run.

### Rust coverage shard count

The tests run in 22 parts: 12 of larch-cli's unit tests, 6 of its integration
tests and 4 of all other tests. nextest deals the tests out in turn, by their
names, so neighbours of one module, which often cost alike, go to different
shards. `.config/nextest.toml` names the long tests, which start first in each
shard. Neither balances the time exactly. The shards
compile no test program: they run those of the three builds, so one more shard
costs its setup, not one more build. The policy job runs in parallel with them.
A resize changes only the matrix of the unit tests, which are about half of the
time of all tests. `rust-coverage` expects the counters of every partition of the
three matrices, and those of the policy job.

The next measurement is from the time when every shard compiled the workspace.

[Merge-group run 32695855775](https://github.com/character-ai/larch/actions/runs/32695855775)
measured shard 1 at 470 seconds and the other three shards at 286 to 331
seconds. Shard 1 spent 131 seconds on repository policy after its 202-second
compilation. Moving that scan to the dedicated binary-only job removes the
serial policy phase without duplicating the full workspace test build. New
production timing can revise the shard count through
`/rebalance-tests --kind rust --n-rust-shards N`; the command verifies complete
post-change shard cohorts before it accepts the result.

### Bash-shard Cargo target ownership

The Bash-harness matrix deliberately excludes Cargo-backed Make targets, except
`test-prompt-text`: it checks the text of skills and documents, and
The shards of `rust-full` do not run for a pull request that changes only those. The
following focused local targets are covered by the stronger full-workspace
execution in these shards, whose programs the three builds compile with
`--all-features --locked`:

Each listed Make recipe is the shared `$(HARNESS_MARK) --label $@ --` prefix
followed by its table command; it has no other recipe lines.

| Focused local Make target | Complete Cargo recipe | nextest surface of the shards |
| --- | --- | --- |
| `test-collect-agent-results` | `cargo test --locked --package larch-cli --test integration collector_commands::` | `collector_commands` |
| `test-analyze` | `cargo test --locked --package larch-cli --lib analyze_issues_commands` | `analyze_issues_commands` |
| `test-blocker` | `cargo test --locked --package larch-core --lib prose_blockers` | `prose_blockers` |
| `test-check-clean-tree` | `cargo test --locked --package larch-cli --test integration cli::clean_tree_reports_clean_and_tracked_or_untracked_dirty_state` | `cli` |
| `test-check-scope-reduction-marker` | `cargo test --locked --package larch-cli --test integration dirty_tree::scope_` | `dirty_tree` |
| `test-phantom-probe-with-warn` | `cargo test --locked --package larch-cli --test integration cli::phantom_probe` | `cli` |
| `test-run-step2-dispatch` | `cargo test --locked --package larch-cli --lib implement_step2_commands::commands_tests::run_dispatch` | `larch-cli` library unit tests |
| `test-step2-dispatch` | `cargo test --locked --package larch-cli --test integration implement_step2_dispatch_parity::` | `implement_step2_dispatch_parity` |
| `test-git-commit-only` | `cargo test --locked -p larch-cli --test integration git_commands::nul_pathspec_only_commit_preserves_unrelated_staged_content` | `git_commands` |
| `test-dispatch-code-voters` | `cargo test --locked --package larch-cli --test integration voter_dispatch_commands::` | `voter_dispatch_commands` |
| `test-check-mid-run-dirty-tree` | `cargo test --locked --package larch-cli --test integration dirty_tree::` | `dirty_tree` |
| `test-check-phantom-dirty` | `cargo test --locked --package larch-cli --test integration cli::check_phantom_dirty` | `cli` |
| `test-no-grouped-reuse-guard` | `cargo test --locked --package larch-cli --test integration waterfall_commands::dispatcher_carries_no_grouped_reuse_machinery` | `waterfall_commands` |
| `test-launch-claude-subprocess` | `cargo test --locked --package larch-cli --test integration -- claude_commands::subprocess_` | `claude_commands` |
| `test-launch-claude-review` | `cargo test --locked --package larch-cli --test integration -- claude_commands::review_` | `claude_commands` |
| `test-dispatch-with-waterfall` | `cargo test --locked --package larch-cli --test integration waterfall_commands::` | `waterfall_commands` |

The focused targets remain available for local debugging. They are not
`test-harnesses-N` prerequisites, so a fresh Bash-harness runner does not
duplicate the workspace test compilation.

The jobs that build test programs and the dispatch-only combined coverage jobs
install checksum-verified pinned `cargo-nextest` and `cargo-llvm-cov` binaries
without a source-install fallback, and hand them on in the archive. Normal local
checks use changed-path Clippy and do not install coverage tooling or create
instrumented artifacts.

The builds share `.github/workflows/rust-coverage-build.yaml`. It sets
`CARGO_INCREMENTAL=0`, `CARGO_PROFILE_TEST_DEBUG=0` and
`CARGO_PROFILE_TEST_OPT_LEVEL=0`, and compiles with
`cargo nextest run --no-run` under the environment exported by
`cargo llvm-cov show-env`. The `larch` of the integration build,
`target/llvm-cov-target/debug/larch`, is the one that all later jobs use. Each
shard runs `cargo nextest run --no-fail-fast` with 16 test threads, so a red
cell still runs all its tests and names each one that fails. The doctests run as
`cargo test --doc --workspace --all-features --locked` under the same
environment; the stable toolchain runs them without cargo-llvm-cov's
nightly-only doctest instrumentation. That job stays required even when the
workspace has no doctests. The report retains the existing filename exclusions.
Nextest's slow-test status and final status output remain visible in the job log.

`rust-full-policy` fails closed unless `larch` is runnable and reports its
version, then uses it for exactly one `larch lint all` invocation. That scan
writes a sorted per-rule timing TSV.

Repository-policy execution has a fixed four-worker bound. Measured
whole-repository scans may start before ordinary rules to avoid a worker-tail,
but that dispatch preference cannot change selected rules, their ownership, or
the stable findings, warnings, and name-sorted timing rows. A priority change
requires current-tree and triggering-fixture output equivalence plus comparable
full-policy timing evidence.

### Pull-request Rust selection

`rust-selection` runs only for pull requests. The checkout action supplies the
tested merge candidate with its history to a depth of 100, and a second checkout
action supplies the pull-request base in an isolated directory. The trusted base copy of the
cache-key action derives both the exact `trusted-main-rust-policy` key and its
Rust-input digest from that isolated base, never from candidate files. The job
restores and validates that exact entry, then invokes `ci rust-select` through
the base's `scripts/larch.sh` wrapper with the validated executable. The base
checkout therefore owns the command surface and expected content identity,
while the candidate remains diff data. The typed command proves the base and
candidate commit identities and ancestry before it reads that diff.

A missing trusted checkout, empty base-input digest, cache miss, invalid
executable, malformed identity, unavailable history proof, or command failure
selects `full`. A candidate Rust-input change does not invent a cache key that
only the unmerged candidate could publish; the trusted-base classifier decides
whether that change is a global or package-scoped input. A new or unpublished
trusted-base Rust-input identity still misses safely. The first pull request
carrying a new selector command can likewise fall back when its base predates
that command. Selection never compiles or executes pull-request code.

The selector inspects the candidate checkout only as data. A pull request
cannot change selector code and use that change to choose a narrower path;
changes to the selector, CI workflow, coverage action, or its redaction and
workspace-metadata dependencies are global inputs and run `full`.

The selector verifies both commits, the candidate checkout, and base ancestry
before it reads the diff. An unavailable history proof, missing commit,
non-ancestor base, empty or malformed diff, unsupported status, metadata parse
failure, unknown path, unsupported workspace shape, or internal error selects
`full`. It emits one redacted deterministic JSON result as the
`rust-ci-selection` artifact and renders a concise step summary. Every dynamic
field crosses the Rust core redaction boundary and a residual-secret rescan; a
scrub failure emits a static `full` result with no changed-path data. The
summary HTML-escapes the redacted data. The artifact preserves the classifier's
`mode` as `proposed_mode` and records the lane's `effective_mode`, reason,
`rollout_state`, and `observation_only` value after trusted-cache validation
and any `full-rust-ci` override; the summary shows both proposed and effective
execution decisions.

`RUST_CI_PARTIAL_ENFORCEMENT` and `RUST_CI_SKIP_ENFORCEMENT` are `true` after
their recorded independent pull-request windows had successful full backstops
and zero false-safe results. A proposed non-full mode executes only when
trusted-main policy verification succeeds; a cache miss or verification
failure remains `full`.

The workflow enforces these modes after both live observation windows completed:

- `full` runs format, full Clippy, dependency policy, full coverage, doctests,
  repository policy, plugin projection validation, and the Linux artifact for
  bootstrap integration tests. Manual dispatches and merge-queue runs always take
  this path. A push to `main` runs [everything once more](#after-each-merge)
  in jobs of its own.
- `partial` accepts only Rust-source changes whose Cargo-metadata package
  closure is a strict subset of the workspace and contains `larch-cli`. The
  closure includes every transitive normal, build, and dev reverse dependency edge,
  has deterministic ordering, and every changed path must belong to exactly one
  Cargo target source root. `rust-lint` runs workspace format plus selected
  locked all-feature Clippy. `rust-partial` runs selected locked all-feature
  tests and applicable library doctests, builds the candidate `larch` binary,
  runs repository policy and plugin projection validation with it, and uploads
  it for bootstrap integration. It does not claim or enforce the full-workspace
  coverage threshold. Dependency policy is skipped only because manifests,
  lockfile, Cargo configuration, and deny inputs are all global `full` inputs.
- `skip` accepts only supplementary paths with explicit owners: root
  documentation/configuration files, and the Markdown below `docs/` (except
  `docs/stall-recovery-report.md`, which tests copy). Tests read the skills, the
  agents and their scripts, and `make validate` leaves the slowest of these tests to
  GitHub, so a change of one of those is `full`. The selector records every applicable owner. The normal lint,
  agent, and generated-plugin checks still validate their owned content. Rust
  repository policy and plugin generation run through a verified
  trusted-main executable; bootstrap integration receives that same verified
  executable. No pull-request Rust binary runs in this path. The `rust-skip`
  job's elapsed duration is the selected execution-path measurement;
  `rust-coverage` and `rust-gate` prove required status coverage but do not
  replace that duration.

For `skip`, the trusted main publisher promotes an immutable
`trusted-main-rust-policy` cache entry only from a successful merge-group
full-mode artifact whose SHA exactly became `main`. Its key and metadata bind
the Linux binary to tracked crate Rust sources (never generated target output),
root and crate manifests, root or crate build scripts, lockfile, toolchain,
and `.cargo/` inputs. The cache has no broad fallback. For pull requests, both
the lookup key and expected input digest come from the isolated trusted base;
candidate Rust files cannot choose either value. The selection job verifies
regular-file shape, content checksum, input identity,
`refs/heads/main` provenance, source-SHA shape, and executable version before
it permits an enforced `skip` or uses the executable to calculate any non-full
proposal. The selection job uploads the verified handoff only when `skip`
is the effective mode. The `rust-skip` job verifies the downloaded files again.
Full and partial decisions do not pay for that artifact transfer. A cache miss
or any validation failure selects `full` before another lane can rely on it.

`Cargo.lock`, any Cargo manifest, `rust-toolchain.toml`, `.cargo/`, build
scripts, Makefiles, `clippy.toml`, `deny.toml`, Rust CI/profile files, selector machinery,
and the `skills/implement-epic` files larch-core compiles in (`prices.tsv`,
`reviewers.tsv`, `SKILL.md`, and `references/*.md`) are global inputs and always
select `full`. `rust-coverage` remains the stable
required status: it accepts either all successful full-mode producers or one
successful alternative (`rust-partial` or `rust-skip`), with every unselected
producer skipped. The three builds must succeed in every mode. An unavailable selector defaults to `full`, and the
aggregate passes only when that full path succeeds. The
merge group is the per-merge full-run backstop; manual dispatch provides a
full rerun. To force the full
path while debugging a pull request, apply the `full-rust-ci` label; label and
unlabel events rerun CI, and that label can only narrow toward the safer
`full` mode.

Promotion is intentionally manual and class-specific. Keep an unproven class's
enforcement value `false` until the live record has at least three independent
pull requests with proposed non-full decisions, every retained full backstop is
successful, and that class has no false-safe result. A reviewed workflow change
may then set only that proven class to `true`; a selector result, cache result,
label, or pull-request-controlled input can never flip the value. The promoting
change is global and therefore cannot supply its own selected-path timing; the
next eligible pull request must record it against the comparable full control.
The other class remains in observation until its evidence meets the same rule.

The independent historical classifier replays are recorded in
[`rust-ci-selection-observation.md`](rust-ci-selection-observation.md). They
show useful decisions and successful historical full backstops, but do not
substitute for live selected-path results. Future changes to a selector,
ownership rule, policy-binary identity, or cache schema start fresh classifier
and live selected-path comparisons rather than inheriting this record.

### Coverage-profile measurement contract

A profile comparison uses the same commit, `ubuntu-24.04` runner, pinned
toolchain, runner-provided linker, `CARGO_INCREMENTAL=0`,
`CARGO_PROFILE_TEST_DEBUG=0`, and the same cache class. A manual dispatch with
`coverage_profile_benchmark=true` runs the dispatch-only
`rust-coverage-benchmark` job with three samples of both test optimization
levels and every nextest thread count from 4 through 16. It compiles one
coverage-instrumented artifact set per profile, clears only `profraw` data
between thread counts, runs one complete repository-policy scan after each
nextest pass and before that path's coverage report, and reports the raw
end-to-end coverage-phase totals (common profile cleanup, compilation,
doctests, plus that thread count's cleanup, nextest, policy, and report) and
their median. A candidate that varies by more than 10% across its first two
samples is rerun before comparison. The coverage line gate is unchanged; a
profile whose report fails it is not eligible.

### Rust test-policy overlap measurement contract

A manual dispatch with `rust_phase_overlap_benchmark=true` runs the
`rust-phase-overlap-benchmark` matrix: three `sequential` control samples and
three `parallel` candidate samples at one commit on `ubuntu-24.04`. Every cell
uses the same pinned coverage tools, dependency-cache policy, test profile,
`NEXTEST_TEST_THREADS=16`, and 88.000% line threshold. The matrix is
observational and cannot mutate the protected full-mode producers. A reviewed
workflow change is required to promote a proven phase mode.

After compilation and the required doctests, the candidate starts nextest and
the one repository-policy scan together. Each branch requires the pooled
`LLVM_PROFILE_FILE`, writes its timing row and complete
stdout/stderr to a distinct runner-temp file, and is explicitly awaited. The
action emits both labeled logs and timing rows before deciding success. A
failure from either branch fails the job before `cargo llvm-cov report`, so the
coverage threshold and LCOV run only after every coverage-producing process
has exited successfully. The coverage-built executable, plugin projection
validation, LCOV artifact, policy timing artifact, and uniquely named
integration artifact remain required for every eligible sample.

Compare the raw nextest, policy, report, end-to-end, and job durations only
within one cache class. Retain parallel production execution only when all
three paired candidate samples pass every preserved check and improve the
median end-to-end job time without worsening the Rust gate or total workflow
median. Otherwise retain the sequential producer and record the measured
result.

### Rust test-policy overlap evidence

[Benchmark run 31415431053](https://github.com/character-ai/larch/actions/runs/31415431053)
ran the paired matrix at `386ad7dfadd4630a1d5ab1de9860dba261ec8b77` on
`ubuntu-24.04`. Every cell was an exact coverage-target-cache hit with warm
Cargo-input and coverage-tool caches, the same pinned tools and profile, and
16 nextest threads. The six target-cache restores reported 1,348,853,760 to
1,348,861,952 allocated bytes; each cache-save row was the explicit
`workflow_dispatch-read-only` skip. All six cells, the sequential `rust-full`,
`rust-coverage`, and `rust-gate` jobs succeeded.

The action-level job total excludes runner setup; runner job wall time comes
from the GitHub job timestamps. The raw paired results are:

| Mode | Sample | Nextest | Policy | Report | End-to-end | Action job | Runner job |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| sequential | 1 | 64 s | 47 s | 19 s | 205 s | 244 s | 250 s |
| sequential | 2 | 54 s | 62 s | 19 s | 212 s | 248 s | 252 s |
| sequential | 3 | 64 s | 87 s | 25 s | 270 s | 309 s | 312 s |
| sequential | median | 64 s | 62 s | 19 s | 212 s | 248 s | 252 s |
| parallel | 1 | 75 s | 116 s | 24 s | 230 s | 280 s | 286 s |
| parallel | 2 | 84 s | 143 s | 28 s | 277 s | 325 s | 332 s |
| parallel | 3 | 72 s | 108 s | 20 s | 204 s | 248 s | 256 s |
| parallel | median | 75 s | 116 s | 24 s | 230 s | 280 s | 286 s |

Parallel missed the promotion condition: its median end-to-end duration was
18 seconds (8.5%) slower and its action-level job median was 32 seconds
(12.9%) slower. The three sequential runner jobs consumed 814 seconds in
total; the three parallel jobs consumed 874 seconds, 60 seconds (7.4%) more.
One parallel sample improved, but the other two regressed, so the sequential
producer remained the production shape after that benchmark. The same
dispatch's sequential `rust-full` took 325 seconds, `rust-coverage` took 3
seconds, and `rust-gate` took 3 seconds. The workflow elapsed 365 seconds.
Those manual-run values were context rather than a new production median; that
decision made no Rust-gate or workflow-path change.

Coverage and provenance remained equivalent to the control: every LCOV report
had 158,933 found lines, 17,614 found functions, and 14,594 hit functions.
The line-hit values ranged from 140,222 to 140,227 across both modes, with all
reports at 88.227% to 88.230%, above the unchanged 88.000% threshold. Every
policy-timing artifact listed the same 53 rules, every plugin projection check
passed, and all six verified executable artifacts had source SHA
`386ad7dfadd4630a1d5ab1de9860dba261ec8b77`, Rust-input SHA
`18dd663036f9c1255cafb27d7c7f642996ab01659b429e520fae5c7bbbfbebd2`, and
binary SHA-256
`a70f1aec93089738f2ede40f4e8716fe7437c64b64ea86aa0a9c9d49a49a28f6`.

The repository-policy `lint all` execution path writes only its supplied
runner-temp timing file, so it has no concurrent target-tree mutation path.
The candidate required `%p` in `LLVM_PROFILE_FILE`, wrote branch logs and
timing rows separately, and waited for both before report. A source-extracted
helper probe forced nextest to exit 23 while policy succeeded; it retained both
labeled phase records and returned failure, confirming that a branch failure
remains attributable and blocks the report.

#### Post-consolidation reevaluation

[Benchmark run 32678844308](https://github.com/character-ai/larch/actions/runs/32678844308)
reran the paired matrix at `11de90a0cbbcdcef8faf657742121ee3d11ba545`
after the Rust integration-test consolidation. All six cells were exact
coverage-target-cache hits with warm Cargo-input and coverage-tool caches. The
target restores reported 1,411,751,936 to 1,411,756,032 allocated bytes. Each
cell's generic cache-save row recorded `validation-read-only`; no validation
run published a cache. Every benchmark cell and the sequential `rust-full`,
`rust-coverage`, and `rust-gate` jobs succeeded.

| Mode | Sample | Nextest | Policy | Report | End-to-end | Action job | Runner job |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| sequential | 1 | 189 s | 121 s | 110 s | 624 s | 686 s | 690 s |
| sequential | 2 | 183 s | 130 s | 108 s | 620 s | 688 s | 695 s |
| sequential | 3 | 182 s | 129 s | 107 s | 620 s | 693 s | 699 s |
| sequential | median | 183 s | 129 s | 108 s | 620 s | 688 s | 695 s |
| parallel | 1 | 268 s | 301 s | 111 s | 620 s | 686 s | 691 s |
| parallel | 2 | 264 s | 311 s | 106 s | 624 s | 687 s | 694 s |
| parallel | 3 | 260 s | 301 s | 105 s | 609 s | 673 s | 679 s |
| parallel | median | 264 s | 301 s | 106 s | 620 s | 686 s | 691 s |

Parallel tied the 620-second median coverage-phase total. It reduced the
median action total by 2 seconds and runner wall time by 4 seconds, or 0.6%.
That is not the policy-duration reduction required for promotion. Contention
instead raised median nextest time by 81 seconds, or 44.3%, and policy time by
172 seconds, or 133.3%. The then-current protected `rust-full` producer
therefore remained sequential.

Every sample passed 5,479 tests and reported the same two skips. The parallel
samples classified two or three tests as slow, while the sequential samples
classified zero or one as slow; no sample failed. Every LCOV artifact found
322,054 lines and 34,090 functions. Line hits ranged from 283,690 to 283,705,
or 88.0877% to 88.0924%, and hit functions ranged from 28,244 to 28,248 across
both modes. The coverage shapes were equivalent, but exact line percentages
differed. Every policy artifact listed the same 57 rules, and every plugin
projection check and executable-artifact upload passed. The candidate missed
both the timing-gain and exact-coverage-identity conditions.

### Current-main-derived candidate evidence

[Benchmark run 31151194045](https://github.com/character-ai/larch/actions/runs/31151194045)
ran the exact coverage implementation at `9eba6b09204e76e9e2bf6f4cd30ee6b2a34891c2`,
rebased on `main` at dispatch
(`9fd7e6c794b488663cc061ebfbde9192960758b2`). All three opt-level-0 jobs
succeeded on `ubuntu-24.04` with the same warm Cargo-input and coverage-tool
cache class; every cache-save row was the explicit
`workflow_dispatch-read-only` skip. The raw end-to-end coverage-phase totals
and medians are:

| Test opt level | Nextest threads | Sample 1 | Sample 2 | Sample 3 | Median | Result |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| 0 | 4 | 481 s | 384 s | 505 s | 481 s | candidate |
| 0 | 6 | 478 s | 381 s | 501 s | 478 s | eligible |
| 0 | 8 | 479 s | 381 s | 502 s | 479 s | eligible |
| 0 | 10 | 480 s | 379 s | 497 s | 480 s | eligible |
| 0 | 12 | 475 s | 381 s | 498 s | 475 s | fastest eligible median |
| 0 | 14 | 479 s | 381 s | 503 s | 479 s | eligible |
| 0 | 16 | 481 s | 382 s | 505 s | 481 s | eligible |
| 1 | 4 | 590 s | 921 s | 866 s | 866 s | rejected: all reports failed the 88.000% line gate |

The third sample was collected for every candidate, including the candidates
whose first two values varied by more than 10%. The fastest eligible median is
475 s at 12 threads. Every eligible opt-level-0 thread count is within 1.3% of
it, so the lower-complexity tie-breaker selects 4 threads as the production
candidate (481 s median). Optimization level 1 is not eligible: its three
nextest runs completed, but each coverage report failed the unchanged baseline.

These are intentionally described as current-main-derived candidate samples,
not `main`-ref samples: GitHub dispatch executes the workflow from the pull
request ref before it can merge. Do not treat them as the epic issue's
final `main` evidence or declare a final winner from them. After merge, collect
three comparable successful `main`-ref samples of the configured profile before
making that final claim.

### Production main-run evidence

A final production claim needs three comparable warm full-path successful
`push` runs on `refs/heads/main` after the relevant repair. Record each run's
direct URL and the results for every `rust-full shard N` cell, `rust-full
policy`, `rust-coverage`, `rust-gate`, and
the selected producer's bootstrap integration step.
For every sample, link each build's coverage-timing TSV and the LCOV artifact. Record each job duration, cache hit
or miss, restored bytes and restore time, compile time, cache-save outcome and
time, and end-to-end time. Keep warm exact hits separate from cold or miss
samples. Report raw values and medians. A pull-request or manual run does not
substitute for a production push.

The raw end-to-end record, including its explicit separation of controlled
main-ref dispatches from production pushes, is in
[`ci-latency-evidence.md`](ci-latency-evidence.md).

### Post-policy nextest-tail candidate evidence

[Benchmark run 31219903417](https://github.com/character-ai/larch/actions/runs/31219903417)
ran the post-policy implementation at
`c53d70c035b19ca9da4016fe9d7b6c14ccbe0394` on `ubuntu-24.04`. Each
opt-level-0 path ran the complete repository-policy scan before its unchanged
88.000% report. All three opt-level-0 jobs passed every policy and report path.
The raw nextest phase timings were:

| Nextest threads | Sample 1 | Sample 2 | Sample 3 | Median | Result |
| ---: | ---: | ---: | ---: | ---: | --- |
| 4 | 65 s | 72 s | 72 s | 72 s | eligible |
| 6 | 56 s | 67 s | 67 s | 67 s | eligible |
| 8 | 56 s | 65 s | 65 s | 65 s | eligible |
| 10 | 54 s | 65 s | 63 s | 63 s | eligible |
| 12 | 51 s | 64 s | 63 s | 63 s | eligible |
| 14 | 51 s | 63 s | 63 s | 63 s | eligible |
| 16 | 50 s | 63 s | 62 s | 62 s | fastest supported candidate |

The 16-thread median is the best result in the existing sweep. It is still two
seconds above the 60-second nextest acceptance target, so it is a production
candidate, not final `main` evidence. The configured 16-thread profile must
collect three comparable successful `main`-ref samples before that target can
be claimed.

An event-level profile from [run 31226975876](https://github.com/character-ai/larch/actions/runs/31226975876)
identified two obsolete live-repository command-registry tests in the nextest
tail: the CLI explicit-root test took 53.7 s and the command-registry report
test took 33.0 s. Their contracts are command routing and report rendering, so
they use isolated tracked fixtures. The policy coverage executable remains the
only full-repository policy execution and still runs `larch lint all` before
its coverage report.

The remaining parallelization work keeps each independent Git differential
family in its own test entrypoint without removing a success or failure case.
The clean-install matrix uses deterministic, isolated partitions that together
cover every route once.

Every job that builds for coverage publishes a GitHub step summary and, apart from
the builds of the test programs, a compact `rust-coverage-timings-*` TSV artifact.
The dedicated policy job and combined benchmark jobs
also publish a `rust-repository-policy-rule-timings-*` artifact. The coverage
TSV records cache restore, tool setup, profile cleanup, compilation, doctests,
tests, repository policy, report, plugin validation, each end-to-end total, and
cache-candidate staging. A job that only compiles records the phases it has; the
shards and `rust-coverage` run no such action, and their times are those of
their steps. The policy artifact has one deterministically ordered
`rule\tmilliseconds` table per policy path; it is written by the covered
`larch lint all` invocation before its report. Cache
candidate staging records an explicit validation-read-only skip outside an
eligible merge-group miss. The documented pre-consolidation run measured 3–8 s for cache
restore, 8–12 s for tool setup, 172 s for the former post-report repository
validation, and 0 s for the intentionally skipped cache publication. Those historical
timings are not comparable with the covered policy phase; use the policy
artifact for current per-rule evidence. The rules that check each file alone share
the parsed files, and the first of them that asks for a file bears its parse. So
do the rules that compare files, for what they read from each file beforehand
(`Rule::preparation`); that time is in their row too.

Cargo registry and Git inputs use a restore-only cache action in every Rust
lane. The validation workflow never saves a production cache. When `main` has no
merge queue, the trusted-main publisher compiles the lint and coverage
dependencies itself after a push to `main`. When it has one, on an exact
primary-key miss, its successful `merge_group` lanes stage a bounded candidate
artifact; the separate trusted-main publisher can use it only after `main`
contains that exact merge-group source SHA. Pull requests and manual benchmark
dispatches therefore use the same restore cache class but cannot publish Cargo
inputs; none of the coverage lanes caches `target/` as a broad entry.

The coverage dependency cache is enabled with a reviewed 2,000,000,000-byte
dependency-only bound. Its versioned exact key includes the runner,
architecture, target triple, toolchain, manifests and lockfile, coverage-tool
version, selected compiler profile, feature mode, linker, Cargo configuration,
and schema. A bound above 2 GiB needs explicit transfer-cost evidence in the
activating pull request.

A pull request and the push run of `CI` restore the exact default-branch cache, or the newest one with
the same toolchain and profile when a dependency change moved the key. The key
leaves out the workspace version, so a release does not move it. Cargo then compiles what does not match. The coverage
action drops `PKG_CONFIG_PATH` before it compiles. The shards get that variable
from `actions/setup-python`, the publisher does not, and `aws-lc-sys` rebuilds
with all its dependents when it differs. A pull request can never save the
cache. When `main` has a merge queue, production publication requires a successful,
exact-source merge-group validation, the resulting `main` SHA, a primary-key miss, a
completed candidate artifact upload, a passing size guard, and a verified
candidate manifest. Before staging, the workflow removes profile/report data
and workspace products from `target/llvm-cov-target`, then publishes its
directory inventory as a separate artifact. A cache hit never replaces the
coverage report, executable smoke test, repository policy, plugin validation,
or bootstrap integration.

The target-cache benchmark uses a separate
`coverage-target-deps-benchmark-*` key, never the production key. It runs only
from an explicitly selected `workflow_dispatch` on `refs/heads/main`; pull
requests and ordinary manual runs cannot restore or save it. Its first dispatch
uses a zero bound to publish the dependency-only inventory without saving. A
later dispatch must pass that measured byte bound, capped at 2 GiB, to seed the
benchmark cache. During that dispatch, the full shard and policy path stays
cache-off as the matched control and the benchmark lane is the warm candidate.
The benchmark key cannot activate or supply the production cache. Its timing
and inventory artifacts use the `-target-cache-benchmark` suffix, and its
verification executable uses a distinct artifact name, so they remain
distinguishable from the control artifacts while retaining upload cost.

This workflow does not garbage-collect GitHub Actions caches. Add that behavior
only after a repository cache inventory demonstrates quota pressure or useful
cache eviction; constrain any future deletion to this repository's versioned
Rust-cache prefixes, preserve current keys, run it only from a scheduled or
manual trusted event, and test its selection without a network mutation.

The optional `coverage_profile_runner` input permits the documented
`large_ubuntu_4cpu` availability trial without changing a required PR lane.
That runner remained unassigned for ten minutes in
[trial run 31143192232](https://github.com/character-ai/larch/actions/runs/31143192232),
so it was unavailable to this workflow and does not affect the comparison.

The lint lane may restore a manifest-keyed dependency cache under `target/debug`,
then removes workspace products with `cargo clean --workspace` before a
merge-group candidate can be staged. Pull requests do not publish that target
cache. The coverage execution lane caches only its pruned dependency-only
`target/llvm-cov-target` directory, never broad `target/`.

The current CI floor is 88.000% lines. It is a no-regression floor, not a
chosen repository target. Raise it when coverage improves. Lower it only with
a documented reason and issue. Rust 1.100 stopped counting an executed call as
covering its error-closure and closing-delimiter lines, so keep the floor by
testing real failure paths, not by reformatting code. Coverage excludes
the shared test-support crate, `tests/` and `fixtures/` trees, and build scripts.
Keep that exclusion expression in the CI workflow so the coverage job stays
reproducible.

The Rust suite remains one workspace test lane while it is fast. When it needs
partitioning, shard by Cargo package rather than test-name or source-file
globs. Assign every package to exactly one test shard, keep `--all-features`
and `--locked` on each shard, and retain one unsharded workspace coverage run.
Use recorded CI duration to balance package groups. Keep `rust-gate` as the
stable aggregate check when the internal shard count changes.

`larch test-shard` owns deterministic LPT packing and the literal
single-physical-line `test-harnesses-N:` Makefile grammar. The harness
rebalancer reaches it through `scripts/larch.sh`; any future Rust CI partition
uses the same packer for Cargo package groups.
