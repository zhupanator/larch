#!/usr/bin/env bash
# Cargo starts every Rust test through this runner (.cargo/config.toml).
#
# The test gets a new, empty home, none of the developer's other settings, and a
# PATH that finds a refusing stand-in before any installed vendor CLI. What the test starts inherits all three.
# `environment.txt` lists all that is set, passed on and made.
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

folders="${TMPDIR:-/tmp}"
folders="${folders%/}/larch-test-runs-$UID"
own_folder() {
    if [ ! -d "$2" ]; then
        mkdir -m "$1" "$2" 2>/dev/null || true
    fi
    if [ -L "$2" ] || [ ! -d "$2" ] || [ ! -O "$2" ]; then
        echo "$2 must be a directory of your own, not a symlink or a file. Remove it." >&2
        exit 1
    fi
}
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
    [ ! -L "$folders" ] && [ -d "$folders" ] || return 0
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

case "$1" in
--clean | --clean-folders) own_folder 700 "$folders" ;;
esac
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
process="$$-$RANDOM$RANDOM"

refuse() {
    echo "$here/environment.txt: $1, so no test is started" >&2
    exit 1
}
# The text with what stands for its marks, in `expanded`. The parts are joined, not
# replaced, since Bash 5 gives a `&` in a replacement a meaning.
expand() {
    local rest="$1" mark
    expanded=""
    while [ "$rest" != "${rest#*@}" ]; do
        expanded="$expanded${rest%%@*}"
        rest="${rest#*@}"
        mark="${rest%%@*}"
        [ "$rest" != "$mark" ] || refuse "a mark without its end in \`$1\`"
        rest="${rest#*@}"
        case "$mark" in
        isolation) expanded="$expanded$here" ;;
        homes) expanded="$expanded$homes" ;;
        runs) expanded="$expanded$folders" ;;
        process) expanded="$expanded$process" ;;
        pid) expanded="$expanded$$" ;;
        path) expanded="$expanded$PATH" ;;
        cargo) expanded="$expanded${CARGO_HOME:-${HOME:-}/.cargo}" ;;
        rustup) expanded="$expanded${RUSTUP_HOME:-${HOME:-}/.rustup}" ;;
        *) refuse "nothing stands for @$mark@" ;;
        esac
    done
    expanded="$expanded$rest"
}

# `env` below would take such a program for a setting, and start its first argument.
case "$1" in
*=*) refuse "\`$1\` has a \`=\`" ;;
esac
# PATH would have two folders in place of the stand-ins'.
case "$here" in
*:*) refuse "the path of the checkout has a colon" ;;
esac
# Each has to start empty: the caller may have a variable of the same name.
kept=()
given="|"
passed=""
dropped=""
made=""
owned=""
home=""
path=""
runs=""
whole=""
# The caller's BASHOPTS may have set it.
shopt -u nocasematch
[ -r "$here/environment.txt" ] || refuse "can't be read"
while IFS=" " read -r verb rest || [ -n "$verb" ]; do
    case "$verb" in
    "" | "#"*) continue ;;
    esac
    [ -z "$whole" ] || refuse "it goes on after its end"
    case "$verb $rest" in
    *[[:cntrl:]]*) refuse "a tab or another control character in \`$verb\`" ;;
    esac
    case "$verb" in
    own | new)
        expand "${rest#* }"
        if [ "$verb" = own ]; then
            own_folder "${rest%% *}" "$expanded"
            owned="$expanded"
        else
            mkdir -m "${rest%% *}" "$expanded"
            made="$expanded"
        fi
        ;;
    need | run)
        expand "$rest"
        [ -f "$expanded" ] && [ -r "$expanded" ] || refuse "$expanded is missing"
        [ "$verb" = need ] || [ -x "$expanded" ] || refuse "$expanded can't be started"
        ;;
    end)
        [ -z "$rest" ] || refuse "\`$rest\` after its end"
        whole=1
        ;;
    set)
        name="${rest%% *}"
        case "$name" in
        "" | *[!A-Z0-9_]*) refuse "not a setting: \`$rest\`" ;;
        esac
        rest="${rest#"$name"}"
        expand "${rest# }"
        kept+=("$name=$expanded")
        given="$given$name|"
        case "$name" in
        HOME) home="$expanded" ;;
        PATH) path="$expanded" ;;
        LARCH_TEST_RUN_FOLDER) runs="$expanded" ;;
        esac
        ;;
    drop | keep)
        case "$rest" in
        "" | *[!A-Za-z0-9_*]*) refuse "not a pattern: \`$rest\`" ;;
        esac
        if [ "$verb" = drop ]; then
            dropped="$dropped|$rest"
        else
            passed="$passed|$rest"
        fi
        ;;
    *) refuse "not a line: \`$verb $rest\`" ;;
    esac
done <"$here/environment.txt"
# A list that lost a part protects no one.
[ -n "$whole" ] || refuse "its end is missing"
[ -n "$made" ] && [ "$home" = "$made" ] || refuse "it gives no home of its own"
[ -n "$owned" ] && [ "$runs" = "$owned" ] || refuse "it gives no folder for the tests' files"
case "$path" in
"$here/bin:"?*) ;;
*) refuse "PATH doesn't start with the stand-ins" ;;
esac
for name in USER LOGNAME LARCH_TEST_ISOLATED; do
    case "$given" in
    *"|$name|"*) ;;
    *) refuse "it doesn't set $name" ;;
    esac
done
[ -n "$passed" ] && [ -n "$dropped" ] || refuse "it keeps or drops nothing"

shopt -s extglob
passed="@(${passed#|})"
dropped="@(${dropped#|})"
names="$(compgen -e)"
IFS=$'\n'
set -f
for name in $names; do
    # Bash 3.2 also lists what is no name for a shell, as `LC_A-B`.
    # shellcheck disable=SC2053 # patterns
    if [[ $name != *[!A-Za-z0-9_]* && $name == $passed && $name != $dropped && $given != *"|$name|"* ]]; then
        kept+=("$name=${!name}")
    fi
done
# `count-starts` records each program the test starts (docs/test-program-starts.md).
if [ -n "${LARCH_COUNT_STARTS:-}" ]; then
    kept+=(
        "PATH=$here/bin:$LARCH_COUNT_STARTS/bin:$PATH"
        "DYLD_INSERT_LIBRARIES=$LARCH_COUNT_STARTS/record.dylib"
    )
fi
exec /usr/bin/env -i "${kept[@]}" "$@"
