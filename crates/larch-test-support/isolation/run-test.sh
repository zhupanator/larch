#!/usr/bin/env bash
# Cargo starts every Rust test through this runner (.cargo/config.toml).
#
# The test gets a new, empty home, none of the developer's other settings, and a
# PATH that finds a refusing stand-in before any installed vendor CLI. What the test starts inherits all three.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"

# `cargo run` comes here too: the programs it builds stand beside `build`.
if [ -d "$(dirname "$1")/build" ]; then
    exec "$@"
fi

# A live test, run alone and by its own switch, needs the developer's login.
case " $* " in
*" --ignored "*)
    for name in $(compgen -e LARCH_LIVE_ || true); do
        if [ "${!name}" = 1 ]; then
            exec "$@"
        fi
    done
    ;;
esac

# One home a process, by its pid, which `exec` below keeps. The homes of ended
# processes go here, since nothing runs after a test.
homes="${here%/crates/*}/target/test-home"
if [ -L "$homes" ] || { [ -e "$homes" ] && [ ! -d "$homes" ]; }; then
    echo "$homes must be a directory, not a symlink or a file. Remove it." >&2
    exit 1
fi
mkdir -p "$homes"
for home in "$homes"/*; do
    pid="${home##*/}"
    # Only what this runner made: a directory named by a pid.
    case "$pid" in
    *[!0-9]*) continue ;;
    esac
    if [ -L "$home" ] || [ ! -d "$home" ]; then
        continue
    fi
    if [ "$pid" = "$$" ] || ! kill -0 "$pid" 2>/dev/null; then
        rm -rf "$home" || true
    fi
done
mkdir "$homes/$$"

kept=(
    "HOME=$homes/$$"
    "PATH=$here/bin:$PATH"
    # larch names locks and caches in the shared /tmp by the user.
    "USER=larch-test-$$"
    "LOGNAME=larch-test-$$"
    # Tests that run Cargo need the toolchain, which rustup finds by the home.
    "CARGO_HOME=${CARGO_HOME:-${HOME:-}/.cargo}"
    "RUSTUP_HOME=${RUSTUP_HOME:-${HOME:-}/.rustup}"
)
for name in $(compgen -e); do
    case "$name" in
    HOME | PATH | CARGO_HOME | RUSTUP_HOME | *_TOKEN) ;;
    CARGO* | RUST* | LLVM_* | NEXTEST* | __* | PROPTEST_* | LC_* | \
        LANG | TZ | TERM | SHELL | TMPDIR | TMP | TEMP | CI | \
        LARCH_UPDATE_RECORDED_GOLDENS | LARCH_WRITE_V2_BRIEFS)
        kept+=("$name=${!name}")
        ;;
    esac
done
# `count-starts` records each program the test starts (docs/test-program-starts.md).
if [ -n "${LARCH_COUNT_STARTS:-}" ]; then
    kept+=(
        "PATH=$here/bin:$LARCH_COUNT_STARTS/bin:$PATH"
        "DYLD_INSERT_LIBRARIES=$LARCH_COUNT_STARTS/record.dylib"
    )
fi
exec /usr/bin/env -i "${kept[@]}" "$@"
