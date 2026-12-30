#!/usr/bin/env bash
# Cargo starts every Rust test through this runner (.cargo/config.toml).
#
# The test gets a new, empty home, none of the developer's other settings, and a
# PATH that finds a refusing stand-in before any installed vendor CLI. What the test starts inherits all three.
set -euo pipefail

# What this starts is paid for once a test under nextest, so it starts only
# `mkdir` and `env`, and `rm` for what an ended run left.
here="$(cd "${BASH_SOURCE[0]%/*}" && pwd -P)"

# `cargo run` comes here too: the programs it builds stand beside `build`.
case "$1" in
*/*) beside="${1%/*}" ;;
*) beside=. ;;
esac
if [ -d "$beside/build" ]; then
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

# One home a process, `<pid>-<random>`: `exec` below keeps the pid. Nothing runs
# after a test, so the first process of a run removes the homes of ended
# processes, and `run-test.sh --clean` does the same after the last. The empty
# folder `<pid>`, by the pid of the Cargo process that started this, says that
# the run has cleaned.
homes="${here%/crates/*}/target/test-home"
if [ -L "$homes" ] || { [ -e "$homes" ] && [ ! -d "$homes" ]; }; then
    echo "$homes must be a directory, not a symlink or a file. Remove it." >&2
    exit 1
fi

# The folders that the tests make, one a process, beside other temporary folders
# and so outside the checkout. They hold many files, and each costs time to
# delete: so a later run removes them, and nobody waits for that.
folders="${TMPDIR:-/tmp}"
folders="${folders%/}/larch-test-runs-$UID"
if [ ! -d "$folders" ]; then
    mkdir -m 700 "$folders" 2>/dev/null || true
fi
if [ -L "$folders" ] || [ ! -d "$folders" ] || [ ! -O "$folders" ]; then
    echo "$folders must be a directory of your own, not a symlink or a file. Remove it." >&2
    exit 1
fi

# Before #10179 the mark `$1` held the homes of its run, by their pids.
holds_a_live_test() {
    local home
    for home in "$1"/[0-9]*; do
        if [ -d "$home" ] && kill -0 "${home##*/}" 2>/dev/null; then
            return 0
        fi
    done
    return 1
}

# Remove the folders of ended processes in this directory: `<pid>-<number>`, and
# with $1 `marks` also `<pid>`. The number makes the first name one of its own: a
# new process with the pid of an ended one has another folder. The second is a
# mark alone: without it a run only cleans twice.
remove_ended() {
    local folder ended=()
    for folder in [0-9]*; do
        case "$folder" in
        *[!0-9-]* | *- | *-*-*) continue ;;
        *-*) ;;
        *)
            if [ "$1" != marks ] || [ -L "$folder" ] || kill -0 "$folder" 2>/dev/null ||
                holds_a_live_test "$folder"; then
                continue
            fi
            ;;
        esac
        if [ -d "$folder" ] && [ ! -L "$folder" ] && ! kill -0 "${folder%-*}" 2>/dev/null; then
            ended+=("$folder")
        fi
    done
    # In parts, since a command line has a limit.
    while [ "${#ended[@]}" -gt 0 ]; do
        rm -rf "${ended[@]:0:500}" || true
        ended=("${ended[@]:500}")
    done
}

# It goes on from inside the directory, which must be the user's alone: then
# nobody can put another in its place.
remove_ended_folders() {
    cd -P "$folders"
    [ -O . ] && [ -n "$(find . -maxdepth 0 -perm 0700)" ] || return 0
    remove_ended folders
}

# The folders go in a process that is no child of the test.
remove_ended_runs() {
    if [ -d "$homes" ]; then
        (cd -P "$homes" && remove_ended marks)
    fi
    (remove_ended_folders </dev/null >/dev/null 2>&1 &)
}

if [ "$1" = --clean ]; then
    remove_ended_runs
    exit 0
fi
# For a validation, which has time for it before its tests and wants it in no
# test's process group: here the folders are gone at the end.
if [ "$1" = --clean-folders ]; then
    remove_ended_folders
    exit 0
fi

cleaned="$homes/$PPID"
if [ ! -d "$cleaned" ]; then
    mkdir -p "$homes"
    if mkdir "$cleaned" 2>/dev/null; then
        remove_ended_runs
    fi
fi
home="$homes/$$-$RANDOM$RANDOM"
# The tests of one process share this home, so none may write to it: a test that
# needs a home makes its own.
mkdir -m 500 "$home"

kept=(
    # What a test asks that must not run without all this.
    "LARCH_TEST_ISOLATED=1"
    # Where `RunFolder` of larch-test-support makes the folders of tests.
    "LARCH_TEST_RUN_FOLDER=$folders"
    "HOME=$home"
    "PATH=$here/bin:$PATH"
    # larch names locks and caches in the shared /tmp by the user.
    "USER=larch-test-$$"
    "LOGNAME=larch-test-$$"
    # `git init` and `git clone` copy nothing into a new repository: the template's
    # 16 files, above all samples of hooks, take a third of its processor time.
    "GIT_TEMPLATE_DIR="
    # A commit, fetch or merge starts `git maintenance run --auto` after it, for
    # nothing in a repository as small as a test's.
    "GIT_CONFIG_COUNT=1"
    "GIT_CONFIG_KEY_0=maintenance.auto"
    "GIT_CONFIG_VALUE_0=false"
    # All tests share the startup lock of that user, which larch keeps for half a
    # second after each start of Codex or Cursor. The fakes need no such time.
    "LARCH_EXTERNAL_STARTUP_LOCK_DELAY=0"
    # One authority that no server has a certificate of; its key is gone. Octocrab
    # loads the system's certificates for each client, which takes long on a Mac,
    # unless this names others.
    "SSL_CERT_FILE=$here/no-authority.pem"
    # Tests that run Cargo need the toolchain, which rustup finds by the home.
    "CARGO_HOME=${CARGO_HOME:-${HOME:-}/.cargo}"
    "RUSTUP_HOME=${RUSTUP_HOME:-${HOME:-}/.rustup}"
)
for name in $(compgen -e); do
    case "$name" in
    HOME | PATH | CARGO_HOME | RUSTUP_HOME | *_TOKEN) ;;
    CARGO* | RUST* | LLVM_* | NEXTEST* | __* | PROPTEST_* | LC_* | \
        LANG | TZ | TERM | SHELL | TMPDIR | TMP | TEMP | CI | \
        LARCH_COLLECT_GIT | LARCH_FILE_COUNTS | LARCH_UPDATE_RECORDED_GOLDENS | LARCH_WRITE_V2_BRIEFS)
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
