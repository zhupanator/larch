#!/usr/bin/env bash
# Sourced by the shell harnesses that put a fake program on a path. The same as
# `write_program` of crates/larch-test-support/src/filesystem.rs.

write_program_here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"

# write_program <path>: install the script on the input as a program.
#
# macOS checks each new executable file when it first runs, and that is slow. So
# the name is a hard link to one shared, read-only script for each interpreter,
# and the script's own text is beside it, in `<path>.text`. Never write through
# the link, and never copy it without the text.
write_program() {
    local path="$1" text interpreter shared script staged
    IFS= read -r -d '' text || true
    interpreter="${text%%$'\n'*}"
    [[ "$interpreter" == '#!'* ]] || {
        echo "write_program: $path has no '#!' line" >&2
        return 1
    }
    # On macOS `/bin/sh` only starts the shell that this link names, Bash in
    # this mode by default, and that takes longer than Bash itself.
    if [[ "$interpreter" == '#!/bin/sh' && /private/var/select/sh -ef /bin/bash ]]; then
        interpreter='#!/bin/bash --posix'
    elif [[ "$interpreter" == '#!/usr/bin/env bash' && -x /bin/bash ]]; then
        # The same shell without the start of `env`.
        interpreter='#!/bin/bash'
    fi
    script="$interpreter"$'\n'"$(<"$write_program_here/shared-program.txt")"
    shared="${write_program_here%/crates/*}/target/shared-programs/${interpreter//[!A-Za-z0-9]/-}"
    if [[ ! -x "$shared" || "$(<"$shared")" != "$script" ]]; then
        mkdir -p "${shared%/*}"
        # A name of its own: calls in parallel subshells have the same `$$`.
        staged="$(mktemp "$shared.XXXXXX")"
        printf '%s\n' "$script" >"$staged"
        chmod 555 "$staged"
        mv -f "$staged" "$shared"
    fi
    printf '%s' "$text" >"$path.text"
    if [[ ! "$path" -ef "$shared" ]]; then
        # Another file system takes a copy.
        ln -f "$shared" "$path" 2>/dev/null || cp -f "$shared" "$path"
    fi
}
