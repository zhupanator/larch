# Bgjob foreground wait contract

Use this contract for long-running larch helpers that have migrated off Claude background launches.

1. Launch with `LARCH_CLAUDE_PID="$PPID" "${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" bgjob start --step <step> --tmpdir "$TMPDIR" --budget-s <seconds> -- <command...>` from a foreground Bash tool call when the harness has not already exported a durable `LARCH_CLAUDE_PID` / `CLAUDE_PID` / `LARCH_BGJOB_OWNER_PID`. `$PPID` must be the durable agent-session parent, never a nested one-shot wrapper that exits after `STARTED`. The only harness-visible stdout from the launcher is `BGJOB_STATUS=STARTED STEP=<step> PGID=<n>`.
2. If the child writes step result KVs for the orchestrator to consume, pass that merge-input env with `--merge-result-env <path> --reset-merge-result-env`, which empties it once the job's slot is free. A stale env from a prior attempt must never satisfy a fresh wait's required-key gate.
3. Then call `"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" bgjob wait --step <step> --tmpdir "$TMPDIR" --max-wait-s 270` with tool timeout `330000`. Only wait after the matching launch printed `BGJOB_STATUS=STARTED STEP=<step> PGID=<n>`; if the launch did not print that marker, route directly to the step's failure or stall handling instead of waiting. Each wait poll refreshes a session-local wait lease; while that lease is fresh, the daemon will not orphan the child solely because the start-time owner PID exited (#8639).
4. If wait prints `BGJOB_STATUS=WAIT`, including `BGJOB_RECOVERY=retryable`, the next action is another identical `bgjob wait`. A retryable recovery retains its durable registry record and is not terminal `DEAD`. Do not emit prose, read task output, use Monitor, call TaskOutput, or sleep between waits.
5. If wait prints `BGJOB_STATUS=DEAD`, route through the step's existing failure or stall handling. `BGJOB_DIAG=job-replaced` means that the step's job was stopped and started again during the wait, so this wait reports nothing about the new job.
6. If wait prints `BGJOB_STATUS=DONE`, read the full KV block and the result env at `$TMPDIR/bgjob/<step>.result.env` before continuing. The result env is the completion source of truth. Continue normal branch handling only when `BGJOB_RC=0` and the step's required KVs are present in the final wait output and/or result env. Treat `BGJOB_RC=timeout`, `BGJOB_RC=orphaned`, `BGJOB_RC=stopped`, any other non-zero `BGJOB_RC`, or missing required KVs as step failure or stall.

Never treat the `bgjob wait` shell exit code, `BGJOB_STATUS=DONE` alone, launcher stdout, wrapper stdout, or compatibility sidecars as sufficient for continuation.

## Clock and sleep invariant

The daemon measures runtime budgets, owner grace, and wake grace with a
suspend-pausing monotonic clock. It writes `HEARTBEAT_EPOCH` on every monitor
poll. Wall-clock epochs are used only for logs and cross-process TTLs such as
registry-heartbeat staleness and foreground wait-lease freshness.

When a wall-clock jump reveals that the host slept, the daemon refreshes the
registry heartbeat, resets owner validation, and grants one wait-lease window
before it may orphan the child. Advancing the wall clock without advancing the
monotonic clock never spends the runtime budget. A foreground waiter must still
repeat the documented wait command to refresh its lease after resume.

## Stopping a job

