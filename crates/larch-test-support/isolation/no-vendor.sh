#!/usr/bin/env bash
# no-vendor.sh <command> [<argument>...]: run a shell harness, and fail when it
# starts an installed vendor program.
#
# The programs that tell of it lie outside the harness's own isolation: it finds
# them only when that isolation has a hole.
set -euo pipefail

here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"
installed="$(mktemp -d "${TMPDIR:-/tmp}/no-vendor.XXXXXX")"
trap 'rm -rf -- "$installed"' EXIT
for vendor in "$here"/bin/*; do
    program="$installed/${vendor##*/}"
    cat >"$program" <<'EOF'
#!/bin/sh
echo "${0##*/} $*" >>"${0%/*}/started"
EOF
    chmod +x "$program"
done

status=0
PATH="$installed:$PATH" "$@" || status=$?
if [ -e "$installed/started" ]; then
    echo "$* started an installed vendor program:" >&2
    cat "$installed/started" >&2
    [ "$status" -ne 0 ] || status=1
fi
exit "$status"
