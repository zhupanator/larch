#!/usr/bin/env bash
# Parallel bash -n (syntax-check) wrapper for the pre-commit hook.
# Receives filenames from pre-commit and runs bash -n on each in parallel.
# On macOS /bin/bash is 3.2.57, so this doubles as a bash 3.2 parser check
# for developers on Mac; on Linux it uses whatever bash is on PATH.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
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

max_parallel="$(nproc 2>/dev/null \
              || sysctl -n hw.ncpu 2>/dev/null \
              || getconf _NPROCESSORS_ONLN 2>/dev/null \
              || echo 1)"
[ "${max_parallel:-0}" -ge 1 ] 2>/dev/null || max_parallel=1

printf '%s\0' "$@" | xargs -0 -n 1 -P "$max_parallel" bash -n --
