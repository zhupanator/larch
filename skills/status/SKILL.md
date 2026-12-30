---

# larch-run-lifecycle: shared-v1 skill=status
name: status
description: "Use when checking larch plugin health: reports the current larch version and checks availability of external vendor tools (Codex and Cursor) using the same probe machinery as /implement."
allowed-tools: Bash
---

**MANDATORY: Follow the complete shared lifecycle contract in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-lifecycle.md` with declared skill `status`.**

# status

**MANDATORY: READ ENTIRE FILE before composing user-facing prose: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**

Print the current larch version and health status of external vendor tools (Codex and Cursor). Uses the same probe machinery as `/implement` Step 0 through `status check`: binary/runtime probes, then degraded-tools classification of each vendor as `ok`, `binary-missing`, or `probe-failed`. When a vendor probe is `ok`, also resolves that vendor's pinned model ids against the vendor's live model list (Cursor via `cursor agent models`; Codex reports `unverifiable` because it has no model-list surface).

<!-- step:1 — Run status check -->

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" status check
```

Parse all KV pairs from stdout without `eval`/`source`. Extract at minimum:
`LARCH_PLUGIN_VERSION`, `CODEX_STATE`, `CURSOR_STATE`, `CODEX_BINARY_FOUND`,
`CURSOR_BINARY_FOUND`, `CODEX_PRESENT`, `CURSOR_PRESENT`, `DEGRADED`, the
optional `CODEX_PROBE_DETAIL`, plus model-pin keys `CURSOR_MODEL_PINS`,
`CODEX_MODEL_PINS`, and optional `CURSOR_MODEL_PIN_DETAIL` /
`CODEX_MODEL_PIN_DETAIL`. Retain `RUN_LOG_STORAGE`,
`RUN_LOG_STORAGE_REASON`, and `STORAGE_PREFLIGHT` from the shared lifecycle
start.

Then inspect the configured accounts, which changes nothing:

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" accounts check
```

Then name the local patched copies, which changes nothing:

```bash
# lint-consecutive-bash: ok each command's failure is reported on its own line
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" patch list
```

<!-- step:2 — Render and report -->

Render a human-readable status report using the parsed values:

- **Version**: `LARCH_PLUGIN_VERSION`
- **Local patch**: when `LARCH_PATCH_ID` is present, print `running the local patched copy <LARCH_PATCH_ID> of <LARCH_PLUGIN_VERSION>`
- **Install for the home directory**: for each `LARCH_HOME_INSTALL_REPAIR` line, print `larch is installed a second time, for your home directory as a project. Repair it in a terminal:` and the value as a command. Don't run it.
- **Launcher that starts in the home directory**: for each `LARCH_LAUNCHER_STARTS_AT_HOME` line, print `~/.local/bin/<value> may still start in your home directory. Run /upgrade-larch; if it says the launcher was left alone, delete it and run larch-accounts setup.`
- **Patched copies**, from `patch list`: omit when it printed nothing. Otherwise one line for each `patch` with its base version and folder, and its `fix` rows: `included` in this release, or `unknown` with the regression test to run before leaving the copy. Give an `unusable` copy's reason. If the command fails, print its message here.
- **Run-log storage**: when `RUN_LOG_STORAGE=disabled`, print `Run-log storage: disabled (<RUN_LOG_STORAGE_REASON>)`, and for reason `environment-unset` add `; logs stay on this machine`. Print `Run-log storage: accessible` only when `RUN_LOG_STORAGE=enabled` and `STORAGE_PREFLIGHT=ok`.
- **Codex**: translate `CODEX_STATE` — `ok` → `ok`; `binary-missing` → `binary not found on PATH`; `probe-failed` with `CODEX_PROBE_DETAIL` → render that detail; other `probe-failed` → `binary found but runtime probe failed`; `unknown` → `probe did not run`
- **Cursor**: same translation using `CURSOR_STATE`
- **Cursor model pins** (when `CURSOR_MODEL_PINS` is present): `ok` → `model pins: ok`; `unknown-id` → `model pin unknown: <CURSOR_MODEL_PIN_DETAIL>` (names the id and owning config constant); `list-failed` → `model list failed: <CURSOR_MODEL_PIN_DETAIL>`; `unparseable` → `model list unparseable`; `skipped` → omit (vendor probe was not `ok`)
- **Codex model pins** (when `CODEX_MODEL_PINS` is present): `unverifiable` → `model pins: unverifiable (no model-list surface)`; `skipped` → omit; never treat silence as success
- **Accounts**, from the `accounts` of the JSON report of `accounts check`: omit when it is empty. When every one is `usable` and none has `repair`, print `accounts: ok`. Otherwise print one line for each other login, `<label> <name>: <state>`, and `Run /larch-accounts to repair them.` If the command fails, print its message as the accounts' line. Never start a repair here.

Model-pin non-ok states are soft health lines only: do not abort `/status` for them, and do not treat them as vendor `DEGRADED` by themselves.

When `DEGRADED=true`, append a brief note based on vendor availability: if exactly one vendor is unavailable, `/implement` requires explicit operator confirmation and then continues with that external dropped from the reduced panel; if both vendors are unavailable, `/implement` hard-fails until at least one vendor is fixed.

If the script exits non-zero, surface the error message and do not invent status values.
