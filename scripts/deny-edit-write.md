# `deny-edit-write.sh` contract

`scripts/deny-edit-write.sh` is the fail-closed PreToolUse shim for the Rust-owned `hook deny-edit-write <token>` command. It forwards stdin through `scripts/larch.sh` with `LARCH_BOOTSTRAP_NO_INSTALL=1`. A missing launcher, unavailable verified binary, or nonzero Rust command emits the fixed deny envelope and exits zero; hooks never download or install an executable. The launcher's exit 97 (no executable for this plugin version) still denies, but the reason names the `scripts/larch.sh --version` repair, as described in `block-submodule-edit.md`.

## Activation gate

The Rust owner checks `${XDG_CACHE_HOME:-${HOME:-}/.cache}/larch/deny-edit-write-active` before reading stdin. A fresh regular sentinel named `<token>-*` activates one of these recognized tokens: `research`, `audit-epic`, `audit-epic-run`, `file-bug`, `debate`, `triage`, or `epic`. A name belongs to the longest recognized token it starts with, so `audit-epic-run-<pid>` does not activate `audit-epic`. The TTL is 360 minutes. The suffix is diagnostic only; activation does not correlate parent PIDs.

`session write-hook-on --skill <token> --pid "$PPID"` writes the sentinel for `/audit-epic`, `/audit-epic-run`, `/epic`, `/file-bug`, `/research` and `/triage`, and `session setup --deny-edit-write` for `/debate`. The pid is the Claude process's, which a child process can't find by itself. For `/file-bug` and `/triage` the same command makes the scratch directory below `/tmp`, and leaves none when the hook stays off. `session write-hook-off --skill <token> --sentinel <path>` removes only a sentinel of its own token, and then the directory given as `--dir`. Either failure is the command's exit status.

A missing or unreadable activation directory, stale sentinel, missing token, or unrecognized token is inactive. An inactive Rust command exits zero with empty stdout. The shim fallback denies because delegation failure cannot prove that the token is inactive.

## Active scratch enforcement

An active call is allowed only when `tool_input.file_path` or `tool_input.notebook_path` resolves to an absolute path under canonical `/tmp` or the existing larch cache `sessions/` root. Missing or malformed input, a relative path, traversal outside an allowed root, a symlink cycle, or a resolution failure denies.

Allow emits no stdout. Deny emits one byte-stable `hookSpecificOutput` JSON envelope with a fixed reason and exits zero. The Rust owner does not depend on `jq`. Migrated regression cases in `crates/larch-cli/src/hook_commands.rs` cover activation, token isolation, freshness, NotebookEdit fallback, canonical containment, traversal, symlinks, and exact serialization.
