# scripts/pre-commit-shellcheck.sh - contract

## Purpose

`scripts/pre-commit-shellcheck.sh` is the parallel shellcheck wrapper invoked by the local `shellcheck` pre-commit hook in `.pre-commit-config.yaml`. It replaces the upstream `shellcheck-py` hook to reduce wall-clock from about 21s to about 6s on 4-core runners. The engine binary is still `shellcheck-py==0.10.0.1`, pinned via `additional_dependencies` on the local hook, so per-file behavior matches the prior pinned hook.

## Invariants

- Of the files pre-commit passes, checks those of `scripts/residual-bash-paths.txt`.
- Always passes `-x` to shellcheck, matching the prior `args: [-x]` follow-source semantics required for scoped `--files` runs per release notes #178.
- With no arguments, checks every file of the inventory.
- Fails when `rustc` can't build the inventory's reader or the reader refuses the inventory. It never passes without having read it.
- Forwards filenames as NUL-delimited records via `printf '%s\0' | xargs -0`.
- Uses portable CPU-count fallback order: `nproc`, `sysctl -n hw.ncpu`, `getconf _NPROCESSORS_ONLN`, then `1`, with a defensive clamp to `>= 1`.
- Fails fast with a directive message if shellcheck is missing on PATH.
- Exits non-zero if any shellcheck invocation fails.

## Callers

- `.pre-commit-config.yaml` `repo: local` `id: shellcheck` hook (`entry: scripts/pre-commit-shellcheck.sh`).
- Indirectly: `make shellcheck`, `make lint`, `pre-commit run shellcheck`, `scripts/larch.sh checks run-relevant --site <site> --tmpdir <tmpdir>`, and the GitHub Actions `shellcheck` job.

## Edit-in-sync rules

- Changing `-x` semantics, file-selection assumptions, or the parallelism scheme requires updating this file, the hook stanza in `.pre-commit-config.yaml`, the shellcheck CI job in `.github/workflows/ci.yaml`, and `docs/linting.md`.
- `larch lint` is a Rust workspace command; do not add another runtime dependency when editing shellcheck hook dependencies.
- shellcheck-py pin: bumping `shellcheck-py==0.10.0.1` requires updating `.pre-commit-config.yaml` (`additional_dependencies` on the local shellcheck hook). The wrapper itself is version-agnostic; bumps should be validated by running the wrapper against `main` before merging.

## Local test wiring

- `pre-commit run shellcheck --all-files`
- `pre-commit run shellcheck --files <some.sh>`
- `time make shellcheck`

All three should pass on a clean tree. `time make shellcheck` should be substantially faster than the prior upstream `shellcheck-py` run.

## E3 residual scope

This check reads the residual Bash manifest through its one parser, `crates/larch-harness-mark/src/residual_bash_main.rs`, which it builds with `rustc` for each run, as the `shellcheck` CI job does. It needs no built larch. The manifest covers kept hooks, linters, thin wrappers, `scripts/sleep-seconds.sh`, manifest-listed includes when present, and residual harnesses. Terminal shared libraries and retired non-thin helpers are out of scope.

This wrapper is developer and CI tooling, not a runtime-projection file. Its only requirement past the hook's own is `rustc`.
