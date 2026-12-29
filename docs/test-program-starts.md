# The programs that a test run starts

**Consumer**: larch contributors who lower the number of programs the tests start.

**Contract**: How to count the starts, what the count misses, and the checked-in baseline.

**When to load**: Before you count program starts, or change `crates/larch-test-support/starts/`.

Starting a program is the slowest thing a test does on a managed Mac, so the
number of starts is the main measure of the tests (#10056).

Unit tests of `larch-cli` may start only
[the programs on a list](rust-testing.md#programs-in-unit-tests).

## Count them

On macOS, with nothing else running:

```bash
cargo run -p larch-test-support --bin count-starts -- run target/starts -- \
  cargo test --workspace --all-features --locked --tests --no-fail-fast -- --test-threads 8
```

The folder must be new. The command prints the starts by who asked for them, by
program and by family of tests (the first two modules of a test's name), and
leaves each start as a line of `starts.tsv` in the folder. `count-starts summary
<file>` prints the same again.

A library, `crates/larch-test-support/starts/record.c`, records each start in
the test programs, in `larch` and in an installed `git`. macOS's own programs, such
as `/bin/sh` and `/usr/bin/env`, run without it: System Integrity Protection removes
it, and where that is off, as on GitHub's Macs, they can't load it, so the recorder
never passes it to them. A count is the same on both. So `PATH` begins with a
stand-in for every program on it. It records what these start by name, puts the
library back and becomes the program.

## What the count misses

- What a program of macOS starts by its full path, such as `/usr/bin/true` in a
  script of `/bin/sh`, or without the stand-ins, in a test that replaces `PATH`.
- Cargo's own start of each test program and the few programs of `run-test.sh`
  before it.
- Processes that start no program, such as a subshell.

A start is an executed program, so a script with `#!/usr/bin/env bash` that is
started by its path counts twice: the script, and `bash`. The test is `(no test
known)` where a shell script clears the environment.

A counted run isn't a check of the tests. The tests that compare the whole
environment of a program they start fail in it, since they see the two variables
of the recorder: `DYLD_INSERT_LIBRARIES` and `LARCH_STARTS_TEST`.

`crates/larch-test-support/tests/count_starts.rs` checks the counter against a
known tree of processes.

## The baseline

`crates/larch-test-support/starts/baseline.tsv` holds the last recorded full run.
A change that removes starts records it again. The numbers only go down.
"Tests" are the test programs, with the code of larch that they call without
starting `larch`. The first baseline is higher than the 36,000 starts measured
for epic #10056: that recorder lost what shells start, and each program that was started
with an environment of its own.

## The waits

`crates/larch-test-support/starts/waits.tsv` is the first list of the waits in
the tests, their helpers and their scripts, for #10064: sleeps, polling, time
limits, locks, waits for a child, and checks of how long something took. A change
that converts a family of tests says what became of the waits of that family, and
removes the rows of those that are gone. The list comes from a search for the
calls that wait, so a wait behind a helper's name shows once, at the helper.
It includes the waits in larch's own code that only a test switches on.
