#!/usr/bin/env bash
# Parallel shellcheck wrapper for the local pre-commit hook.
# Consumes filename arguments from pre-commit (via $@) and runs
# Invokes shellcheck -x on each file in parallel (one process per file).
# The hook runs in a pre-commit-managed Python env whose dependencies
# include shellcheck-py==0.10.0.1, so `shellcheck` on PATH inside the hook
# env resolves to the pinned 0.10.0 binary.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"

# The one parser of the inventory, built alone in a fraction of a second, so
# the hook needs no built larch. CI's shellcheck job builds the same reader.
# Its failure, or a failed build of it, fails the hook.
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
rustc --edition=2024 --crate-name larch_residual_bash_paths \
  "$REPO_ROOT/crates/larch-harness-mark/src/residual_bash_main.rs" -o "$scratch/reader"
"$scratch/reader" --root "$REPO_ROOT" >"$scratch/paths"

selected=()
while IFS= read -r -d '' rel; do
  if [ "$#" -eq 0 ]; then
    selected+=("$REPO_ROOT/$rel")
    continue
  fi
  for argument in "$@"; do
    if [ "${argument#"$REPO_ROOT"/}" = "$rel" ]; then
      selected+=("$argument")
      break
    fi
  done
done <"$scratch/paths"
if [ "${#selected[@]}" -eq 0 ]; then
  exit 0
fi
set -- "${selected[@]}"

if ! command -v shellcheck >/dev/null 2>&1; then
  echo "pre-commit-shellcheck.sh: shellcheck binary not found on PATH" >&2
  echo "  expected: shellcheck-py-bundled binary inside the pre-commit hook env" >&2
  echo "  if running outside pre-commit: install via apt-get install shellcheck (Linux) or brew install shellcheck (macOS)" >&2
  exit 1
fi

# Portable CPU count: nproc (Linux), sysctl (macOS), getconf, fallback 1.
max_parallel="$(nproc 2>/dev/null \
              || sysctl -n hw.ncpu 2>/dev/null \
              || getconf _NPROCESSORS_ONLN 2>/dev/null \
              || echo 1)"
# Defensive clamp: xargs -P 0 is implementation-defined.
[ "${max_parallel:-0}" -ge 1 ] 2>/dev/null || max_parallel=1

# NUL-delimited paths to handle filenames with spaces; -- guards against
# any leading-dash filename being misinterpreted as a shellcheck option.
# xargs exits non-zero if any child failed -> we propagate that exit.
# SC2329: shellcheck 0.11.0 warns on functions "never invoked" — false positive
# for trap handlers and functions called via sourced/inherited envs.
printf '%s\0' "$@" | xargs -0 -n 1 -P "$max_parallel" shellcheck -x --exclude=SC2329 --
