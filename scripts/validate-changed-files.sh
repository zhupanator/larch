#!/usr/bin/env bash
# validate-changed-files.sh — Print the files that this branch and the working
# tree change against origin/main, new files included and deleted ones left out.
# `make validate-quick` gives them to the linters before anything is compiled.
set -euo pipefail

base="$(git merge-base origin/main HEAD)"
{
  git diff --name-only --no-renames --diff-filter=d "$base"
  git ls-files --others --exclude-standard
} | sort -u
