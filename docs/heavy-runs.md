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
- It starts nothing when `fseventsd` has 200 MB of resident memory (RSS) or more,
  or 80 million context switches since it started, or can't be read. It says
  which. A healthy one has 5 to 20 MB.
- It stops its own programs, and nothing else, when `fseventsd` has more than
  200 MB, when `LIMIT` is over, or when the command itself is ended, by Ctrl-C
  say. It looks every 5 s. A run that took over a second longer than `LIMIT` is no
  pass, also when it ended by itself.
- It says what the run cost, and adds that line to
  `~/.cache/larch-validate/fseventsd.log`, where validations write theirs.
- The programs don't see the caller's `LARCH_*`, `CARGO_*`, `RUST*` and similar
  settings, as in a validation. Put a setting into `RUN`: `RUN='RUST_LOG=debug cargo ...'`.
- It needs no root rights. On Linux it only runs the command.

The limits stand in `crates/larch-validate/src/fsevents.rs`. They are guesses
until the cost of our runs is measured.

`make validate` and `make validate-quick` don't go through it. Both have a place
in the same queue and a memory guard of their own. A quick run of a branch from
before that (#10357) knows no queue, and runs beside a heavy run. Never put
`make validate-quick` or `make validate-wait` into `RUN`: they would wait for
the run, and the run for them.

## Rules

1. Don't go round the command, and don't work round a refusal. Light work can go
   on: single tests, Clippy, builds.
2. Whole suites belong to CI. On the Mac run the tests that your change touches.
3. Say beforehand what a run is to decide, and stop when it is decided. Look into
   the log first: the figure may be there already.
4. For a loop, name the few tests it is about. Do 5 rounds, read their cost, and
   then decide on more.
5. Compare counts, such as started programs or opened files, before times. A
   count needs one run.
6. Use one clone and its `target` again and again. Delete large folders just
   before a restart of the Mac.
7. When the service is unwell, stop heavy runs and tell the operator that a
   restart is needed. Waiting has not helped, and no load cures it.
