# scripts/pre-commit-bash-syntax.sh - contract

## Purpose

`scripts/pre-commit-bash-syntax.sh` is the parallel `bash -n` (syntax-check)
wrapper invoked by the `bash-syntax-check` pre-commit hook in
`.pre-commit-config.yaml`. On macOS `/bin/bash` is 3.2.57 (Apple's GPLv2-frozen
system bash), so the hook doubles as a bash 3.2 parse-time check for Mac
developers. On Linux the system bash (5.x) catches generic syntax errors.

## Invariants

- Of the files pre-commit passes, checks those of `scripts/residual-bash-paths.txt`.
- With no arguments, checks every file of the inventory.
- Fails when `rustc` can't build the inventory's reader or the reader refuses the inventory. It never passes without having read it.
- Forwards filenames as NUL-delimited records via `printf '%s\0' | xargs -0 -n 1`.
- Uses portable CPU-count fallback order: `nproc`, `sysctl -n hw.ncpu`, `getconf`, then `1`.

## Callers

- `.pre-commit-config.yaml` `repo: local` `id: bash-syntax-check` hook (`entry: scripts/pre-commit-bash-syntax.sh`).
- Indirectly: `make lint`, `pre-commit run bash-syntax-check`, `scripts/larch.sh checks run-relevant --site <site> --tmpdir <tmpdir>`, and the GitHub Actions `lint-local` job.

## Edit-in-sync rules

- Keep the `xargs -P` / `-n 1` pattern in sync with `scripts/pre-commit-shellcheck.sh`.
- Agent-lint G010 is the authoritative Bash 3.2 portability gate; this hook continues to catch generic parser errors at commit time.

## E3 residual scope

This check reads the residual Bash manifest through its one parser, `crates/larch-harness-mark/src/residual_bash_main.rs`, which it builds with `rustc` for each run, as the `shellcheck` CI job does. It needs no built larch. The manifest covers kept hooks, linters, thin wrappers, `scripts/sleep-seconds.sh`, manifest-listed includes when present, and residual harnesses. Terminal shared libraries and retired non-thin helpers are out of scope.

This wrapper is developer and CI tooling, not a runtime-projection file. Its only requirement past the hook's own is `rustc`.
