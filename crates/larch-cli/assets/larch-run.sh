#!/usr/bin/env bash
set -uo pipefail

IMPLEMENT_TMPDIR="${IMPLEMENT_TMPDIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)}"
export IMPLEMENT_TMPDIR

# shellcheck source=/dev/null
[ -z "${CLAUDE_PLUGIN_ROOT:-}" ] && [ -f "$IMPLEMENT_TMPDIR/plugin-root.env" ] && . "$IMPLEMENT_TMPDIR/plugin-root.env"
[ -z "${CLAUDE_PLUGIN_ROOT:-}" ] && [ -f "$IMPLEMENT_TMPDIR/session-env.sh" ] && CLAUDE_PLUGIN_ROOT=$(awk 'BEGIN{p="LARCH_CLAUDE_PLUGIN_ROOT="} index($0,p)==1{print substr($0,length(p)+1); exit}' "$IMPLEMENT_TMPDIR/session-env.sh" 2>/dev/null || true)
export CLAUDE_PLUGIN_ROOT

[ -n "${CLAUDE_PLUGIN_ROOT:-}" ] || { printf '%s\n' 'larch-run.sh: CLAUDE_PLUGIN_ROOT could not be resolved' >&2; exit 2; }
[ "${1:-}" = "--print-plugin-root" ] && { printf '%s\n' "$CLAUDE_PLUGIN_ROOT"; exit 0; }
[ "$#" -ge 1 ] || { printf '%s\n' 'larch-run.sh: missing relative script path' >&2; exit 2; }

script=$1
shift
case "$script" in
  /*|*..*) printf '%s\n' "larch-run.sh: invalid relative script path: $script" >&2; exit 2 ;;
esac

case "$script" in
  *.sh) exec "$CLAUDE_PLUGIN_ROOT/$script" "$@" ;;
  *) printf '%s\n' "larch-run.sh: unsupported script target: $script" >&2; exit 2 ;;
esac
