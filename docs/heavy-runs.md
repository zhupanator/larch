# Heavy runs on a Mac

For people and agents who develop larch on a Mac. A heavy run is a whole test
binary, a suite, a benchmark, a loop of test runs, or the deletion of large
folders. Start each one like this, whatever it is for:

```bash
make heavy NAME=unit RUN='cargo test -p larch-cli --lib -- --test-threads 8'
make heavy NAME=again LIMIT=60 RUN='for i in 1 2 3 4 5; do cargo test -p larch-cli one_test || exit 1; done'
make heavy NAME=clean-old CLEAN=1 RUN='rm -rf target/debug/incremental'
```

`NAME` is made of `a-z`, `0-9` and `-`. `LIMIT` stops the run after so many
seconds. `CLEAN=1` is for a run that only deletes. It goes before all but the
repair of a red `main`, and is stopped after about 60 s, or after `LIMIT` if
that is shorter. A deletion that is asked again goes on with what is left. Write
a `$` in `RUN` as `$$`, since Make reads it first.

## Why

macOS has one service that notes every file change, `fseventsd`. Twice it began
to take memory without end after days of heavy test runs, and only a restart of
the Mac helped, which ends all sessions. The likely cause is the sum of all file
changes since the last restart, not one run. This is a guess that fits reports by
others; Apple has not confirmed it (#10207).

## What the command does

- It takes its turn in the queue of `make validate`, so one heavy thing runs on
  the Mac at a time, over all clones and sessions. Without `CLEAN=1` it goes after
  the validations and quick runs, and after 30 minutes of waiting no later one goes
  before it, but for the urgent ones, and a validation if the last turn was a heavy
  run's. See [the
  order](validate.md#one-at-a-time).
- It tells the state of `fseventsd` at the start and at the end, and never refuses
  or stops a run because of it: the service breaks down slowly, which leaves time
  for a restart. It advises to restart the Mac from 80 million context switches on,
  and warns from 60 MB of resident memory (RSS) on. A healthy one has 5 to 20 MB. It
  also says when it can't read them. Only without `ps`, which shows what runs, it
  starts nothing.
- It stops its own programs, and nothing else, when `LIMIT` is over, or when the
  command itself is ended, by Ctrl-C say. It looks every 5 s. A run that took over a second longer than `LIMIT` is no
  pass, also when it ended by itself.
- It says what the run cost, and adds that line to
  `~/.cache/larch-validate/fseventsd.log`, where validations write theirs.
- The programs don't see the caller's `LARCH_*`, `CARGO_*`, `RUST*` and similar
  settings, as in a validation. Put a setting into `RUN`: `RUN='RUST_LOG=debug cargo ...'`.
- It needs no root rights. On Linux it only runs the command.

Both figures stand in `crates/larch-validate/src/fsevents.rs`. They are guesses
until the cost of our runs is measured.

`make validate` and `make validate-quick` don't go through it. Both have a
place in the same queue and a memory guard of their own. A quick run of a
branch from before that (#10357) knows no queue, and runs beside a heavy run.
Never put `make validate-wait` into `RUN`, nor `make validate-quick` of a clone
from before this section: they would wait for the run, and the run for them.

## Smaller commands that compile or test

`make quick RUN='cargo test ...'` runs a command in a shared turn: up to four
such commands and quick runs go together, and nothing else beside them. It
shows the output of the command. The command keeps the caller's settings, but
gets no credentials. It is stopped after 15 minutes: start what takes longer with `make
heavy`. `REPAIR=1` and `ASAP=1` go with it as with `make
validate-quick`. Run it as a background job: the wait can take many minutes.

A single `cargo test`, without quotes or anything else of the shell, goes on from what
`make validate-quick` has built, if it has `--all-features` too. A plain `cargo test`
outside of `make` can't: it compiles larch's crates once more, see `docs/validate.md`.

These take their turn by themselves:

| Turn | Targets |
|---|---|
| Shared | `make rust-lint`, `rust-clippy`, `rust-build`, and each `test-*` target that calls Cargo |
| Heavy, without a limit | `make rust-test`, `make test-harnesses` with all shards |

- What runs inside a turn asks for no other one. `LARCH_TURN` tells it to `make`,
  and the queue finds it by the programs that a run has started.
- Linux and GitHub ask for no turn.
- `make release-driver` and `make rebalance-tests` never wait for a turn, so that a
  release doesn't either.
- `make rust-check`, `checks run-relevant`, the commit hooks and the linters without
  Rust take no turn.
- Options such as `-j` don't reach the shards of `make test-harnesses`. With them:
  `make heavy NAME=harnesses RUN='make -j20 test-harnesses'`.

## Rules

1. Don't go round the command. Light work needs none: single tests, Clippy, builds.
2. Whole suites belong to CI. On the Mac run the tests that your change touches.
3. Say beforehand what a run is to decide, and stop when it is decided. Look into
   the log first: the figure may be there already.
4. For a loop, name the few tests it is about. Do 5 rounds, read their cost, and
   then decide on more.
5. Compare counts, such as started programs or opened files, before times. A
   count needs one run.
6. Use one clone and its `target` again and again. Delete large folders just
   before a restart of the Mac.
7. When a run warns of the service, tell the operator that a restart is needed.
   Heavy runs can go on until then. Waiting has not helped, and no load cures it.