To give up a running job, stop it by its step. Never signal its processes by a
number, a name or a pattern:

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" bgjob stop --step <step> --tmpdir "$TMPDIR"
```

Use tool timeout `330000`. It first checks the job's recorded identity, and
signals nothing that it can't verify. Then it ends all the job's processes within
the limits below, and returns once they are confirmed gone.

- `BGJOB_STATUS=STOPPED` with `BGJOB_RC=stopped`: the job was stopped. A
  `bgjob wait` on it, also one that was already running, prints `DONE` with
  `BGJOB_RC=stopped`, which is never a success.
- `BGJOB_STATUS=ENDED`: the job had ended by itself, or did so before the stop
  reached it. Its own result, if it has one, follows and stays as it was.
- `BGJOB_ERROR=stop-unconfirmed`: the stop was asked for, but the end isn't
  proven. Repeat the stop, or wait as usual. Never start a replacement before one
  of them reports the end.
- Any other `BGJOB_ERROR` (exit 2): nothing was signaled. `no-such-job` means that
  this step has neither a job nor a result, and `job-unverifiable` that
  nothing confirms what may still run as this job's. `job-of-another-step` and
  `job-of-another-tmpdir` mean that the registry row found is another job's.

## A repeated `bgjob adapt`

`bgjob adapt` launches a step's job, joins the one that runs, or returns the
result of one that finished. With `--input-fingerprint` it answers only for a job
of the same inputs:

- `BGJOB_ERROR=input-fingerprint-mismatch`: a job of other inputs still has the
  step. Neither its `STARTED` nor its result is yours. Wait for its end, or stop
  it, before you ask again. The result of an ended job of other inputs is cleared,
  and the work starts fresh.
- A job whose daemon died is recovered first. What its worker finished is
  returned, not done again. Work starts fresh only when there is no result to
  return and every process of the old job is proven gone. That is also so with
  `--replace-completed-result`, except that without a fingerprint nothing shows
  whose inputs a recovered result has, so it is replaced.
- `BGJOB_ERROR=registry-recovery-failed`: that recovery could not be finished.
  The step's stderr log says why, and nothing was started.

## Logs of each start

A job writes to `$TMPDIR/bgjob/<step>.stdout.log` and `<step>.stderr.log`, or to
the same names under its `--log-dir`. Each start begins both empty. The logs of
the start before it move to `<step>.stdout.<n>.log` and `<step>.stderr.<n>.log`,
where `1` is the oldest start.

## Teardown limits

On budget expiry, a lost owner or a `bgjob stop` the daemon sends TERM, then KILL to what is
left, in every process group the job started. Most jobs have two seconds
between the two. An `implement-epic land` or `implement-epic review-cli` job has
60 seconds. The time counts once for the whole job, which ends as soon as all
its groups are gone. Until then `bgjob wait` prints `WAIT`. When the daemon itself is dead, the wait does
that stop within its own `--max-wait-s`; the next wait goes on with what is
left of the same time. A wait that finds the daemon dead beside a result prints `DONE` only once its processes are confirmed gone.

`BGJOB_RC=timeout`, `BGJOB_RC=orphaned` and `BGJOB_RC=stopped` mean the processes were confirmed
gone, not that their cleanup succeeded. If that cannot be confirmed, there is
no result: the registry row and the kill log stay, and `bgjob wait` prints
`WAIT` with `BGJOB_RECOVERY=retryable`. It prints the same while the registry
row can't be read. Never start a replacement for a job in
that state.

## Wrapper launch example

```bash
LARCH_CLAUDE_PID="$PPID" "${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" bgjob start \
  --step implement-step5-review \
  --tmpdir "$IMPLEMENT_TMPDIR" \
  --budget-s 21600 \
  --merge-result-env "$IMPLEMENT_TMPDIR/.step-5-review-merge.env" --reset-merge-result-env \
  -- \
  bash "${CLAUDE_PLUGIN_ROOT}/skills/implement/scripts/step-5-review.sh" --tmpdir "$IMPLEMENT_TMPDIR"
```

Expected launcher stdout is exactly one line shaped like:

```text
BGJOB_STATUS=STARTED STEP=implement-step5-review PGID=12345
```

No banner, summary, or extra progress text may be printed by the launcher wrapper.

## Repeated wait example

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" bgjob wait \
  --step implement-step5-review \
  --tmpdir "$IMPLEMENT_TMPDIR" \
  --max-wait-s 270
```

If stdout is:

```text
BGJOB_STATUS=WAIT
ELAPSED_S=270
```

run the same wait command again immediately. Between WAITs: no prose, no Read, no Monitor, no TaskOutput, no sleep, and no alternate progress probe.

## DONE parsing example

A successful wait can print:

```text
BGJOB_STATUS=DONE
BGJOB_RC=0
BGJOB_ELAPSED_S=42
STEP=implement-step5-review
STEP5_REVIEW_STATUS=complete
```

After `DONE`, parse all rows and read `$IMPLEMENT_TMPDIR/bgjob/implement-step5-review.result.env`. The step may continue only when the required step KVs are present and valid. `DONE` plus missing required KVs is a failure or stall path, not success.

## Step 8 handoff carve-out

Do not apply the generic `BGJOB_RC=0` success gate to `ship route-exit`. Step 8 reads the direct ship outcome KVs and numeric driver rc from the bgjob result env. The orchestrator validates those route inputs rather than treating `BGJOB_RC=0` alone as success.

## Failed heartbeats and rows that stay

A daemon that can't write its heartbeat, as on a full disk, notes
`BGJOB_TEARDOWN_CONTEXT=heartbeat-failed` once in the step's stderr log and goes on
watching the job within its budget. It writes again at its next look. A daemon that
lost its registry row still ends its job.

`bgjob reap` removes the rows of ended jobs. For each row that it can't read it prints
`BGJOB_KEPT=<path>: <reason>; <remedy>` and exits 2. When only the session directory
is gone, as after a reboot, it removes the row once every process of the job is
proven gone, and until then keeps it with that line.

## Parallel external lanes

Every concurrent external lane must use a unique `--step` slug, such as `review-codex-1` and `review-cursor-1`. One run and step is one slot. While its job runs, a second `bgjob start` with the same slug fails with `BGJOB_ERROR=slot-occupied` and leaves the job, its logs and its result alone. `slot-unverifiable` means that an earlier job is not proven gone, and `slot-clear-failed` that its registry row could not be removed. Treat each as a failed launch, and never start the work another way.
