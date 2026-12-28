# test-implement-fence-shape.sh

Structural harness for `/implement` prompt Bash fences. It parses `skills/implement/SKILL.md` and fails when a Bash fence drifts away from an intentional launcher shape.

## Invariants

- Exactly two fences run before the launcher exists. Each holds exactly one command, called through `${CLAUDE_PLUGIN_ROOT}`, with no guard, export or control logic:
  - the single Preflight `scripts/larch.sh implement preflight` helper fence;
  - Step 0 initial bootstrap.

The dirty-tree recovery resume fence is the only Bash fence of `skills/implement/references/bootstrap-recovery.md`, one line through `$IMPLEMENT_TMPDIR/larch-run.sh`. The `pr closes-issue` pin fence moved to `skills/implement/references/extracted-script-registry.md`.
- The Preflight helper replaces the two prior direct `plan-block read` anchors.
- The `preflight-helper` fence passes `--repo "${UPSTREAM_REPO:-}"` and `--force-requested "${force_requested:-false}"` always; the command takes an empty `--repo` as none.
- The helper is invoked through `"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" implement preflight`.
- Direct Preflight `plan-block read` and `gh issue view` Bash fences are forbidden, whichever entrypoint spells the command.
- Every post-Step-0 fence is exactly one nonblank, noncomment physical line.
- Step 0 initial and resume fences carry a `LARCH_CLAUDE_PID="$PPID"` environment-prefix assignment so the PID-keyed launcher matches later Bash-tool `$PPID` values.
- The harness expects the numbers of pre-bootstrap and launcher fences in `EXPECTED_OLD` and `EXPECTED_NEW` (Step 1.r is represented by the Step 0 bootstrap fence and Step 7.r by the Step 6 composite instead of their own prompt-side fences; legacy `step-0-degraded-gate.sh` is not an active Step 0 fence).
- Post-Step-0 fences call `"$HOME/.cache/larch/sessions/implement-run-$PPID.sh" <repo-relative target> ...`; Step 16-17 reaches the Rust command through `scripts/larch.sh` in the same shape.
- Launcher targets must be repo-relative and must not contain `..`.
- Telemetry-only fences (`scripts/larch.sh timing telemetry-mark`, token/timing ledgers, token/timing reports) are banned; wrappers own telemetry internally.
- Inline `session read-key` calls are banned from SKILL.md fences.
- The `reship` and `ci-fix` Step 8+ branches must run `ship pre-fix-rebase` before stale-handoff clear or the ci-fixer subagent loop, except the documented phase14 continuation skip.
- The harness retains fail-closed launcher checks if a legacy `.py` target reappears; no active `/implement` fence uses one.
- Rust bootstrap coverage pins generated `larch-run.sh` `.sh` and `.py` argv passthrough, invalid-target rejection, and `--print-plugin-root` resolution through both `plugin-root.env` and `session-env.sh`.
- Session-lifecycle coverage separately owns the PID-keyed `implement-run-$PPID.sh` stable-runner contract.

## Caller

`make test-implement-fence-shape` and the `test-harnesses-N` shard in `Makefile`.
