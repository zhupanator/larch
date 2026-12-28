---

# larch-run-lifecycle: shared-v1 skill=pause
name: pause
description: Use when the operator wants to pause a live /design session and save resumable state to the issue.
---

**MANDATORY: Follow the complete shared lifecycle contract in `${CLAUDE_PLUGIN_ROOT}/skills/shared/run-lifecycle.md` with declared skill `pause`.**

# /larch:pause

**MANDATORY: READ ENTIRE FILE before composing user-facing prose: `${CLAUDE_PLUGIN_ROOT}/skills/shared/readability-style.md`.**

Pause a running `/design` session on this Claude PID. Takes no arguments.

## Verification

The command finds the session, saves it, and reports in one line. Exit 0 with
`✅` is the only success for a live session; the line names the saved `STEP` and
`RUN_ID`. A failed save prints the helper's `ERROR=` token and exits non-zero.
When no live `/design` env is present, the command prints the "nothing to pause"
line and exits 0 without saving anything.

Run this single foreground Bash block, then verify its exit status and its line
before you say that the session is paused:

```bash
"${CLAUDE_PLUGIN_ROOT}/scripts/larch.sh" design pause-current --claude-pid "$PPID"
```
